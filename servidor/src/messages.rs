use std::collections::HashMap;

use axum::http::StatusCode;
use libsql::Connection;
use serde_json::{Value as Json, json};

use crate::auth::now;
use crate::db::{Row, all, args, int, one, run, string};
use crate::errors::{Result, fail, text};
use crate::manage::{audit, require_channel};
use crate::permissions::{Access, MANAGE_MESSAGES, SEND};

const PAGE: i64 = 50;
const SELECT: &str = "SELECT m.id, m.channel_id, m.author_id, u.display_name AS author_name, m.body, m.nonce, m.created_at, m.edited_at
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

fn cursor(query: &HashMap<String, String>, name: &str) -> Result<Option<i64>> {
    let Some(value) = query.get(name) else { return Ok(None) };
    let number = value.parse().ok().filter(|number: &i64| *number >= 0);
    number.map(Some).ok_or_else(|| fail(StatusCode::BAD_REQUEST, "A posição no histórico é inválida."))
}

/// Sempre em ordem crescente. `more` diz se há outra página na direção pedida.
pub async fn list_messages(connection: &Connection, user: i64, channel: i64, query: &HashMap<String, String>) -> Result<Json> {
    Access::of_channel(connection, user, channel).await?;
    let before = cursor(query, "before")?.unwrap_or(i64::MAX);
    let after = cursor(query, "after")?;
    let (condition, order, from) = match after {
        Some(after) => (">", "", after),
        None => ("<", "DESC", before),
    };
    let sql = format!("{SELECT} WHERE m.channel_id = ? AND m.thread_id IS NULL AND m.id {condition} ? ORDER BY m.id {order} LIMIT ?");
    let mut messages = all(connection, &sql, args![channel, from, PAGE + 1]).await?;
    let more = messages.len() as i64 > PAGE;
    messages.truncate(PAGE as usize);
    if after.is_none() {
        messages.reverse();
    }
    Ok(json!({ "messages": messages, "more": more }))
}

pub async fn require_send(connection: &Connection, user: i64, id: i64) -> Result<Access> {
    let (access, channel) = require_channel(connection, user, id).await?;
    let kind = string(&channel, "kind");
    if kind == "voice" {
        return Err(fail(StatusCode::BAD_REQUEST, "Canais de voz não recebem mensagens de texto."));
    }
    if let Some(until) = access.muted_until(user) {
        let minutes = (until - now() + 59_999) / 60_000;
        return Err(fail(StatusCode::FORBIDDEN, format!("Você está em silêncio neste servidor por mais {minutes} min.")));
    }
    if !access.can(user, id, if kind == "news" { MANAGE_MESSAGES } else { SEND }) {
        return Err(fail(StatusCode::FORBIDDEN, "Você não pode escrever neste canal."));
    }
    Ok(access)
}

async fn by_id(connection: &Connection, id: i64) -> Result<Row> {
    let missing = || fail(StatusCode::NOT_FOUND, "Mensagem não encontrada.");
    one(connection, &format!("{SELECT} WHERE m.id = ?"), args![id]).await?.ok_or_else(missing)
}

/// `true` se a mensagem é nova; um envio repetido devolve a que já existia.
pub async fn send_message(connection: &Connection, user: i64, channel: i64, body: &Row) -> Result<(Seen, bool)> {
    let access = require_send(connection, user, channel).await?;
    let content = text(body.get("body"), "mensagem", 4000)?;
    let nonce = match body.get("nonce") {
        None | Some(Json::Null) => None,
        nonce => Some(text(nonce, "nonce", 64)?),
    };
    let sql = "INSERT INTO messages (channel_id, author_id, body, nonce, created_at) VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING RETURNING id";
    let inserted = one(connection, sql, args![channel, user, content, nonce.clone(), now()]).await?;
    let created = inserted.is_some();
    let row = match inserted {
        Some(row) => row,
        None => {
            let sql = "SELECT id FROM messages WHERE channel_id = ? AND author_id = ? AND nonce = ?";
            one(connection, sql, args![channel, user, nonce]).await?.unwrap_or_default()
        }
    };
    let message = by_id(connection, int(&row, "id")).await?;
    Ok((Seen { message, access }, created))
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
    require_send(connection, user, seen.channel()).await?;
    let content = text(body.get("body"), "mensagem", 4000)?;
    run(connection, "UPDATE messages SET body = ?, edited_at = ? WHERE id = ?", args![content, now(), id]).await?;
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

/// Nunca passa da última mensagem do canal nem volta atrás.
pub async fn mark_read(connection: &Connection, user: i64, channel: i64, body: &Row) -> Result<()> {
    Access::of_channel(connection, user, channel).await?;
    let message = body.get("messageId").and_then(Json::as_i64);
    let message = message.ok_or_else(|| fail(StatusCode::BAD_REQUEST, "Informe a última mensagem lida."))?;
    let sql = "INSERT INTO reads (user_id, channel_id, message_id)
       VALUES (?1, ?2, MIN(?3, (SELECT COALESCE(MAX(id), 0) FROM messages WHERE channel_id = ?2)))
       ON CONFLICT DO UPDATE SET message_id = MAX(message_id, excluded.message_id)";
    run(connection, sql, args![user, channel, message]).await?;
    Ok(())
}
