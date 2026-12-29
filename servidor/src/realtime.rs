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
use crate::permissions::{Access, VIEW};
use crate::voice::{self, Passes};

const HEARTBEAT: Duration = Duration::from_secs(30);
const SEND_LIMIT: Duration = Duration::from_secs(10);
/// Eventos que esperam uma conexão lenta. Passou disso, ela cai, e o app busca o que faltou ao voltar.
const WAITING: usize = 256;
/// O app volta para a tela de entrada ao receber este código.
const SESSION_ENDED: u16 = 4001;

/// Sons do painel da chamada. O app gera cada um na hora; aqui só se confere o nome.
const SOUNDS: [&str; 8] = ["sino", "tambor", "cuica", "palmas", "grilo", "corneta", "vitoria", "queda"];
const BETWEEN_SOUNDS: Duration = Duration::from_secs(1);

/// Como a pessoa está na chamada.
#[derive(Clone, PartialEq)]
struct InCall {
    channel: i64,
    muted: bool,
    deafened: bool,
    camera: bool,
    screen: bool,
}

impl InCall {
    fn read(state: &Json) -> Option<InCall> {
        let on = |field: &str| state[field] == true;
        let channel = state["channelId"].as_i64()?;
        Some(InCall { channel, muted: on("muted"), deafened: on("deafened"), camera: on("camera"), screen: on("screen") })
    }

    fn event(&self, user: i64) -> Json {
        let state = json!({ "muted": self.muted, "deafened": self.deafened, "camera": self.camera, "screen": self.screen });
        json!({ "type": "voice", "userId": user, "channelId": self.channel, "state": state })
    }
}

/// Aviso de que a pessoa saiu da chamada.
pub fn left(user: i64, channel: i64) -> Json {
    json!({ "type": "voice", "userId": user, "channelId": channel, "state": null })
}

struct Client {
    user: i64,
    session: String,
    events: Sender<Utf8Bytes>,
    call: Option<InCall>,
    sounded: Option<Instant>,
}

#[derive(Default)]
struct Board {
    count: u64,
    clients: HashMap<u64, Client>,
    passes: Passes,
}

/// Quem está conectado agora e em que chamada.
#[derive(Default)]
pub struct Hub(Mutex<Board>);

impl Hub {
    fn board(&self) -> MutexGuard<'_, Board> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn online(&self) -> HashSet<i64> {
        self.board().clients.values().map(|client| client.user).collect()
    }

    /// Anota quem recebeu passe para a chamada do canal.
    pub fn allow(&self, channel: i64, user: i64, speak: bool) {
        self.board().passes.entry(channel).or_default().insert(user, speak);
    }

    /// Se a pessoa tem passe e, tendo, se pode falar.
    pub fn allowed(&self, channel: i64, user: i64) -> Option<bool> {
        self.board().passes.get(&channel)?.get(&user).copied()
    }

    pub fn passes(&self) -> Passes {
        self.board().passes.clone()
    }

    /// Tira o passe e avisa a própria pessoa, se ela estava nesta chamada.
    pub fn expel(&self, channel: i64, user: i64) {
        let mut board = self.board();
        if let Some(people) = board.passes.get_mut(&channel) {
            people.remove(&user);
        }
        board.passes.retain(|_, people| !people.is_empty());
        let there = board.clients.values_mut().filter(|client| client.user == user);
        for client in there.filter(|client| client.call.as_ref().is_some_and(|call| call.channel == channel)) {
            client.call = None;
            // Com a fila cheia, a conexão já vai cair.
            let _ = client.events.try_send(json!({ "type": "call.lost" }).to_string().into());
        }
    }

    /// Quem está em chamada em cada canal.
    pub fn calls(&self) -> HashMap<i64, Vec<Json>> {
        let mut calls: HashMap<i64, Vec<Json>> = HashMap::new();
        for client in self.board().clients.values() {
            if let Some(call) = &client.call {
                calls.entry(call.channel).or_default().push(call.event(client.user));
            }
        }
        calls
    }

    /// Muda a chamada da conexão. Devolve os canais de onde a pessoa saiu e se algo mudou.
    fn set_call(&self, id: u64, user: i64, next: Option<InCall>) -> (Vec<i64>, bool) {
        let mut board = self.board();
        let mut left = Vec::new();
        // A pessoa fica em uma chamada só, mesmo com o app aberto em dois lugares.
        for (other, client) in board.clients.iter_mut().filter(|(_, client)| client.user == user) {
            if (*other == id || next.is_some())
                && let Some(old) = client.call.take_if(|call| *other != id || next.as_ref() != Some(&*call))
                && next.as_ref().is_none_or(|next| next.channel != old.channel)
            {
                left.push(old.channel);
            }
        }
        let Some(client) = board.clients.get_mut(&id) else { return (left, false) };
        let changed = client.call != next;
        client.call = next;
        (left, changed)
    }

    fn call_of(&self, id: u64) -> Option<InCall> {
        self.board().clients.get(&id)?.call.clone()
    }

    /// Toca para quem está na mesma chamada.
    fn sound(&self, id: u64, sound: &str) {
        let mut board = self.board();
        let Some(client) = board.clients.get_mut(&id) else { return };
        let Some(call) = &client.call else { return };
        if !SOUNDS.contains(&sound) || client.sounded.is_some_and(|at| at.elapsed() < BETWEEN_SOUNDS) {
            return;
        }
        let (user, channel) = (client.user, call.channel);
        if board.passes.get(&channel).and_then(|people| people.get(&user)) != Some(&true) {
            return;
        }
        if let Some(client) = board.clients.get_mut(&id) {
            client.sounded = Some(Instant::now());
        }
        let text = Utf8Bytes::from(json!({ "type": "sound", "userId": user, "sound": sound }).to_string());
        for client in board.clients.values().filter(|client| client.call.as_ref().is_some_and(|call| call.channel == channel)) {
            let _ = client.events.try_send(text.clone());
        }
    }

    /// Quem chama já decidiu, com as permissões de agora, quem recebe.
    pub fn publish(&self, to: &[i64], event: Json) {
        let text = Utf8Bytes::from(event.to_string());
        self.board().clients.retain(|_, client| !to.contains(&client.user) || client.events.try_send(text.clone()).is_ok());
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
        let mut board = self.board();
        let first = !board.clients.values().any(|client| client.user == user);
        board.count += 1;
        let id = board.count;
        board.clients.insert(id, Client { user, session, events, call: None, sounded: None });
        (id, first, receiver)
    }

    /// Devolve se era a última conexão da pessoa.
    fn leave(&self, id: u64, user: i64) -> bool {
        let mut board = self.board();
        board.clients.remove(&id);
        !board.clients.values().any(|client| client.user == user)
    }
}

fn presence(user: i64, online: bool) -> Json {
    json!({ "type": "presence", "userId": user, "online": online })
}

/// Fecha as conexões cuja sessão deixou de valer.
pub async fn drop_ended(app: &App) -> Result<()> {
    let sessions = all(&*app.db.lease().await?, "SELECT token_hash FROM sessions WHERE expires_at > ?", args![now()]).await?;
    let valid: HashSet<&str> = sessions.iter().map(|row| string(row, "token_hash")).collect();
    app.hub.board().clients.retain(|_, client| valid.contains(client.session.as_str()));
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

/// Avisa quem vê o canal.
async fn tell(app: &App, channel: i64, event: Json) {
    let viewers = {
        let Ok(connection) = app.db.lease().await else { return };
        let Ok(Some(access)) = Access::around(&connection, channel).await else { return };
        access.viewers(channel)
    };
    app.hub.publish(&viewers, event);
}

async fn set_call(app: &App, id: u64, user: i64, next: Option<InCall>) {
    let event = next.as_ref().map(|next| (next.channel, next.event(user)));
    let (from, changed) = app.hub.set_call(id, user, next);
    for channel in from {
        tell(app, channel, left(user, channel)).await;
    }
    if let (Some((channel, event)), true) = (event, changed) {
        tell(app, channel, event).await;
    }
}

/// O que o app conta pela conexão: em que chamada está, e os sons que toca nela.
async fn heard(app: &App, id: u64, user: i64, text: &str) {
    let Ok(message) = serde_json::from_str::<Json>(text) else { return };
    if message["type"] == "sound" {
        app.hub.sound(id, message["sound"].as_str().unwrap_or_default());
    }
    if message["type"] != "voice" {
        return;
    }
    let mut next = InCall::read(&message["state"]);
    if let Some(next) = &mut next {
        if !voice::still_allowed(app, user, next.channel).await {
            return;
        }
        next.muted |= app.hub.allowed(next.channel, user) != Some(true);
    }
    set_call(app, id, user, next).await;
}

/// Chamadas que a pessoa pode ver.
async fn calls_for(app: &App, user: i64) -> Vec<Json> {
    let mut seen = Vec::new();
    for (channel, people) in app.hub.calls() {
        let Ok(connection) = app.db.lease().await else { break };
        if matches!(Access::around(&connection, channel).await, Ok(Some(access)) if access.can(user, channel, VIEW)) {
            seen.extend(people);
        }
    }
    seen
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
    let mut open = send(&mut socket, Message::Text(json!({ "type": "ready", "online": near, "voice": calls_for(&app, user).await }).to_string().into())).await;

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
                Some(Ok(message)) => {
                    alive = true;
                    if let Message::Text(text) = message {
                        heard(&app, id, user, &text).await;
                    }
                }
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
    let call = app.hub.call_of(id);
    let over = ended(&app, &session).await;
    if open && over {
        let reason = CloseFrame { code: SESSION_ENDED, reason: "Sessão encerrada".into() };
        send(&mut socket, Message::Close(Some(reason))).await;
    }
    set_call(&app, id, user, None).await;
    if app.hub.leave(id, user) {
        announce(&app, user, false).await;
    }
    // Quem só perdeu a internet por um instante continua na chamada; quem saiu da conta, não.
    if let (true, Some(call)) = (over, call) {
        app.hub.expel(call.channel, user);
        voice::evict(&app, call.channel, user).await;
    }
}
