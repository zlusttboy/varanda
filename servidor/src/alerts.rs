//! Avisos do Windows: quem quer saber de cada mensagem nova, ou só quando é chamado. O app só mostra quando a janela não está em uso.

use std::collections::HashMap;

use axum::http::StatusCode;
use libsql::Connection;
use serde_json::{Value as Json, json};

use crate::db::{Row, args, int, one, run, string};
use crate::errors::{Result, fail, internal};
use crate::messages::{Seen, list};
use crate::permissions::Access;

const MAX_BODY: usize = 200;

/// O canal vale mais que o servidor. `level` nulo volta ao padrão: o canal segue o servidor, e o servidor avisa.
/// Devolve o servidor ou a conversa, e se é conversa direta.
pub async fn set_alert(connection: &Connection, user: i64, body: &Row) -> Result<(i64, bool)> {
    let id = body.get("targetId").and_then(Json::as_i64).unwrap_or(0);
    let target = body.get("target").and_then(Json::as_str).unwrap_or_default();
    let access = match target {
        "space" => Access::of_place(connection, user, id).await?,
        "channel" => Access::of_channel(connection, user, id).await?,
        _ => return Err(fail(StatusCode::BAD_REQUEST, "Escolha um canal ou servidor.")),
    };
    match body.get("level") {
        None | Some(Json::Null) => {
            run(connection, "DELETE FROM alerts WHERE user_id = ? AND target = ? AND target_id = ?", args![user, target, id]).await?;
        }
        Some(Json::String(level)) if ["all", "mentions", "none"].contains(&level.as_str()) => {
            run(connection, "INSERT OR REPLACE INTO alerts VALUES (?, ?, ?, ?)", args![user, target, id, level.as_str()]).await?;
        }
        _ => return Err(fail(StatusCode::BAD_REQUEST, "Escolha quais avisos quer receber.")),
    }
    Ok((access.id, access.direct))
}

/// Quem deve ser avisado da mensagem, e o aviso: um para quem ela chama, outro para o resto.
/// Em tópico, só quem foi chamado.
pub async fn alert(connection: &Connection, seen: &Seen) -> Result<Vec<(Vec<i64>, Json)>> {
    let (message, channel) = (&seen.message, seen.channel());
    let sql = "SELECT s.name AS space, c.name AS channel,
         (SELECT json_group_object(m.user_id, iif(u.mode = 'dnd', 'none', COALESCE(near.level, far.level))) FROM members m JOIN users u ON u.id = m.user_id
            LEFT JOIN alerts near ON near.user_id = m.user_id AND near.target = 'channel' AND near.target_id = c.id
            LEFT JOIN alerts far ON far.user_id = m.user_id AND far.target = 'space' AND far.target_id = s.id
            WHERE m.space_id = s.id AND (u.mode = 'dnd' OR COALESCE(near.level, far.level, 'all') <> 'all')) AS levels
       FROM channels c JOIN spaces s ON s.id = c.space_id WHERE c.id = ?";
    let Some(place) = one(connection, sql, args![channel]).await? else { return Ok(Vec::new()) };
    let levels: HashMap<i64, String> = serde_json::from_str(string(&place, "levels")).map_err(internal)?;
    let level = |user: &i64| levels.get(user).map_or("all", String::as_str);
    let author = int(message, "author_id");
    let called = list(message, "mentions");
    let people = seen.viewers().into_iter().filter(|user| *user != author && level(user) != "none");
    let (named, mut rest): (Vec<i64>, Vec<i64>) = people.partition(|user| called.iter().any(|id| id == user));
    rest.retain(|user| level(user) == "all" && message["thread_id"].is_null());

    let (name, space) = (string(message, "author_name"), string(&place, "space"));
    let title = |name: &str| match (seen.access.direct, space) {
        (true, "") => string(message, "author_name").to_owned(),
        (true, group) => format!("{name} em {group}"),
        (false, space) => format!("{name} em {}, {space}", string(&place, "channel")),
    };
    let body: String = string(message, "body").chars().take(MAX_BODY).collect();
    let spoken = list(message, "files").first().is_some_and(|file| file["type"] == "audio/wav");
    let body = if !body.is_empty() { body } else if spoken { "Enviou um áudio".into() } else { "Enviou um arquivo".into() };
    let event = |title: String| {
        json!({ "type": "alert", "spaceId": seen.access.id, "channelId": channel, "authorId": author, "direct": seen.access.direct, "title": title, "body": body })
    };
    let both = [(named, event(title(&format!("{name} chamou você")))), (rest, event(title(name)))];
    Ok(both.into_iter().filter(|(people, _)| !people.is_empty()).collect())
}
