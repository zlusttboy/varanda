//! Amizades, bloqueios, conversas a dois e grupos.

use std::collections::HashSet;

use axum::http::StatusCode;
use libsql::Connection;
use serde_json::{Value as Json, json};

use crate::auth::{PROFILE, now};
use crate::db::{Row, all, args, begin, int, number, one, run};
use crate::errors::{HttpError, Result, fail, internal, text};
use crate::permissions::{Access, BLOCKED, DIRECT, VIEW};
use crate::spaces::unread_channels;

const MAX_GROUP: usize = 10;

fn pair(a: i64, b: i64) -> (i64, i64) {
    (a.min(b), a.max(b))
}

async fn is_blocked(connection: &Connection, a: i64, b: i64) -> Result<bool> {
    let sql = "SELECT 1 FROM blocks WHERE (user_id = ?1 AND blocked_id = ?2) OR (user_id = ?2 AND blocked_id = ?1)";
    Ok(one(connection, sql, args![a, b]).await?.is_some())
}

pub async fn list_people(connection: &Connection, user: i64) -> Result<Json> {
    let sql = format!("SELECT u.id, u.username, u.display_name, {PROFILE},
         CASE WHEN f.accepted THEN 'friends' WHEN f.requested_by = ?1 THEN 'outgoing' ELSE 'incoming' END AS tie
       FROM friendships f JOIN users u ON u.id = iif(f.low_id = ?1, f.high_id, f.low_id) WHERE f.low_id = ?1 OR f.high_id = ?1
       UNION ALL SELECT u.id, u.username, u.display_name, {PROFILE}, 'blocked' FROM blocks b JOIN users u ON u.id = b.blocked_id WHERE b.user_id = ?1
       ORDER BY display_name COLLATE NOCASE");
    let mut people = json!({ "friends": [], "incoming": [], "outgoing": [], "blocked": [] });
    for mut person in all(connection, &sql, args![user]).await? {
        let tie = person.remove("tie").unwrap_or_default();
        if let Some(group) = people.get_mut(tie.as_str().unwrap_or_default()).and_then(Json::as_array_mut) {
            group.push(person.into());
        }
    }
    Ok(people)
}

/// Envia o pedido; se a outra pessoa já tinha pedido, aceita. Devolve quem ela é e se já são amigos.
pub async fn request_friend(connection: &Connection, user: i64, body: &Row) -> Result<(i64, bool)> {
    let username = text(body.get("username"), "usuário", 24)?.to_lowercase();
    // A mesma resposta para quem não existe e para bloqueio, para não revelar o bloqueio.
    let missing = || fail(StatusCode::NOT_FOUND, "Não encontramos essa pessoa. Confira o usuário.");
    let other = one(connection, "SELECT id FROM users WHERE username = ? AND bot = 0", args![username]).await?;
    let other = int(&other.ok_or_else(missing)?, "id");
    if other == user {
        return Err(fail(StatusCode::BAD_REQUEST, "Esse usuário é o seu."));
    }
    if is_blocked(connection, user, other).await? {
        return Err(missing());
    }
    let (low, high) = pair(user, other);
    let sql = "SELECT requested_by, accepted FROM friendships WHERE low_id = ? AND high_id = ?";
    match one(connection, sql, args![low, high]).await? {
        Some(tie) if int(&tie, "accepted") == 1 => Err(fail(StatusCode::CONFLICT, "Vocês já são amigos.")),
        Some(tie) if int(&tie, "requested_by") == user => Ok((other, false)),
        Some(_) => accept_friend(connection, user, other).await.map(|()| (other, true)),
        None => {
            let sql = "SELECT 1 FROM users u WHERE u.id = ?2 AND (u.ask_from = 'all' OR u.ask_from = 'shared' AND EXISTS
               (SELECT 1 FROM members a JOIN members b ON b.space_id = a.space_id JOIN spaces s ON s.id = a.space_id WHERE a.user_id = ?1 AND b.user_id = ?2 AND s.direct = 0))";
            if one(connection, sql, args![user, other]).await?.is_none() {
                return Err(fail(StatusCode::FORBIDDEN, "Essa pessoa não aceita pedidos de amizade seus."));
            }
            run(connection, "INSERT INTO friendships (low_id, high_id, requested_by) VALUES (?, ?, ?)", args![low, high, user]).await?;
            Ok((other, false))
        }
    }
}

pub async fn accept_friend(connection: &Connection, user: i64, other: i64) -> Result<()> {
    let (low, high) = pair(user, other);
    let sql = "UPDATE friendships SET accepted = 1 WHERE low_id = ? AND high_id = ? AND accepted = 0 AND requested_by = ?";
    if run(connection, sql, args![low, high, other]).await? != 1 {
        return Err(fail(StatusCode::NOT_FOUND, "Esse pedido não existe mais."));
    }
    Ok(())
}

/// Desfaz a amizade, recusa ou cancela o pedido.
pub async fn remove_friend(connection: &Connection, user: i64, other: i64) -> Result<()> {
    let (low, high) = pair(user, other);
    run(connection, "DELETE FROM friendships WHERE low_id = ? AND high_id = ?", args![low, high]).await?;
    Ok(())
}

pub async fn block(connection: &Connection, user: i64, other: i64) -> Result<()> {
    if other == user || one(connection, "SELECT 1 FROM users WHERE id = ?", args![other]).await?.is_none() {
        return Err(fail(StatusCode::NOT_FOUND, "Pessoa não encontrada."));
    }
    let tx = begin(connection).await?;
    run(&tx, "INSERT OR IGNORE INTO blocks VALUES (?, ?)", args![user, other]).await?;
    remove_friend(&tx, user, other).await?;
    Ok(tx.commit().await?)
}

pub async fn unblock(connection: &Connection, user: i64, other: i64) -> Result<()> {
    run(connection, "DELETE FROM blocks WHERE user_id = ? AND blocked_id = ?", args![user, other]).await?;
    Ok(())
}

/// Todos em `others` são amigos de `user`.
async fn all_friends(connection: &Connection, user: i64, others: &[i64]) -> Result<bool> {
    let sql = "SELECT COUNT(*) AS n FROM json_each(?2) o JOIN friendships f
       ON f.low_id = MIN(?1, o.value) AND f.high_id = MAX(?1, o.value) WHERE f.accepted = 1";
    let found = number(&one(connection, sql, args![user, json!(others).to_string()]).await?, "n");
    Ok(found == others.len() as i64)
}

/// Amigos podem conversar a dois, e pessoas do mesmo servidor também, se a outra aceita. Um bloqueio impede.
async fn may_talk(connection: &Connection, user: i64, other: i64) -> Result<bool> {
    if is_blocked(connection, user, other).await? {
        return Ok(false);
    }
    let sql = "SELECT 1 FROM members a JOIN members b ON b.space_id = a.space_id JOIN spaces s ON s.id = a.space_id JOIN users u ON u.id = b.user_id
       WHERE a.user_id = ? AND b.user_id = ? AND s.direct = 0 AND u.bot = 0 AND u.talk_from = 'all'";
    Ok(all_friends(connection, user, &[other]).await? || one(connection, sql, args![user, other]).await?.is_some())
}

/// Com uma pessoa, abre ou reabre a conversa a dois; com mais, cria um grupo, só com amigos. Devolve a conversa e o canal dela.
pub async fn open_direct(connection: &Connection, user: i64, body: &Row) -> Result<(i64, i64)> {
    let ids: Option<Vec<i64>> = body.get("userIds").and_then(Json::as_array).and_then(|ids| ids.iter().map(Json::as_i64).collect());
    let mut others = ids.unwrap_or_default();
    others.sort();
    others.dedup();
    if others.is_empty() || others.contains(&user) {
        return Err(fail(StatusCode::BAD_REQUEST, "Escolha com quem conversar."));
    }
    if others.len() >= MAX_GROUP {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Um grupo tem até {MAX_GROUP} pessoas.")));
    }
    let group = others.len() > 1;
    let (low, high) = pair(user, others[0]);
    let key = (!group).then(|| format!("{low}:{high}"));
    let sql = "SELECT s.id, c.id AS channel_id FROM spaces s JOIN channels c ON c.space_id = s.id WHERE s.pair_key = ?";
    if let Some(open) = one(connection, sql, args![key.clone()]).await? {
        return Ok((int(&open, "id"), int(&open, "channel_id")));
    }
    if group && !all_friends(connection, user, &others).await? {
        return Err(only_friends());
    }
    if !group && !may_talk(connection, user, others[0]).await? {
        return Err(fail(StatusCode::FORBIDDEN, "Vocês ainda não podem conversar a dois. Peça amizade primeiro."));
    }
    let name = match body.get("name").and_then(Json::as_str) {
        Some(name) if group && !name.trim().is_empty() => text(body.get("name"), "nome do grupo", 60)?,
        _ => String::new(),
    };
    others.push(user);
    let tx = begin(connection).await?;
    let sql = "INSERT INTO spaces (name, owner_id, created_at, direct, pair_key) VALUES (?, ?, ?, 1, ?) RETURNING id";
    let space = number(&one(&tx, sql, args![name, user, now(), key]).await?, "id");
    let sql = "INSERT INTO members (space_id, user_id, joined_at) SELECT ?, value, ? FROM json_each(?)";
    run(&tx, sql, args![space, now(), json!(others).to_string()]).await?;
    let sql = "INSERT INTO channels (space_id, kind, name, position) VALUES (?, 'text', 'conversa', 0) RETURNING id";
    let channel = number(&one(&tx, sql, args![space]).await?, "id");
    tx.commit().await?;
    Ok((space, channel))
}

fn only_friends() -> HttpError {
    fail(StatusCode::FORBIDDEN, "Só amigos podem entrar no grupo.")
}

/// Conversas da pessoa, da mais recente para a mais antiga.
pub async fn list_direct(connection: &Connection, user: i64) -> Result<Vec<Row>> {
    let sql = format!(
        "SELECT s.id, NULLIF(s.name, '') AS name, s.owner_id, s.pair_key IS NULL AS grouped, {BLOCKED} AS blocked, c.id AS channel_id,
           (SELECT level FROM alerts WHERE user_id = mb.user_id AND target = 'channel' AND target_id = c.id) AS alert,
           COALESCE((SELECT created_at FROM messages WHERE channel_id = c.id ORDER BY id DESC LIMIT 1), s.created_at) AS last_at,
           (SELECT json_group_array(json_object('id', id, 'username', username, 'display_name', display_name, 'avatar', avatar, 'bio', bio, 'status_text', status_text, 'mode', mode, 'banner', banner, 'look', look, 'moving', moving)) FROM
              (SELECT u.id, u.username, u.display_name, {PROFILE} FROM members m JOIN users u ON u.id = m.user_id
                WHERE m.space_id = s.id ORDER BY u.display_name COLLATE NOCASE)) AS members
         FROM spaces s JOIN members mb ON mb.space_id = s.id AND mb.user_id = ? JOIN channels c ON c.space_id = s.id
         WHERE s.direct = 1 ORDER BY last_at DESC, s.id DESC"
    );
    let mut rows = all(connection, &sql, args![user]).await?;
    let unread: HashSet<i64> = unread_channels(connection, user).await?.iter().map(|row| int(row, "id")).collect();
    for row in &mut rows {
        let members: Json = serde_json::from_str(row["members"].as_str().unwrap_or("[]")).map_err(internal)?;
        let (group, blocked, news) = (int(row, "grouped") == 1, int(row, "blocked") == 1, unread.contains(&int(row, "channel_id")));
        row.remove("grouped");
        row.remove("blocked");
        row.insert("group".into(), group.into());
        row.insert("perms".into(), if blocked { VIEW } else { DIRECT }.into());
        row.insert("unread".into(), news.into());
        row.insert("members".into(), members);
    }
    Ok(rows)
}

async fn require_group(connection: &Connection, user: i64, space: i64) -> Result<Access> {
    let access = Access::of_place(connection, user, space).await?;
    if access.group { Ok(access) } else { Err(fail(StatusCode::NOT_FOUND, "Grupo não encontrado.")) }
}

pub async fn rename_group(connection: &Connection, user: i64, space: i64, body: &Row) -> Result<()> {
    require_group(connection, user, space).await?;
    let name = text(body.get("name"), "nome do grupo", 60)?;
    run(connection, "UPDATE spaces SET name = ? WHERE id = ?", args![name, space]).await?;
    Ok(())
}

pub async fn add_to_group(connection: &Connection, user: i64, space: i64, other: i64) -> Result<()> {
    let members = require_group(connection, user, space).await?.members();
    if !all_friends(connection, user, &[other]).await? {
        return Err(only_friends());
    }
    if !members.contains(&other) && members.len() >= MAX_GROUP {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Um grupo tem até {MAX_GROUP} pessoas.")));
    }
    run(connection, "INSERT OR IGNORE INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)", args![space, other, now()]).await?;
    Ok(())
}

/// Sair, ou tirar alguém, que só o dono pode. O grupo passa para quem está há mais tempo; vazio, é apagado.
/// Devolve quem estava nele, para avisar.
pub async fn remove_from_group(connection: &Connection, user: i64, space: i64, target: i64) -> Result<Vec<i64>> {
    let access = require_group(connection, user, space).await?;
    if target != user && access.owner != user {
        return Err(fail(StatusCode::FORBIDDEN, "Só o dono do grupo pode tirar alguém."));
    }
    if !access.is_member(target) {
        return Err(fail(StatusCode::NOT_FOUND, "Essa pessoa não está no grupo."));
    }
    let tx = begin(connection).await?;
    run(&tx, "DELETE FROM members WHERE space_id = ? AND user_id = ?", args![space, target]).await?;
    match one(&tx, "SELECT user_id FROM members WHERE space_id = ? ORDER BY joined_at, rowid LIMIT 1", args![space]).await? {
        None => run(&tx, "DELETE FROM spaces WHERE id = ?", args![space]).await?,
        Some(next) if target == access.owner => {
            run(&tx, "UPDATE spaces SET owner_id = ? WHERE id = ?", args![int(&next, "user_id"), space]).await?
        }
        Some(_) => 0,
    };
    tx.commit().await?;
    Ok(access.members())
}
