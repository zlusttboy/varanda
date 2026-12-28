use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket};
use serde_json::{Value as Json, json};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::time::{Instant, interval_at, timeout};

use crate::app::App;
use crate::auth::{now, session_user};
use crate::db::{all, args, int, string};
use crate::errors::Result;

const HEARTBEAT: Duration = Duration::from_secs(30);
const SEND_LIMIT: Duration = Duration::from_secs(10);
/// Eventos que esperam uma conexão lenta. Passou disso, ela cai, e o app busca o que faltou ao voltar.
const WAITING: usize = 256;
/// O app volta para a tela de entrada ao receber este código.
const SESSION_ENDED: u16 = 4001;

struct Client {
    user: i64,
    session: String,
    events: Sender<Utf8Bytes>,
}

/// Quem está conectado agora.
#[derive(Default)]
pub struct Hub(Mutex<(u64, HashMap<u64, Client>)>);

impl Hub {
    fn clients(&self) -> MutexGuard<'_, (u64, HashMap<u64, Client>)> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn online(&self) -> HashSet<i64> {
        self.clients().1.values().map(|client| client.user).collect()
    }

    /// Quem chama já decidiu, com as permissões de agora, quem recebe.
    pub fn publish(&self, to: &[i64], event: Json) {
        let text = Utf8Bytes::from(event.to_string());
        self.clients().1.retain(|_, client| !to.contains(&client.user) || client.events.try_send(text.clone()).is_ok());
    }

    /// Pessoas que passaram a se ver agora ficam sabendo quem delas está conectado.
    pub fn meet(&self, people: &[i64]) {
        for user in self.online().into_iter().filter(|user| people.contains(user)) {
            self.publish(people, presence(user, true));
        }
    }

    /// Devolve o número da conexão e se ela é a primeira da pessoa.
    fn join(&self, user: i64, session: String) -> (u64, bool, Receiver<Utf8Bytes>) {
        let (events, receiver) = channel(WAITING);
        let mut clients = self.clients();
        let first = !clients.1.values().any(|client| client.user == user);
        clients.0 += 1;
        let id = clients.0;
        clients.1.insert(id, Client { user, session, events });
        (id, first, receiver)
    }

    /// Devolve se era a última conexão da pessoa.
    fn leave(&self, id: u64, user: i64) -> bool {
        let mut clients = self.clients();
        clients.1.remove(&id);
        !clients.1.values().any(|client| client.user == user)
    }
}

fn presence(user: i64, online: bool) -> Json {
    json!({ "type": "presence", "userId": user, "online": online })
}

/// Fecha as conexões cuja sessão deixou de valer.
pub async fn drop_ended(app: &App) -> Result<()> {
    let sessions = all(&*app.db.lease().await?, "SELECT token_hash FROM sessions WHERE expires_at > ?", args![now()]).await?;
    let valid: HashSet<&str> = sessions.iter().map(|row| string(row, "token_hash")).collect();
    app.hub.clients().1.retain(|_, client| valid.contains(client.session.as_str()));
    Ok(())
}

/// Amigos e pessoas que dividem servidor ou conversa com `user`, incluindo ela mesma.
async fn contacts(app: &App, user: i64) -> Result<Vec<i64>> {
    let sql = "SELECT ?1 AS id UNION SELECT b.user_id FROM members a JOIN members b ON b.space_id = a.space_id WHERE a.user_id = ?1
       UNION SELECT high_id FROM friendships WHERE accepted = 1 AND low_id = ?1
       UNION SELECT low_id FROM friendships WHERE accepted = 1 AND high_id = ?1";
    Ok(all(&*app.db.lease().await?, sql, args![user]).await?.iter().map(|row| int(row, "id")).collect())
}

async fn announce(app: &App, user: i64, online: bool) {
    // Sem o banco, ninguém é avisado agora; o app acerta a lista ao reconectar.
    if let Ok(people) = contacts(app, user).await {
        app.hub.publish(&people, presence(user, online));
    }
}

async fn send(socket: &mut WebSocket, message: Message) -> bool {
    matches!(timeout(SEND_LIMIT, socket.send(message)).await, Ok(Ok(())))
}

/// Uma falha do banco não derruba quem está conectado.
async fn ended(app: &App, session: &str) -> bool {
    matches!(session_user(&app.db, session).await, Ok(None))
}

pub async fn serve(app: Arc<App>, mut socket: WebSocket, user: i64, session: String) {
    let (id, first, mut events) = app.hub.join(user, session.clone());
    if first {
        announce(&app, user, true).await;
    }
    let online = app.hub.online();
    let near: Vec<i64> = contacts(&app, user).await.unwrap_or_default().into_iter().filter(|id| online.contains(id)).collect();
    let mut open = send(&mut socket, Message::Text(json!({ "type": "ready", "online": near }).to_string().into())).await;

    let mut beat = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    let mut alive = true;
    while open {
        tokio::select! {
            event = events.recv() => match event {
                Some(event) => open = send(&mut socket, Message::Text(event)).await,
                // A sessão acabou, ou a fila encheu e o app deve reconectar.
                None => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_)) | Err(_)) | None => open = false,
                Some(Ok(_)) => alive = true,
            },
            _ = beat.tick() => {
                if !alive || ended(&app, &session).await {
                    break;
                }
                alive = false;
                open = send(&mut socket, Message::Ping(Default::default())).await;
            }
        }
    }
    if open && ended(&app, &session).await {
        let reason = CloseFrame { code: SESSION_ENDED, reason: "Sessão encerrada".into() };
        send(&mut socket, Message::Close(Some(reason))).await;
    }
    if app.hub.leave(id, user) {
        announce(&app, user, false).await;
    }
}
