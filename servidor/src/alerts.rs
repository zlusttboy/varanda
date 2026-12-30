//! Avisos do Windows: quem quer saber de cada mensagem nova. O app só mostra quando a janela não está em uso.

use axum::http::StatusCode;
use libsql::Connection;
use serde_json::{Value as Json, json};

use crate::db::{Row, args, int, one, run, string};
use crate::errors::{Result, fail, internal};
use crate::messages::Seen;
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
        Some(Json::String(level)) if level == "all" || level == "none" => {
            run(connection, "INSERT OR REPLACE INTO alerts VALUES (?, ?, ?, ?)", args![user, target, id, level.as_str()]).await?;
        }
        _ => return Err(fail(StatusCode::BAD_REQUEST, "Escolha se quer receber avisos.")),
    }
    Ok((access.id, access.direct))
}

/// Quem deve ser avisado da mensagem, e o aviso. Resposta em tópico não avisa, como também não marca o canal.
pub async fn alert(connection: &Connection, seen: &Seen) -> Result<Option<(Vec<i64>, Json)>> {
    let (message, channel) = (&seen.message, seen.channel());
    if !message["thread_id"].is_null() {
        return Ok(None);
    }
    let sql = "SELECT s.name AS space, c.name AS channel,
         (SELECT json_group_array(m.user_id) FROM members m
            LEFT JOIN alerts near ON near.user_id = m.user_id AND near.target = 'channel' AND near.target_id = c.id
            LEFT JOIN alerts far ON far.user_id = m.user_id AND far.target = 'space' AND far.target_id = s.id
            WHERE m.space_id = s.id AND COALESCE(near.level, far.level, 'all') = 'none') AS quiet
       FROM channels c JOIN spaces s ON s.id = c.space_id WHERE c.id = ?";
    let Some(place) = one(connection, sql, args![channel]).await? else { return Ok(None) };
    let quiet: Vec<i64> = serde_json::from_str(string(&place, "quiet")).map_err(internal)?;
    let author = int(message, "author_id");
    let people = seen.viewers().into_iter().filter(|user| *user != author && !quiet.contains(user)).collect();

    let (name, space) = (string(message, "author_name"), string(&place, "space"));
    let title = match (seen.access.direct, space) {
        (true, "") => name.to_owned(),
        (true, group) => format!("{name} em {group}"),
        (false, space) => format!("{name} em {}, {space}", string(&place, "channel")),
    };
    let body: String = string(message, "body").chars().take(MAX_BODY).collect();
    let body = if body.is_empty() { "Enviou um arquivo".into() } else { body };
    let event = json!({ "type": "alert", "spaceId": seen.access.id, "channelId": channel, "direct": seen.access.direct, "title": title, "body": body });
    Ok(Some((people, event)))
}
