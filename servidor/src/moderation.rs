//! Expulsar, banir, silenciar, registro de ações, convites, robôs e webhooks.

use axum::http::StatusCode;
use libsql::Connection;
use serde_json::{Value as Json, json};

use crate::auth::{VALID_INVITE, hash_token, new_code, new_token, now};
use crate::db::{Row, all, args, begin, int, number, one, run, string};
use crate::errors::{Result, fail, text};
use crate::manage::{audit, require_lower};
use crate::permissions::{ADMIN, Access, BAN, CONNECT, KICK, MUTE};

const HOUR: i64 = 60;
const DAY: i64 = 24 * HOUR;
/// Em minutos.
const MAX_MUTE: i64 = 28 * DAY;
const PAGE: i64 = 50;

/// O usuário vai junto, porque o nome de exibição pode repetir.
async fn name_of(connection: &Connection, id: i64) -> Result<String> {
    let person = one(connection, "SELECT display_name, username FROM users WHERE id = ?", args![id]).await?.unwrap_or_default();
    Ok(format!("{} ({})", string(&person, "display_name"), string(&person, "username")))
}

async fn require_below(connection: &Connection, user: i64, space: i64, target: i64, perm: i64) -> Result<Access> {
    let access = Access::of_space(connection, user, space).await?;
    access.require(user, perm)?;
    require_lower(&access, user, target)?;
    Ok(access)
}

async fn remove_member(connection: &Connection, space: i64, target: i64) -> Result<()> {
    run(connection, "DELETE FROM members WHERE space_id = ? AND user_id = ?", args![space, target]).await?;
    run(connection, "DELETE FROM bots WHERE space_id = ? AND user_id = ?", args![space, target]).await?;
    // Senão a pessoa voltaria, ou criaria outra conta, por um convite que ela mesma fez.
    run(connection, "DELETE FROM invites WHERE space_id = ? AND created_by = ?", args![space, target]).await?;
    Ok(())
}

/// Devolve quem estava no servidor, para avisar.
pub async fn kick(connection: &Connection, user: i64, space: i64, target: i64) -> Result<Vec<i64>> {
    let access = require_below(connection, user, space, target, KICK).await?;
    let name = name_of(connection, target).await?;
    let tx = begin(connection).await?;
    remove_member(&tx, space, target).await?;
    audit(&tx, space, user, &format!("expulsou {name}")).await?;
    tx.commit().await?;
    Ok(access.members())
}

/// Devolve quem estava no servidor, para avisar.
pub async fn ban(connection: &Connection, user: i64, space: i64, target: i64, body: &Row) -> Result<Vec<i64>> {
    let access = require_below(connection, user, space, target, BAN).await?;
    let reason = match body.get("reason") {
        None | Some(Json::Null) => String::new(),
        Some(Json::String(reason)) if reason.trim().is_empty() => String::new(),
        reason => text(reason, "motivo", 200)?,
    };
    let mut action = format!("baniu {}", name_of(connection, target).await?);
    if !reason.is_empty() {
        action += &format!(". Motivo: {reason}");
    }
    let tx = begin(connection).await?;
    remove_member(&tx, space, target).await?;
    run(&tx, "INSERT OR REPLACE INTO bans VALUES (?, ?, ?, ?)", args![space, target, reason, now()]).await?;
    audit(&tx, space, user, &action).await?;
    tx.commit().await?;
    Ok(access.members())
}

pub async fn list_bans(connection: &Connection, user: i64, space: i64) -> Result<Vec<Row>> {
    Access::of_space(connection, user, space).await?.require(user, BAN)?;
    let sql = "SELECT u.id, u.username, u.display_name, b.reason, b.created_at FROM bans b JOIN users u ON u.id = b.user_id
       WHERE b.space_id = ? ORDER BY b.created_at DESC";
    Ok(all(connection, sql, args![space]).await?)
}

pub async fn unban(connection: &Connection, user: i64, space: i64, target: i64) -> Result<()> {
    Access::of_space(connection, user, space).await?.require(user, BAN)?;
    if run(connection, "DELETE FROM bans WHERE space_id = ? AND user_id = ?", args![space, target]).await? == 0 {
        return Err(fail(StatusCode::NOT_FOUND, "Essa pessoa não está banida."));
    }
    let name = name_of(connection, target).await?;
    audit(connection, space, user, &format!("tirou o banimento de {name}")).await
}

fn length(minutes: i64) -> String {
    match minutes {
        DAY => "1 dia".into(),
        _ if minutes % DAY == 0 => format!("{} dias", minutes / DAY),
        _ if minutes % HOUR == 0 => format!("{} h", minutes / HOUR),
        _ => format!("{minutes} min"),
    }
}

/// `minutes` 0 encerra o silêncio.
pub async fn mute(connection: &Connection, user: i64, space: i64, target: i64, body: &Row) -> Result<()> {
    require_below(connection, user, space, target, MUTE).await?;
    let minutes = body.get("minutes").and_then(Json::as_i64).filter(|minutes| (0..=MAX_MUTE).contains(minutes));
    let minutes = minutes.ok_or_else(|| fail(StatusCode::BAD_REQUEST, "O silêncio pode durar até 28 dias."))?;
    let until = (minutes > 0).then(|| now() + minutes * 60_000);
    run(connection, "UPDATE members SET muted_until = ? WHERE space_id = ? AND user_id = ?", args![until, space, target]).await?;
    let name = name_of(connection, target).await?;
    let action = if minutes > 0 { format!("silenciou {name} por {}", length(minutes)) } else { format!("encerrou o silêncio de {name}") };
    audit(connection, space, user, &action).await
}

/// Confere se dá para tirar a pessoa da chamada `from` ou, com `to`, levá-la para outro canal. Devolve o nome dele.
pub async fn move_in_call(connection: &Connection, user: i64, space: i64, target: i64, from: Option<i64>, to: Option<i64>) -> Result<String> {
    let access = require_below(connection, user, space, target, MUTE).await?;
    let voice = "SELECT name FROM channels WHERE id = ? AND space_id = ? AND kind = 'voice'";
    if one(connection, voice, args![from, space]).await?.is_none() {
        return Err(fail(StatusCode::NOT_FOUND, "Essa pessoa não está em chamada neste servidor."));
    }
    let name = name_of(connection, target).await?;
    let Some(to) = to else {
        audit(connection, space, user, &format!("desconectou {name} da chamada")).await?;
        return Ok(String::new());
    };
    let place = one(connection, voice, args![to, space]).await?.filter(|_| access.can(target, to, CONNECT));
    let place = place.ok_or_else(|| fail(StatusCode::BAD_REQUEST, "Essa pessoa não pode entrar nesse canal."))?;
    let place = string(&place, "name").to_owned();
    audit(connection, space, user, &format!("moveu {name} para {place}")).await?;
    Ok(place)
}

/// Do mais novo para o mais antigo. `more` diz se há registros antes destes.
pub async fn list_audit(connection: &Connection, user: i64, space: i64, before: i64) -> Result<Json> {
    Access::of_space(connection, user, space).await?.require(user, ADMIN)?;
    let sql = "SELECT id, actor_name, action, created_at FROM audit WHERE space_id = ? AND id < ? ORDER BY id DESC LIMIT ?";
    let mut entries = all(connection, sql, args![space, before, PAGE + 1]).await?;
    let more = entries.len() as i64 > PAGE;
    entries.truncate(PAGE as usize);
    Ok(json!({ "entries": entries, "more": more }))
}

// Convites

/// Quem administra vê todos; os outros, só os que criaram.
pub async fn list_invites(connection: &Connection, user: i64, space: i64) -> Result<Vec<Row>> {
    let access = Access::of_space(connection, user, space).await?;
    let every = i64::from(access.in_space(user) & ADMIN != 0);
    let sql = format!(
        "SELECT i.code, i.uses, i.max_uses, i.expires_at, u.display_name AS author_name FROM invites i JOIN users u ON u.id = i.created_by
         WHERE i.space_id = ? AND (? OR i.created_by = ?) AND {VALID_INVITE} ORDER BY i.rowid DESC"
    );
    Ok(all(connection, &sql, args![space, every, user, now()]).await?)
}

pub async fn delete_invite(connection: &Connection, user: i64, code: &str) -> Result<()> {
    let missing = || fail(StatusCode::NOT_FOUND, "Convite não encontrado.");
    let invite = one(connection, "SELECT space_id, created_by FROM invites WHERE code = ?", args![code]).await?.ok_or_else(missing)?;
    if int(&invite, "created_by") != user {
        let access = Access::of_space(connection, user, int(&invite, "space_id")).await.map_err(|_| missing())?;
        access.require(user, ADMIN).map_err(|_| missing())?;
    }
    run(connection, "DELETE FROM invites WHERE code = ?", args![code]).await?;
    Ok(())
}

// Robôs e webhooks

/// Com `channelId`, é um webhook: só publica naquele canal, pelo endereço secreto. Sem ele, um robô membro do servidor.
/// A chave só aparece nesta resposta; o banco guarda o resumo dela.
pub async fn create_bot(connection: &Connection, user: i64, space: i64, body: &Row) -> Result<Json> {
    Access::of_space(connection, user, space).await?.require(user, ADMIN)?;
    let name = text(body.get("name"), "nome", 40)?;
    let channel = match body.get("channelId") {
        None | Some(Json::Null) => None,
        Some(channel) => {
            let channel = channel.as_i64().unwrap_or(0);
            let sql = "SELECT 1 FROM channels WHERE id = ? AND space_id = ? AND kind <> 'voice'";
            if one(connection, sql, args![channel, space]).await?.is_none() {
                return Err(fail(StatusCode::BAD_REQUEST, "Escolha um canal de texto deste servidor."));
            }
            Some(channel)
        }
    };
    let token = new_token()?;
    let username = format!("robo_{}", new_code()?);
    let tx = begin(connection).await?;
    let sql = "INSERT INTO users (username, display_name, password, bot, created_at) VALUES (?, ?, '', 1, ?) RETURNING id";
    let id = number(&one(&tx, sql, args![username, name.as_str(), now()]).await?, "id");
    run(&tx, "INSERT INTO bots VALUES (?, ?, ?, ?)", args![id, space, channel, hash_token(&token)]).await?;
    if channel.is_none() {
        run(&tx, "INSERT INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)", args![space, id, now()]).await?;
    }
    let kind = if channel.is_some() { "webhook" } else { "robô" };
    audit(&tx, space, user, &format!("criou o {kind} {name}")).await?;
    tx.commit().await?;
    Ok(json!({ "id": id, "token": token }))
}

pub async fn list_bots(connection: &Connection, user: i64, space: i64) -> Result<Vec<Row>> {
    Access::of_space(connection, user, space).await?.require(user, ADMIN)?;
    let sql = "SELECT u.id, u.display_name, b.channel_id FROM bots b JOIN users u ON u.id = b.user_id WHERE b.space_id = ? ORDER BY u.id";
    Ok(all(connection, sql, args![space]).await?)
}

/// As mensagens antigas ficam; o acesso acaba na hora. Devolve quem estava no servidor, para avisar.
pub async fn delete_bot(connection: &Connection, user: i64, space: i64, bot: i64) -> Result<Vec<i64>> {
    let access = Access::of_space(connection, user, space).await?;
    access.require(user, ADMIN)?;
    let sql = "SELECT u.display_name, b.channel_id FROM bots b JOIN users u ON u.id = b.user_id WHERE b.user_id = ? AND b.space_id = ?";
    let row = one(connection, sql, args![bot, space]).await?.ok_or_else(|| fail(StatusCode::NOT_FOUND, "Robô não encontrado."))?;
    let kind = if row["channel_id"].is_null() { "robô" } else { "webhook" };
    let tx = begin(connection).await?;
    remove_member(&tx, space, bot).await?;
    audit(&tx, space, user, &format!("apagou o {kind} {}", string(&row, "display_name"))).await?;
    tx.commit().await?;
    Ok(access.members())
}

/// Autor e canal do webhook.
pub async fn webhook(connection: &Connection, token: &str) -> Result<(i64, i64)> {
    let sql = "SELECT user_id, channel_id FROM bots WHERE token_hash = ? AND channel_id IS NOT NULL";
    let hook = one(connection, sql, args![hash_token(token)]).await?;
    let hook = hook.ok_or_else(|| fail(StatusCode::NOT_FOUND, "Webhook não encontrado."))?;
    Ok((int(&hook, "user_id"), int(&hook, "channel_id")))
}
