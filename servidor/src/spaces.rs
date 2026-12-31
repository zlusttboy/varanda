use std::collections::{HashMap, HashSet};

use axum::http::StatusCode;
use libsql::Connection;
use serde_json::{Value as Json, json};

use crate::auth::{PROFILE, VALID_INVITE, new_code, now};
use crate::db::{Row, all, args, begin, int, number, one, run, string};
use crate::errors::{Result, fail, optional_count, text};
use crate::permissions::{Access, DEFAULT, INVITE, MANAGE_MESSAGES, SEND, VIEW};

pub async fn create_space(connection: &Connection, owner: i64, body: &Row) -> Result<Row> {
    let name = text(body.get("name"), "nome do servidor", 60)?;
    let tx = begin(connection).await?;
    let sql = "INSERT INTO spaces (name, owner_id, created_at) VALUES (?, ?, ?) RETURNING id, name, owner_id";
    let space = one(&tx, sql, args![name, owner, now()]).await?.unwrap_or_default();
    let id = int(&space, "id");
    run(&tx, "INSERT INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)", args![id, owner, now()]).await?;
    run(&tx, "INSERT INTO roles (space_id, name, position, perms, everyone) VALUES (?, 'Todos', 0, ?, 1)", args![id, DEFAULT]).await?;
    let sql = "INSERT INTO channels (space_id, kind, name, position) VALUES (?1, 'text', 'geral', 0), (?1, 'voice', 'Sala', 1)";
    run(&tx, sql, args![id]).await?;
    tx.commit().await?;
    Ok(space)
}

/// Menções ainda não vistas: canal, servidor e quantas.
async fn unseen_mentions(connection: &Connection, user: i64) -> Result<HashMap<i64, (i64, i64)>> {
    let sql = "SELECT c.id, c.space_id, COUNT(*) AS n FROM mentions x JOIN messages m ON m.id = x.message_id JOIN channels c ON c.id = m.channel_id
       WHERE x.user_id = ? AND x.seen = 0 GROUP BY c.id";
    let rows = all(connection, sql, args![user]).await?;
    Ok(rows.iter().map(|row| (int(row, "id"), (int(row, "space_id"), int(row, "n")))).collect())
}

/// Canais com mensagem de outra pessoa ainda não lida, contando só a partir da entrada no servidor.
/// Os silenciados ficam de fora, e os de "só menções" só entram com uma menção.
pub async fn unread_channels(connection: &Connection, user: i64) -> Result<Vec<Row>> {
    let sql = "SELECT c.id, c.space_id FROM channels c JOIN members mb ON mb.space_id = c.space_id AND mb.user_id = ?1
       LEFT JOIN reads r ON r.channel_id = c.id AND r.user_id = ?1
       LEFT JOIN alerts near ON near.user_id = ?1 AND near.target = 'channel' AND near.target_id = c.id
       LEFT JOIN alerts far ON far.user_id = ?1 AND far.target = 'space' AND far.target_id = c.space_id
       WHERE (COALESCE(near.level, far.level, 'all') = 'all' OR COALESCE(near.level, far.level) = 'mentions'
           AND EXISTS (SELECT 1 FROM mentions x JOIN messages m ON m.id = x.message_id WHERE x.user_id = ?1 AND x.seen = 0 AND m.channel_id = c.id))
         AND EXISTS (SELECT 1 FROM messages m WHERE m.channel_id = c.id AND m.thread_id IS NULL
         AND m.id > COALESCE(r.message_id, 0) AND m.author_id <> ?1 AND m.created_at >= mb.joined_at)";
    Ok(all(connection, sql, args![user]).await?)
}

pub async fn list_spaces(connection: &Connection, user: i64) -> Result<Vec<Row>> {
    let sql = "SELECT s.id, s.name, s.owner_id, s.icon FROM spaces s JOIN members m ON m.space_id = s.id
       WHERE m.user_id = ? AND s.direct = 0 ORDER BY m.joined_at, s.id";
    let mut spaces = all(connection, sql, args![user]).await?;
    let unread = unread_channels(connection, user).await?;
    let mentions = unseen_mentions(connection, user).await?;
    for space in &mut spaces {
        let id = int(space, "id");
        let called: Vec<(i64, i64)> = mentions.iter().filter(|(_, (place, _))| *place == id).map(|(channel, (_, n))| (*channel, *n)).collect();
        let channels: Vec<i64> = unread.iter().filter(|row| int(row, "space_id") == id).map(|row| int(row, "id")).collect();
        let (mut news, mut count) = (false, 0);
        if !channels.is_empty() || !called.is_empty() {
            let access = Access::of_space(connection, user, id).await?;
            news = channels.iter().any(|channel| access.can(user, *channel, VIEW));
            count = called.iter().filter(|(channel, _)| access.can(user, *channel, VIEW)).map(|(_, n)| n).sum();
        }
        space.insert("mentions".into(), count.into());
        space.insert("unread".into(), news.into());
    }
    Ok(spaces)
}

pub async fn get_space(connection: &Connection, user: i64, id: i64) -> Result<Json> {
    let access = Access::of_space(connection, user, id).await?;
    let unread: HashSet<i64> = unread_channels(connection, user).await?.iter().map(|row| int(row, "id")).collect();
    let mentions = unseen_mentions(connection, user).await?;
    let levels = all(connection, "SELECT target, target_id, level FROM alerts WHERE user_id = ?", args![user]).await?;
    let level = |target: &str, id: i64| {
        let row = levels.iter().find(|row| string(row, "target") == target && int(row, "target_id") == id);
        row.map_or(Json::Null, |row| row["level"].clone())
    };
    let mut channels = all(connection, "SELECT * FROM channels WHERE space_id = ? ORDER BY position, id", args![id]).await?;
    channels.retain_mut(|channel| {
        let channel_id = int(channel, "id");
        let perms = access.in_channel(user, channel_id);
        channel.insert("perms".into(), perms.into());
        channel.insert("unread".into(), unread.contains(&channel_id).into());
        channel.insert("mentions".into(), mentions.get(&channel_id).map_or(0, |(_, n)| *n).into());
        channel.insert("alert".into(), level("channel", channel_id));
        perms & VIEW != 0
    });
    let members = format!("SELECT u.id, u.username, u.display_name, {PROFILE}, u.bot, m.muted_until FROM members m JOIN users u ON u.id = m.user_id
       WHERE m.space_id = ? ORDER BY u.display_name COLLATE NOCASE");
    Ok(json!({
        "space": one(connection, "SELECT id, name, owner_id, icon, cover FROM spaces WHERE id = ?", args![id]).await?,
        "perms": access.in_space(user),
        "alert": level("space", id),
        "categories": all(connection, "SELECT * FROM categories WHERE space_id = ? ORDER BY position, id", args![id]).await?,
        "channels": channels,
        "emojis": all(connection, "SELECT e.id, e.name, e.image, e.sticker, i.type = 'image/gif' AS moves FROM emojis e JOIN images i ON i.id = e.image WHERE e.space_id = ? ORDER BY e.name", args![id]).await?,
        "roles": all(connection, "SELECT * FROM roles WHERE space_id = ? ORDER BY position DESC, id", args![id]).await?,
        "members": all(connection, &members, args![id]).await?,
        "memberRoles": all(connection, "SELECT role_id, user_id FROM member_roles WHERE space_id = ?", args![id]).await?,
    }))
}

/// Canais de todos os servidores em que a pessoa pode escrever, para onde ela pode encaminhar.
pub async fn list_writable(connection: &Connection, user: i64) -> Result<Vec<Row>> {
    let sql = "SELECT c.id, c.name, c.kind, c.space_id, s.name AS space FROM channels c JOIN spaces s ON s.id = c.space_id
       JOIN members m ON m.space_id = s.id AND m.user_id = ? WHERE s.direct = 0 AND c.kind <> 'voice' ORDER BY m.joined_at, s.id, c.position, c.id";
    let mut channels = all(connection, sql, args![user]).await?;
    let mut spaces = HashMap::new();
    for space in channels.iter().map(|row| int(row, "space_id")).collect::<HashSet<_>>() {
        spaces.insert(space, Access::of_space(connection, user, space).await?);
    }
    channels.retain(|row| {
        let perm = if string(row, "kind") == "news" { MANAGE_MESSAGES } else { SEND };
        spaces.get(&int(row, "space_id")).is_some_and(|access| access.can(user, int(row, "id"), perm))
    });
    Ok(channels)
}

pub async fn create_invite(connection: &Connection, user: i64, space: i64, body: &Row) -> Result<String> {
    Access::of_space(connection, user, space).await?.require(user, INVITE)?;
    let max_uses = optional_count(body.get("maxUses"), "limite de usos")?;
    // Um século basta, e a conta em milissegundos não estoura.
    let expires_at = optional_count(body.get("expiresIn"), "validade")?.map(|seconds| now() + seconds.min(3_155_760_000) * 1000);
    let code = new_code()?;
    let sql = "INSERT INTO invites (code, space_id, created_by, max_uses, expires_at) VALUES (?, ?, ?, ?, ?)";
    run(connection, sql, args![code.as_str(), space, user, max_uses, expires_at]).await?;
    Ok(code)
}

pub async fn accept_invite(connection: &Connection, user: i64, body: &Row) -> Result<i64> {
    let code = body.get("code").and_then(Json::as_str).unwrap_or_default().trim();
    let tx = begin(connection).await?;
    let invite = one(&tx, &format!("SELECT space_id FROM invites WHERE code = ? AND {VALID_INVITE}"), args![code, now()]).await?;
    if invite.is_none() {
        return Err(fail(StatusCode::NOT_FOUND, "Este convite não vale mais. Peça outro a quem convidou você."));
    }
    let space = number(&invite, "space_id");
    if one(&tx, "SELECT 1 FROM bans WHERE space_id = ? AND user_id = ?", args![space, user]).await?.is_some() {
        return Err(fail(StatusCode::FORBIDDEN, "Você não pode entrar neste servidor."));
    }
    let joined = run(&tx, "INSERT OR IGNORE INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)", args![space, user, now()]).await?;
    // Quem já é membro não gasta o convite.
    if joined > 0 {
        run(&tx, "UPDATE invites SET uses = uses + 1 WHERE code = ?", args![code]).await?;
    }
    tx.commit().await?;
    Ok(space)
}
