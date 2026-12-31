use std::collections::{HashMap, HashSet};

use axum::http::StatusCode;
use libsql::{Connection, Value};
use serde_json::{Value as Json, json};

use crate::auth::now;
use crate::db::{Row, all, args, begin, int, number, one, run, string};
use crate::errors::{HttpError, Result, fail, internal, text};
use crate::files;
use crate::manage::{audit, require_channel};
use crate::mentions::{self, EVERYONE};
use crate::permissions::{Access, MANAGE_MESSAGES, SEND, VIEW};

const PAGE: i64 = 50;
const MAX_FILES: usize = 10;
const MAX_EMOJI: usize = 20;
const MAX_PINNED: i64 = 50;
const CLOSED: &str = "Esta conversa não recebe novas mensagens.";
/// Os mesmos emojis que a janela oferece.
const EMOJIS: &str = include_str!("../../emojis.txt");
/// Traz a mensagem completa de uma vez, porque no Turso cada consulta é uma ida e volta.
const SELECT: &str = "SELECT m.id, m.channel_id, m.author_id, u.display_name AS author_name, u.avatar AS author_avatar, u.bot AS author_bot, m.body, m.nonce, m.created_at, m.edited_at, m.thread_id, m.pinned, m.forwarded,
  (SELECT json_group_array(user_id) FROM mentions WHERE message_id = m.id) AS mentions,
  (SELECT json_object('id', r.id, 'author_name', a.display_name, 'body', substr(r.body, 1, 200))
     FROM messages r JOIN users a ON a.id = r.author_id WHERE r.id = m.reply_to) AS reply,
  (SELECT json_group_array(json_object('emoji', emoji, 'users', json(users))) FROM
     (SELECT emoji, json_group_array(user_id) AS users FROM reactions WHERE message_id = m.id GROUP BY emoji ORDER BY MIN(created_at), MIN(rowid))) AS reactions,
  (SELECT json_group_array(json_object('id', id, 'name', name, 'type', type, 'size', size, 'preview', json(iif(seen, 'true', 'false')))) FROM
     (SELECT id, name, type, size, preview IS NOT NULL AS seen FROM files WHERE message_id = m.id ORDER BY rowid)) AS files,
  (SELECT json_object('multiple', json(iif(p.multiple, 'true', 'false')), 'options', json(
       (SELECT json_group_array(json_object('id', id, 'label', label, 'users', json((SELECT json_group_array(user_id) FROM poll_votes WHERE option_id = o.id))))
          FROM (SELECT id, label FROM poll_options WHERE message_id = p.message_id ORDER BY id) o)))
     FROM polls p WHERE p.message_id = m.id) AS poll,
  (SELECT iif(COUNT(*), json_object('count', COUNT(*), 'last_at', MAX(created_at)), NULL) FROM messages WHERE thread_id = m.id) AS thread
  FROM messages m JOIN users u ON u.id = m.author_id";

/// Mensagem e quem pode ver o canal dela.
pub struct Seen {
    pub message: Row,
    pub access: Access,
}

impl Seen {
    pub fn channel(&self) -> i64 {
        int(&self.message, "channel_id")
    }

    pub fn viewers(&self) -> Vec<i64> {
        self.access.viewers(self.channel())
    }
}

/// `rest` completa a consulta: filtro, ordem e limite.
async fn select(connection: &Connection, rest: &str, args: Vec<Value>) -> Result<Vec<Row>> {
    let mut rows = all(connection, &format!("{SELECT} {rest}"), args).await?;
    for row in &mut rows {
        for column in ["reply", "mentions", "reactions", "files", "poll", "thread"] {
            if let Some(Json::String(text)) = row.get(column) {
                let value = serde_json::from_str(text).map_err(internal)?;
                row.insert(column.into(), value);
            }
        }
    }
    Ok(rows)
}

pub fn list<'a>(row: &'a Row, column: &str) -> &'a [Json] {
    row.get(column).and_then(Json::as_array).map_or(&[], Vec::as_slice)
}

fn cursor(query: &HashMap<String, String>, name: &str) -> Result<Option<i64>> {
    let Some(value) = query.get(name) else { return Ok(None) };
    let number = value.parse().ok().filter(|number: &i64| *number >= 0);
    number.map(Some).ok_or_else(|| fail(StatusCode::BAD_REQUEST, "A posição no histórico é inválida."))
}

fn page(mut messages: Vec<Row>) -> (Vec<Row>, bool) {
    let more = messages.len() as i64 > PAGE;
    messages.truncate(PAGE as usize);
    (messages, more)
}

/// Sempre em ordem crescente. `more` diz se há outra página na direção pedida.
/// Com `thread`, traz o tópico e a mensagem que o abriu.
pub async fn list_messages(connection: &Connection, user: i64, channel: i64, query: &HashMap<String, String>) -> Result<Json> {
    Access::of_channel(connection, user, channel).await?;
    let before = cursor(query, "before")?.unwrap_or(i64::MAX);
    let after = cursor(query, "after")?;
    let (condition, order, from) = match after {
        Some(after) => (">", "", after),
        None => ("<", "DESC", before),
    };
    let thread = cursor(query, "thread")?;
    let place = if thread.is_some() { "? IN (m.thread_id, m.id)" } else { "m.thread_id IS NULL AND ? IS NULL" };
    let rest = format!("WHERE m.channel_id = ? AND {place} AND m.id {condition} ? ORDER BY m.id {order} LIMIT ?");
    let (mut messages, more) = page(select(connection, &rest, args![channel, thread, from, PAGE + 1]).await?);
    if after.is_none() {
        messages.reverse();
    }
    Ok(json!({ "messages": messages, "more": more }))
}

fn require_voice(access: &Access, user: i64) -> Result<()> {
    let Some(until) = access.muted_until(user) else { return Ok(()) };
    let minutes = (until - now() + 59_999) / 60_000;
    Err(fail(StatusCode::FORBIDDEN, format!("Você está em silêncio neste servidor por mais {minutes} min.")))
}

pub async fn require_send(connection: &Connection, user: i64, id: i64) -> Result<Access> {
    let (access, channel) = require_channel(connection, user, id).await?;
    let kind = string(&channel, "kind");
    if kind == "voice" {
        return Err(fail(StatusCode::BAD_REQUEST, "Canais de voz não recebem mensagens de texto."));
    }
    require_voice(&access, user)?;
    if !access.can(user, id, if kind == "news" { MANAGE_MESSAGES } else { SEND }) {
        let refusal = if access.direct { CLOSED } else { "Você não pode escrever neste canal." };
        return Err(fail(StatusCode::FORBIDDEN, refusal));
    }
    Ok(access)
}

async fn by_id(connection: &Connection, id: i64) -> Result<Row> {
    let missing = || fail(StatusCode::NOT_FOUND, "Mensagem não encontrada.");
    select(connection, "WHERE m.id = ?", args![id]).await?.pop().ok_or_else(missing)
}

fn bad(message: impl Into<String>) -> HttpError {
    fail(StatusCode::BAD_REQUEST, message)
}

/// Texto da mensagem. Só pode faltar quando há arquivo.
fn content(body: &Row, has_files: bool) -> Result<String> {
    match body.get("body") {
        None if has_files => Ok(String::new()),
        Some(Json::String(value)) if has_files && value.trim().is_empty() => Ok(String::new()),
        value => text(value, "mensagem", 4000),
    }
}

/// `field`: `files` traz os que a pessoa acabou de enviar, e `copies`, os que já estão em outra mensagem.
fn file_ids<'a>(body: &'a Row, field: &str) -> Result<Vec<&'a str>> {
    let Some(files) = body.get(field) else { return Ok(Vec::new()) };
    let ids: Option<Vec<&str>> = files.as_array().and_then(|files| files.iter().map(Json::as_str).collect());
    ids.filter(|ids| ids.len() <= MAX_FILES).ok_or_else(|| bad(format!("Uma mensagem aceita até {MAX_FILES} arquivos.")))
}

/// Opções e se a pessoa pode marcar várias.
fn poll_from(body: &Row) -> Result<Option<(Vec<String>, bool)>> {
    let Some(poll) = body.get("poll") else { return Ok(None) };
    let options = poll["options"].as_array().filter(|options| (2..=10).contains(&options.len()));
    let options = options.ok_or_else(|| bad("Uma enquete precisa ter de 2 a 10 opções."))?;
    let labels = options.iter().map(|option| text(Some(option), "opção", 100)).collect::<Result<Vec<_>>>()?;
    if labels.iter().collect::<HashSet<_>>().len() != labels.len() {
        return Err(bad("A enquete tem opções repetidas."));
    }
    Ok(Some((labels, poll["multiple"] == true)))
}

/// Mensagem citada pelo pedido, que precisa estar no mesmo canal. Devolve também o tópico dela.
async fn target(connection: &Connection, channel: i64, body: &Row, field: &str, gone: &str) -> Result<Option<(i64, Option<i64>)>> {
    let id = match body.get(field) {
        None | Some(Json::Null) => return Ok(None),
        Some(id) => id.as_i64().unwrap_or(0),
    };
    let sql = "SELECT thread_id FROM messages WHERE id = ? AND channel_id = ?";
    let row = one(connection, sql, args![id, channel]).await?.ok_or_else(|| bad(gone))?;
    Ok(Some((id, row.get("thread_id").and_then(Json::as_i64))))
}

/// Quem a mensagem chama: pessoas, cargos, todos, e quem está sendo respondido. Fica de fora quem não vê o canal.
async fn mentioned(connection: &Connection, access: &Access, message: &Row) -> Result<HashSet<i64>> {
    let (author, channel, body) = (int(message, "author_id"), int(message, "channel_id"), string(message, "body"));
    let mut called = HashSet::new();
    if let Some(reply) = message.get("reply_to").and_then(Json::as_i64) {
        called.insert(number(&one(connection, "SELECT author_id FROM messages WHERE id = ?", args![reply]).await?, "author_id"));
    }
    if body.contains('@') {
        let sql = "SELECT u.username AS name, json_array(u.id) AS people FROM members m JOIN users u ON u.id = m.user_id WHERE m.space_id = ?1
           UNION ALL SELECT r.name, (SELECT json_group_array(user_id) FROM member_roles WHERE role_id = r.id) FROM roles r WHERE r.space_id = ?1 AND r.everyone = 0";
        let rows = all(connection, sql, args![access.id]).await?;
        let mut names: Vec<&str> = rows.iter().map(|row| string(row, "name")).collect();
        names.push(EVERYONE);
        for (place, _) in mentions::find(body, &names) {
            // Dois cargos podem ter o mesmo nome: chama os dois.
            let name = body[place.start + 1..place.end].to_lowercase();
            for row in rows.iter().filter(|row| string(row, "name").to_lowercase() == name) {
                called.extend(serde_json::from_str::<Vec<i64>>(string(row, "people")).map_err(internal)?);
            }
            if name == EVERYONE && access.can(author, channel, MANAGE_MESSAGES) {
                called.extend(access.members());
            }
        }
    }
    called.retain(|user| *user != author && access.can(*user, channel, VIEW));
    Ok(called)
}

/// `seen`: numa edição o destaque muda, mas ninguém é avisado de novo.
async fn set_mentions(connection: &Connection, access: &Access, id: i64, seen: bool) -> Result<()> {
    let sql = "SELECT author_id, channel_id, body, reply_to FROM messages WHERE id = ?";
    let message = one(connection, sql, args![id]).await?.unwrap_or_default();
    if !seen && message.get("reply_to").is_none_or(Json::is_null) && !string(&message, "body").contains('@') {
        return Ok(());
    }
    let people = json!(mentioned(connection, access, &message).await?).to_string();
    let sql = "DELETE FROM mentions WHERE message_id = ? AND user_id NOT IN (SELECT value FROM json_each(?))";
    run(connection, sql, args![id, people.as_str()]).await?;
    run(connection, "INSERT OR IGNORE INTO mentions SELECT value, ?, ? FROM json_each(?)", args![id, i64::from(seen), people]).await?;
    Ok(())
}

/// `true` se a mensagem é nova; um envio repetido devolve a que já existia.
pub async fn send_message(connection: &Connection, user: i64, channel: i64, body: &Row) -> Result<(Seen, bool)> {
    let access = require_send(connection, user, channel).await?;
    insert_message(connection, access, user, channel, body).await
}

/// Sem conferir permissão: quem chama já conferiu, ou é um webhook preso ao canal.
pub async fn insert_message(connection: &Connection, access: Access, user: i64, channel: i64, body: &Row) -> Result<(Seen, bool)> {
    insert(connection, access, user, channel, body, false).await
}

/// Leva a mensagem para outro canal, com os arquivos. Ela não chama ninguém de novo.
pub async fn forward(connection: &Connection, user: i64, id: i64, body: &Row) -> Result<(Seen, bool)> {
    let from = require_message(connection, user, id).await?.message;
    if from["poll"].is_object() {
        return Err(bad("Enquetes não podem ser encaminhadas."));
    }
    let channel = body.get("channelId").and_then(Json::as_i64).unwrap_or(0);
    let access = require_send(connection, user, channel).await?;
    let copies: Vec<&Json> = list(&from, "files").iter().map(|file| &file["id"]).collect();
    let mut sent = Row::from_iter([("body".to_owned(), from["body"].clone()), ("copies".to_owned(), json!(copies))]);
    if let Some(nonce) = body.get("nonce") {
        sent.insert("nonce".into(), nonce.clone());
    }
    insert(connection, access, user, channel, &sent, true).await
}

async fn insert(connection: &Connection, access: Access, user: i64, channel: i64, body: &Row, forwarded: bool) -> Result<(Seen, bool)> {
    let (files, copies) = (file_ids(body, "files")?, file_ids(body, "copies")?);
    let content = content(body, !files.is_empty() || !copies.is_empty())?;
    files::require_copies(connection, user, &copies).await?;
    let nonce = match body.get("nonce") {
        None | Some(Json::Null) => None,
        nonce => Some(text(nonce, "nonce", 64)?),
    };
    let poll = poll_from(body)?;
    if poll.is_some() && content.is_empty() {
        return Err(bad("Escreva a pergunta da enquete."));
    }
    let gone = "Esse tópico não existe mais.";
    let thread = match target(connection, channel, body, "thread", gone).await? {
        Some((_, Some(_))) => return Err(bad(gone)),
        root => root.map(|(id, _)| id),
    };
    let gone = "A mensagem respondida não existe mais.";
    let reply = match target(connection, channel, body, "replyTo", gone).await? {
        Some((id, inside)) if inside != thread && Some(id) != thread => return Err(bad(gone)),
        reply => reply.map(|(id, _)| id),
    };

    let tx = begin(connection).await?;
    let sql = "INSERT INTO messages (channel_id, author_id, body, nonce, reply_to, thread_id, created_at, forwarded) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT DO NOTHING RETURNING id";
    let inserted = one(&tx, sql, args![channel, user, content, nonce.clone(), reply, thread, now(), i64::from(forwarded)]).await?;
    let created = inserted.is_some();
    let id = match inserted {
        Some(row) => {
            let id = int(&row, "id");
            for file in files {
                // Só arquivos que a própria pessoa enviou neste canal, inteiros e ainda sem uso.
                let sql = "UPDATE files SET message_id = ? WHERE id = ? AND uploader_id = ? AND channel_id = ? AND message_id IS NULL AND size > 0";
                if run(&tx, sql, args![id, file, user, channel]).await? != 1 {
                    return Err(bad("Um dos arquivos não está mais disponível. Envie de novo."));
                }
            }
            for file in copies {
                files::copy_file(&tx, user, file, channel, id).await?;
            }
            if let Some((labels, multiple)) = poll {
                run(&tx, "INSERT INTO polls VALUES (?, ?)", args![id, i64::from(multiple)]).await?;
                for label in labels {
                    run(&tx, "INSERT INTO poll_options (message_id, label) VALUES (?, ?)", args![id, label]).await?;
                }
            }
            if !forwarded {
                set_mentions(&tx, &access, id, false).await?;
            }
            id
        }
        None => {
            let sql = "SELECT id FROM messages WHERE channel_id = ? AND author_id = ? AND nonce = ?";
            number(&one(&tx, sql, args![channel, user, nonce]).await?, "id")
        }
    };
    tx.commit().await?;
    let message = by_id(connection, id).await?;
    Ok((Seen { message, access }, created))
}

/// Mensagem que abriu o tópico, para avisar a conversa principal de que a contagem mudou.
pub async fn thread_root(connection: &Connection, message: &Row) -> Result<Option<Row>> {
    match message.get("thread_id").and_then(Json::as_i64) {
        Some(root) => Ok(select(connection, "WHERE m.id = ?", args![root]).await?.pop()),
        None => Ok(None),
    }
}

/// Sem acesso ao canal, a resposta é igual à de mensagem inexistente.
async fn require_message(connection: &Connection, user: i64, id: i64) -> Result<Seen> {
    let message = by_id(connection, id).await?;
    let access = Access::of_channel(connection, user, int(&message, "channel_id")).await.map_err(|error| match error.status {
        StatusCode::NOT_FOUND => fail(StatusCode::NOT_FOUND, "Mensagem não encontrada."),
        _ => error,
    })?;
    Ok(Seen { message, access })
}

pub async fn edit_message(connection: &Connection, user: i64, id: i64, body: &Row) -> Result<Seen> {
    let mut seen = require_message(connection, user, id).await?;
    if int(&seen.message, "author_id") != user {
        return Err(fail(StatusCode::FORBIDDEN, "Só quem escreveu pode editar a mensagem."));
    }
    if seen.message["poll"].is_object() {
        return Err(bad("Enquetes não podem ser editadas, porque os votos já valem para a pergunta original."));
    }
    if int(&seen.message, "forwarded") == 1 {
        return Err(bad("Mensagens encaminhadas não podem ser editadas."));
    }
    require_send(connection, user, seen.channel()).await?;
    let content = content(body, !list(&seen.message, "files").is_empty())?;
    let tx = begin(connection).await?;
    run(&tx, "UPDATE messages SET body = ?, edited_at = ? WHERE id = ?", args![content, now(), id]).await?;
    set_mentions(&tx, &seen.access, id, true).await?;
    tx.commit().await?;
    seen.message = by_id(connection, id).await?;
    Ok(seen)
}

pub async fn delete_message(connection: &Connection, user: i64, id: i64) -> Result<Seen> {
    let seen = require_message(connection, user, id).await?;
    let others = int(&seen.message, "author_id") != user;
    if others && !seen.access.can(user, seen.channel(), MANAGE_MESSAGES) {
        return Err(fail(StatusCode::FORBIDDEN, "Você não pode apagar esta mensagem."));
    }
    run(connection, "DELETE FROM messages WHERE id = ?", args![id]).await?;
    if others {
        let action = format!("apagou uma mensagem de {}", string(&seen.message, "author_name"));
        audit(connection, seen.access.id, user, &action).await?;
    }
    Ok(seen)
}

/// Quem apaga mensagens fixa; na conversa direta, qualquer um que possa escrever.
pub async fn set_pinned(connection: &Connection, user: i64, id: i64, pinned: bool) -> Result<Seen> {
    let mut seen = require_message(connection, user, id).await?;
    let channel = seen.channel();
    if !seen.access.can(user, channel, if seen.access.direct { SEND } else { MANAGE_MESSAGES }) {
        return Err(fail(StatusCode::FORBIDDEN, "Você não pode fixar mensagens aqui."));
    }
    let count = one(connection, "SELECT COUNT(*) AS n FROM messages WHERE channel_id = ? AND pinned = 1", args![channel]).await?;
    if pinned && int(&seen.message, "pinned") == 0 && number(&count, "n") >= MAX_PINNED {
        return Err(bad(format!("Um canal tem até {MAX_PINNED} mensagens fixadas. Solte uma antes.")));
    }
    let changed = run(connection, "UPDATE messages SET pinned = ?1 WHERE id = ?2 AND pinned <> ?1", args![i64::from(pinned), id]).await?;
    if changed > 0 && !seen.access.direct {
        let action = format!("{} uma mensagem de {}", if pinned { "fixou" } else { "soltou" }, string(&seen.message, "author_name"));
        audit(connection, seen.access.id, user, &action).await?;
    }
    seen.message = by_id(connection, id).await?;
    Ok(seen)
}

pub async fn list_pinned(connection: &Connection, user: i64, channel: i64) -> Result<Vec<Row>> {
    Access::of_channel(connection, user, channel).await?;
    select(connection, "WHERE m.channel_id = ? AND m.pinned = 1 ORDER BY m.id DESC", args![channel]).await
}

/// Dá todos os canais que a pessoa vê como lidos.
pub async fn mark_space_read(connection: &Connection, user: i64, space: i64) -> Result<()> {
    let access = Access::of_space(connection, user, space).await?;
    let channels = all(connection, "SELECT id FROM channels WHERE space_id = ?", args![space]).await?;
    let seen: Vec<i64> = channels.iter().map(|row| int(row, "id")).filter(|id| access.can(user, *id, VIEW)).collect();
    let seen = json!(seen).to_string();
    let sql = "INSERT INTO reads (user_id, channel_id, message_id)
       SELECT ?1, channel_id, MAX(id) FROM messages WHERE channel_id IN (SELECT value FROM json_each(?2)) GROUP BY channel_id
       ON CONFLICT DO UPDATE SET message_id = excluded.message_id";
    run(connection, sql, args![user, seen.as_str()]).await?;
    let sql = "UPDATE mentions SET seen = 1 WHERE user_id = ? AND seen = 0
       AND message_id IN (SELECT id FROM messages WHERE channel_id IN (SELECT value FROM json_each(?)))";
    run(connection, sql, args![user, seen]).await?;
    Ok(())
}

/// Nunca passa da última mensagem do canal nem volta atrás, a não ser que a pessoa marque uma como não lida.
pub async fn mark_read(connection: &Connection, user: i64, channel: i64, body: &Row) -> Result<()> {
    Access::of_channel(connection, user, channel).await?;
    let message = body.get("messageId").and_then(Json::as_i64);
    let message = message.ok_or_else(|| fail(StatusCode::BAD_REQUEST, "Informe a última mensagem lida."))?;
    if body.get("unread") == Some(&Json::Bool(true)) {
        let sql = "INSERT INTO reads (user_id, channel_id, message_id) VALUES (?, ?, ?) ON CONFLICT DO UPDATE SET message_id = excluded.message_id";
        run(connection, sql, args![user, channel, message.max(1) - 1]).await?;
        return Ok(());
    }
    let sql = "INSERT INTO reads (user_id, channel_id, message_id)
       VALUES (?1, ?2, MIN(?3, (SELECT COALESCE(MAX(id), 0) FROM messages WHERE channel_id = ?2)))
       ON CONFLICT DO UPDATE SET message_id = MAX(message_id, excluded.message_id)";
    run(connection, sql, args![user, channel, message]).await?;
    // shortcut: abrir o canal conta como ter visto também as menções dos tópicos; rever se alguém perder uma.
    let sql = "UPDATE mentions SET seen = 1 WHERE user_id = ? AND seen = 0 AND message_id IN (SELECT id FROM messages WHERE channel_id = ?)";
    run(connection, sql, args![user, channel]).await?;
    Ok(())
}

/// Reagir e votar valem também em canal de avisos, mas não em silêncio nem em conversa bloqueada.
async fn require_interact(connection: &Connection, user: i64, id: i64) -> Result<Seen> {
    let seen = require_message(connection, user, id).await?;
    require_voice(&seen.access, user)?;
    if seen.access.direct && !seen.access.can(user, seen.channel(), SEND) {
        return Err(fail(StatusCode::FORBIDDEN, CLOSED));
    }
    Ok(seen)
}

pub async fn set_reaction(connection: &Connection, user: i64, id: i64, body: &Row, on: bool) -> Result<Seen> {
    let mut seen = require_interact(connection, user, id).await?;
    let emoji = body.get("emoji").and_then(Json::as_str).unwrap_or_default();
    if on {
        let own = emoji.strip_prefix(':').and_then(|name| name.strip_suffix(':'));
        let known = match own {
            Some(name) => {
                let sql = "SELECT 1 FROM emojis WHERE space_id = ? AND name = ? AND sticker = 0";
                one(connection, sql, args![seen.access.id, name]).await?.is_some()
            }
            None => EMOJIS.split_whitespace().any(|known| known == emoji),
        };
        if !known {
            return Err(bad("Escolha um emoji válido."));
        }
        let used = list(&seen.message, "reactions");
        if used.len() >= MAX_EMOJI && !used.iter().any(|reaction| reaction["emoji"] == emoji) {
            return Err(bad(format!("Uma mensagem aceita até {MAX_EMOJI} emojis diferentes.")));
        }
        run(connection, "INSERT OR IGNORE INTO reactions VALUES (?, ?, ?, ?)", args![id, emoji, user, now()]).await?;
    } else {
        run(connection, "DELETE FROM reactions WHERE message_id = ? AND emoji = ? AND user_id = ?", args![id, emoji, user]).await?;
    }
    seen.message = by_id(connection, id).await?;
    Ok(seen)
}

/// Troca o voto inteiro da pessoa; lista vazia retira o voto.
pub async fn vote(connection: &Connection, user: i64, id: i64, body: &Row) -> Result<Seen> {
    let mut seen = require_interact(connection, user, id).await?;
    let poll = &seen.message["poll"];
    if !poll.is_object() {
        return Err(fail(StatusCode::NOT_FOUND, "Enquete não encontrada."));
    }
    let known: HashSet<i64> = poll["options"].as_array().into_iter().flatten().filter_map(|option| option["id"].as_i64()).collect();
    let chosen: Option<HashSet<i64>> = body.get("options").and_then(Json::as_array).and_then(|ids| ids.iter().map(Json::as_i64).collect());
    let chosen = chosen.filter(|chosen| chosen.is_subset(&known) && (poll["multiple"] == true || chosen.len() <= 1));
    let chosen = chosen.ok_or_else(|| bad("Escolha uma opção válida da enquete."))?;
    let tx = begin(connection).await?;
    let sql = "DELETE FROM poll_votes WHERE user_id = ? AND option_id IN (SELECT id FROM poll_options WHERE message_id = ?)";
    run(&tx, sql, args![user, id]).await?;
    for option in chosen {
        run(&tx, "INSERT INTO poll_votes VALUES (?, ?)", args![option, user]).await?;
    }
    tx.commit().await?;
    seen.message = by_id(connection, id).await?;
    Ok(seen)
}

/// Busca por começo de palavra, sem diferenciar acentos nem maiúsculas. Filtros: `from`, `channel` e `has=file`.
/// Da mais nova para a mais antiga, só nos canais que a pessoa vê.
pub async fn search(connection: &Connection, user: i64, space: i64, query: &HashMap<String, String>) -> Result<Json> {
    let access = Access::of_place(connection, user, space).await?;
    let typed: String = query.get("q").map_or("", String::as_str).chars().take(200).collect();
    // Entre aspas, nada do que a pessoa digitou vira comando da busca.
    let words: Vec<String> =
        typed.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(|word| format!("\"{word}\"*")).collect();
    let (from, channel) = (cursor(query, "from")?, cursor(query, "channel")?);
    let only_files = query.get("has").is_some_and(|has| has == "file");
    if words.is_empty() && from.is_none() && !only_files {
        return Err(bad("Escreva o que você quer buscar."));
    }
    let channels = all(connection, "SELECT id FROM channels WHERE space_id = ?", args![space]).await?;
    let channels = channels.iter().map(|row| int(row, "id"));
    let visible: Vec<i64> = channels.filter(|id| channel.is_none_or(|only| only == *id) && access.can(user, *id, VIEW)).collect();

    let mut rest = "WHERE m.id < ? AND m.channel_id IN (SELECT value FROM json_each(?))".to_owned();
    let mut values = args![cursor(query, "before")?.unwrap_or(i64::MAX), json!(visible).to_string()];
    if !words.is_empty() {
        rest += " AND m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?)";
        values.push(words.join(" ").into());
    }
    if let Some(from) = from {
        rest += " AND m.author_id = ?";
        values.push(from.into());
    }
    if only_files {
        rest += " AND EXISTS (SELECT 1 FROM files f WHERE f.message_id = m.id)";
    }
    rest += &format!(" ORDER BY m.id DESC LIMIT {}", PAGE + 1);
    let (messages, more) = page(select(connection, &rest, values).await?);
    Ok(json!({ "messages": messages, "more": more }))
}
