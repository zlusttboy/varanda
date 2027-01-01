//! O que fica para depois: favoritas, lembretes, mensagens agendadas e a caixa de entrada.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::http::StatusCode;
use libsql::Connection;
use serde_json::{Value as Json, json};
use tokio::time::{MissedTickBehavior, interval};

use crate::app::{App, delivered};
use crate::auth::now;
use crate::db::{Row, all, args, int, number, one, run, string};
use crate::errors::{Result, fail, text};
use crate::messages::{self, require_message, require_send, select};
use crate::permissions::{Access, VIEW};
use crate::spaces::unread_channels;

const MAX_SAVED: i64 = 200;
const MAX_SCHEDULED: i64 = 50;
const YEAR: i64 = 366 * 24 * 60 * 60 * 1000;
/// De quanto em quanto tempo se olha o relógio. Só vai ao banco quando há o que fazer: cada ida gasta do tráfego grátis.
// shortcut: com o servidor dormindo no plano grátis, a entrega espera alguém acordá-lo; rever se ele mudar de plano.
const BEAT: Duration = Duration::from_secs(20);

fn moment(value: Option<&Json>) -> Result<i64> {
    let at = value.and_then(Json::as_i64).filter(|at| *at > now() && *at < now() + YEAR);
    at.ok_or_else(|| fail(StatusCode::BAD_REQUEST, "Escolha um horário que ainda não passou, até daqui a um ano."))
}

/// Com `remindAt`, também lembra a pessoa na hora pedida.
pub async fn save(connection: &Connection, user: i64, id: i64, body: &Row) -> Result<()> {
    require_message(connection, user, id).await?;
    let remind = body.get("remindAt").map(|at| moment(Some(at))).transpose()?;
    let others = one(connection, "SELECT COUNT(*) AS n FROM saved WHERE user_id = ? AND message_id <> ?", args![user, id]).await?;
    if number(&others, "n") >= MAX_SAVED {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Você já tem {MAX_SAVED} favoritas. Tire alguma antes.")));
    }
    let sql = "INSERT INTO saved VALUES (?, ?, ?, ?) ON CONFLICT DO UPDATE SET remind_at = COALESCE(excluded.remind_at, remind_at)";
    run(connection, sql, args![user, id, now(), remind]).await?;
    Ok(())
}

pub async fn forget(connection: &Connection, user: i64, id: i64) -> Result<()> {
    run(connection, "DELETE FROM saved WHERE user_id = ? AND message_id = ?", args![user, id]).await?;
    Ok(())
}

pub async fn schedule(connection: &Connection, user: i64, channel: i64, body: &Row) -> Result<()> {
    require_send(connection, user, channel).await?;
    let (content, at) = (text(body.get("body"), "mensagem", 4000)?, moment(body.get("at"))?);
    let waiting = one(connection, "SELECT COUNT(*) AS n FROM scheduled WHERE author_id = ?", args![user]).await?;
    if number(&waiting, "n") >= MAX_SCHEDULED {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Você já tem {MAX_SCHEDULED} mensagens agendadas. Apague alguma antes.")));
    }
    let sql = "INSERT INTO scheduled (author_id, channel_id, body, send_at) VALUES (?, ?, ?, ?)";
    run(connection, sql, args![user, channel, content, at]).await?;
    Ok(())
}

pub async fn unschedule(connection: &Connection, user: i64, id: i64) -> Result<()> {
    run(connection, "DELETE FROM scheduled WHERE id = ? AND author_id = ?", args![id, user]).await?;
    Ok(())
}

/// Lugar de cada canal citado que a pessoa ainda vê.
async fn places(connection: &Connection, user: i64, channels: HashSet<i64>) -> Result<HashMap<i64, Json>> {
    let sql = "SELECT c.id, c.name, c.space_id, s.name AS space, s.direct FROM channels c JOIN spaces s ON s.id = c.space_id
       WHERE c.id IN (SELECT value FROM json_each(?))";
    let mut spaces = HashMap::new();
    let mut found = HashMap::new();
    for row in all(connection, sql, args![json!(channels).to_string()]).await? {
        let (id, space) = (int(&row, "id"), int(&row, "space_id"));
        if !spaces.contains_key(&space) {
            spaces.insert(space, Access::around(connection, id).await?);
        }
        if spaces[&space].as_ref().is_some_and(|access| access.can(user, id, VIEW)) {
            found.insert(id, json!({ "spaceId": space, "space": row["space"], "channel": row["name"], "direct": int(&row, "direct") == 1 }));
        }
    }
    Ok(found)
}

/// Não lidas, até três por canal; menções; favoritas, com a hora do lembrete; e agendadas. Cada uma com o lugar dela.
pub async fn inbox(connection: &Connection, user: i64) -> Result<Json> {
    let fresh: Vec<i64> = unread_channels(connection, user).await?.iter().map(|row| int(row, "id")).collect();
    let rest = "WHERE m.id IN (SELECT id FROM (
         SELECT n.id, ROW_NUMBER() OVER (PARTITION BY n.channel_id ORDER BY n.id DESC) AS place FROM messages n
           JOIN channels c ON c.id = n.channel_id JOIN members mb ON mb.space_id = c.space_id AND mb.user_id = ?1
           LEFT JOIN reads r ON r.channel_id = n.channel_id AND r.user_id = ?1
           WHERE n.channel_id IN (SELECT value FROM json_each(?2)) AND n.thread_id IS NULL AND n.author_id <> ?1
             AND n.id > COALESCE(r.message_id, 0) AND n.created_at >= mb.joined_at) WHERE place <= 3)
       ORDER BY m.id DESC LIMIT 60";
    let unread = select(connection, rest, args![user, json!(fresh).to_string()]).await?;
    let rest = "WHERE m.id IN (SELECT message_id FROM mentions WHERE user_id = ? ORDER BY message_id DESC LIMIT 50) ORDER BY m.id DESC";
    let mentions = select(connection, rest, args![user]).await?;
    let kept = all(connection, "SELECT message_id, remind_at FROM saved WHERE user_id = ? ORDER BY created_at DESC, rowid DESC", args![user]).await?;
    let ids: Vec<i64> = kept.iter().map(|row| int(row, "message_id")).collect();
    let mut saved = select(connection, "WHERE m.id IN (SELECT value FROM json_each(?))", args![json!(ids).to_string()]).await?;
    saved.sort_by_key(|row| ids.iter().position(|id| *id == int(row, "id")));
    for row in &mut saved {
        let about = kept.iter().find(|kept| int(kept, "message_id") == int(row, "id"));
        row.insert("remind_at".into(), about.map_or(Json::Null, |about| about["remind_at"].clone()));
    }
    let sql = "SELECT id, channel_id, body, send_at, refused FROM scheduled WHERE author_id = ? ORDER BY send_at, id";
    let scheduled = all(connection, sql, args![user]).await?;

    let mut lists = [unread, mentions, saved, scheduled];
    let places = places(connection, user, lists.iter().flatten().map(|row| int(row, "channel_id")).collect()).await?;
    for row in lists.iter_mut().flatten() {
        if let Some(place) = places.get(&int(row, "channel_id")) {
            row.insert("place".into(), place.clone());
        }
    }
    lists.iter_mut().for_each(|rows| rows.retain(|row| row.contains_key("place")));
    let [unread, mentions, saved, scheduled] = lists;
    Ok(json!({ "unread": unread, "mentions": mentions, "saved": saved, "scheduled": scheduled }))
}

/// Entrega o que chegou a hora. Se o banco falhar no meio, o resto fica para a próxima volta.
pub async fn deliver(app: &App) -> Result<()> {
    let connection = app.db.lease().await?;
    for row in all(&connection, "SELECT * FROM scheduled WHERE send_at <= ? AND refused = 0 ORDER BY send_at, id LIMIT 50", args![now()]).await? {
        let id = int(&row, "id");
        // Com o número dela no envio, uma volta que parou no meio não manda de novo.
        let body = Row::from_iter([("body".to_owned(), row["body"].clone()), ("nonce".to_owned(), format!("agendada-{id}").into())]);
        match messages::send_message(&connection, int(&row, "author_id"), int(&row, "channel_id"), &body).await {
            Ok(sent) => {
                let _ = delivered(app, &connection, sent).await?;
                run(&connection, "DELETE FROM scheduled WHERE id = ?", args![id]).await?;
            }
            Err(error) if error.status.is_server_error() => return Err(error),
            // A pessoa não pode mais escrever lá: fica na lista dela como recusada.
            Err(_) => drop(run(&connection, "UPDATE scheduled SET refused = 1 WHERE id = ?", args![id]).await?),
        }
    }
    let reminders = all(&connection, "SELECT user_id, message_id FROM saved WHERE remind_at <= ? ORDER BY remind_at LIMIT 200", args![now()]).await?;
    let full = reminders.len() == 200;
    for row in reminders {
        let (user, id) = (int(&row, "user_id"), int(&row, "message_id"));
        // Quem está fora recebe quando voltar: a conexão dele manda conferir de novo.
        if app.hub.sessions(user).is_empty() {
            continue;
        }
        match require_message(&connection, user, id).await {
            Ok(seen) => app.hub.publish(&[user], json!({
                "type": "reminder", "messageId": id, "threadId": seen.message["thread_id"], "channelId": seen.channel(), "spaceId": seen.access.id,
                "direct": seen.access.direct, "author": string(&seen.message, "author_name"), "body": seen.message["body"],
            })),
            Err(error) if error.status.is_server_error() => return Err(error),
            Err(_) => {}
        }
        run(&connection, "UPDATE saved SET remind_at = NULL WHERE user_id = ? AND message_id = ?", args![user, id]).await?;
    }
    let sql = "SELECT MIN(at) AS at FROM (SELECT MIN(send_at) AS at FROM scheduled WHERE refused = 0 UNION ALL SELECT MIN(remind_at) FROM saved WHERE remind_at > ?)";
    let next = one(&connection, sql, args![now()]).await?.and_then(|row| row["at"].as_i64()).unwrap_or(i64::MAX);
    // Ainda com a vez no banco: quem agendar depois disto manda conferir de novo.
    app.due.store(if full { 0 } else { next }, Ordering::SeqCst);
    Ok(())
}

pub async fn watch(app: Arc<App>) {
    let mut beat = interval(BEAT);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        beat.tick().await;
        if app.due.load(Ordering::SeqCst) > now() {
            continue;
        }
        // A falha já foi para o registro; a próxima volta tenta de novo.
        let _ = deliver(&app).await;
    }
}
