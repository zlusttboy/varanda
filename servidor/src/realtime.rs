use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket};
use serde_json::{Value as Json, json};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::time::{Instant, interval_at, timeout};

use crate::app::App;
use crate::auth::{self, now, session_user};
use crate::db::{all, args, int, one, string};
use crate::errors::Result;
use crate::permissions::{Access, VIEW};
use crate::voice::{self, Passes};

const HEARTBEAT: Duration = Duration::from_secs(30);
/// Batidas entre uma conferência da sessão no banco e outra: 1 hora. Quem sai ou é tirado cai na hora, por `drop_ended`; aqui só se pega o prazo que venceu.
const RECHECK: u32 = 120;
const SEND_LIMIT: Duration = Duration::from_secs(10);
/// Eventos que esperam uma conexão lenta. Passou disso, ela cai, e o app busca o que faltou ao voltar.
const WAITING: usize = 256;
/// O app volta para a tela de entrada ao receber este código.
const SESSION_ENDED: u16 = 4001;

/// Sons do painel da chamada. O app gera cada um na hora; aqui só se confere o nome.
pub const SOUNDS: [&str; 8] = ["sino", "tambor", "cuica", "palmas", "grilo", "corneta", "vitoria", "queda"];
const BETWEEN_SOUNDS: Duration = Duration::from_secs(1);
/// Quem cai e volta, ou fica entrando e saindo, não toca o som de entrada toda vez.
const BETWEEN_ENTRANCES: Duration = Duration::from_secs(20);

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
    sounded: Option<Instant>,
}

impl Client {
    /// Com a fila cheia, a conexão já vai cair.
    fn send(&self, event: &Json) {
        let _ = self.events.try_send(event.to_string().into());
    }
}

#[derive(Default)]
struct Board {
    count: u64,
    clients: HashMap<u64, Client>,
    /// Conectados que escolheram parecer fora.
    hidden: HashSet<i64>,
    /// Pessoa e chamada de cada conexão. Fica até a conexão terminar de fechar, mesmo que ela já não receba nada.
    calls: HashMap<u64, (i64, InCall)>,
    passes: Passes,
    /// Quando a pessoa entrou em chamada ou saiu dela pela última vez.
    entered: HashMap<i64, Instant>,
    /// Canais em que a ligação direta falhou e a chamada passa pelo LiveKit, até esvaziar.
    relayed: HashSet<i64>,
    /// Do que trata a chamada de cada canal, até ela esvaziar.
    // shortcut: some se o servidor reiniciar; guardar no banco se alguém sentir falta.
    statuses: HashMap<i64, String>,
}

impl Board {
    /// Manda para quem está na chamada do canal.
    fn tell_call(&self, channel: i64, event: &Json) {
        for (id, _) in self.calls.iter().filter(|(_, (_, call))| call.channel == channel) {
            if let Some(client) = self.clients.get(id) {
                client.send(event);
            }
        }
    }

    fn forget_empty(&mut self) {
        let Board { calls, relayed, statuses, .. } = self;
        let busy = |channel: &i64| calls.values().any(|(_, call)| call.channel == *channel);
        relayed.retain(busy);
        statuses.retain(|channel, _| busy(channel));
    }
}

/// Quem está conectado agora e em que chamada.
#[derive(Default)]
pub struct Hub(Mutex<Board>);

impl Hub {
    fn board(&self) -> MutexGuard<'_, Board> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Quem os outros veem como conectado.
    fn online(&self) -> HashSet<i64> {
        let board = self.board();
        board.clients.values().map(|client| client.user).filter(|user| !board.hidden.contains(user)).collect()
    }

    /// Devolve se a pessoa está conectada e se o que os outros veem mudou.
    pub fn hide(&self, user: i64, hidden: bool) -> (bool, bool) {
        let mut board = self.board();
        let changed = if hidden { board.hidden.insert(user) } else { board.hidden.remove(&user) };
        (board.clients.values().any(|client| client.user == user), changed)
    }

    /// Sessões da pessoa que estão em uso agora.
    pub fn sessions(&self, user: i64) -> Vec<String> {
        self.board().clients.values().filter(|client| client.user == user).map(|client| client.session.clone()).collect()
    }

    fn is_hidden(&self, user: i64) -> bool {
        self.board().hidden.contains(&user)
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
        let Board { clients, calls, passes, .. } = &mut *board;
        if let Some(people) = passes.get_mut(&channel) {
            people.remove(&user);
        }
        passes.retain(|_, people| !people.is_empty());
        for (id, _) in calls.extract_if(|_, (person, call)| *person == user && call.channel == channel) {
            if let Some(client) = clients.get(&id) {
                client.send(&json!({ "type": "call.lost" }));
            }
        }
        board.forget_empty();
    }

    /// Canal da chamada em que a pessoa está.
    pub fn call_channel(&self, user: i64) -> Option<i64> {
        self.board().calls.values().find(|(person, _)| *person == user).map(|(_, call)| call.channel)
    }

    /// Recado só para o computador com que a pessoa está na chamada.
    pub fn nudge(&self, user: i64, event: &Json) {
        let board = self.board();
        for (id, _) in board.calls.iter().filter(|(_, (person, _))| *person == user) {
            if let Some(client) = board.clients.get(id) {
                client.send(event);
            }
        }
    }

    /// Vazio tira o status.
    pub fn set_status(&self, channel: i64, status: &str) {
        let statuses = &mut self.board().statuses;
        if status.is_empty() { statuses.remove(&channel) } else { statuses.insert(channel, status.to_owned()) };
    }

    pub fn statuses(&self) -> HashMap<i64, String> {
        self.board().statuses.clone()
    }

    pub fn relayed(&self, channel: i64) -> bool {
        self.board().relayed.contains(&channel)
    }

    /// Muda a chamada em que a conexão está para o LiveKit.
    fn relay(&self, id: u64) {
        let mut board = self.board();
        let Some(channel) = board.calls.get(&id).map(|(_, call)| call.channel) else { return };
        if board.relayed.insert(channel) {
            board.tell_call(channel, &json!({ "type": "call.relay", "channelId": channel }));
        }
    }

    /// Leva um recado entre dois computadores da mesma chamada, para eles se ligarem direto.
    fn signal(&self, id: u64, to: i64, data: &Json) {
        let board = self.board();
        let Some((from, call)) = board.calls.get(&id) else { return };
        let there = board.calls.iter().find(|(_, (person, other))| *person == to && other.channel == call.channel);
        if let Some(client) = there.and_then(|(id, _)| board.clients.get(id)) {
            client.send(&json!({ "type": "signal", "userId": from, "data": data }));
        }
    }

    /// Quem está em chamada em cada canal.
    pub fn calls(&self) -> HashMap<i64, Vec<Json>> {
        let mut found: HashMap<i64, Vec<Json>> = HashMap::new();
        for (user, call) in self.board().calls.values() {
            found.entry(call.channel).or_default().push(call.event(*user));
        }
        found
    }

    /// Muda a chamada da conexão. Devolve os canais de onde a pessoa saiu, se há algo novo a contar e se ela acabou de entrar.
    fn set_call(&self, id: u64, user: i64, next: Option<InCall>) -> (Vec<i64>, bool, bool) {
        let mut board = self.board();
        if next.as_ref() == board.calls.get(&id).map(|(_, call)| call) {
            return (Vec::new(), false, false);
        }
        // A pessoa fica em uma chamada só, mesmo com o app aberto em dois lugares.
        let old = board.calls.extract_if(|other, (person, _)| *other == id || (*person == user && next.is_some()));
        let mut from: Vec<i64> = old.map(|(_, (_, call))| call.channel).collect();
        let Some(next) = next else {
            if !from.is_empty() {
                board.entered.insert(user, Instant::now());
            }
            board.forget_empty();
            return (from, false, false);
        };
        let came = !from.contains(&next.channel) && board.entered.insert(user, Instant::now()).is_none_or(|at| at.elapsed() >= BETWEEN_ENTRANCES);
        from.retain(|channel| *channel != next.channel);
        board.calls.insert(id, (user, next));
        board.forget_empty();
        (from, true, came)
    }

    /// Toca o som de entrada da pessoa para quem está na chamada, ela inclusive.
    fn announce_entrance(&self, channel: i64, user: i64, sound: &str) {
        let board = self.board();
        if board.passes.get(&channel).and_then(|people| people.get(&user)) == Some(&true) {
            board.tell_call(channel, &json!({ "type": "sound", "userId": user, "sound": sound, "entrance": true }));
        }
    }

    fn call_of(&self, id: u64) -> Option<InCall> {
        self.board().calls.get(&id).map(|(_, call)| call.clone())
    }

    /// Toca para quem está na mesma chamada.
    fn sound(&self, id: u64, sound: &str) {
        let mut board = self.board();
        let Board { clients, calls, passes, .. } = &mut *board;
        let Some((user, InCall { channel, .. })) = calls.get(&id) else { return };
        let may = passes.get(channel).and_then(|people| people.get(user)) == Some(&true);
        let Some(client) = clients.get_mut(&id) else { return };
        if !may || !SOUNDS.contains(&sound) || client.sounded.is_some_and(|at| at.elapsed() < BETWEEN_SOUNDS) {
            return;
        }
        client.sounded = Some(Instant::now());
        let event = json!({ "type": "sound", "userId": user, "sound": sound });
        let channel = *channel;
        board.tell_call(channel, &event);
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
        board.clients.insert(id, Client { user, session, events, sounded: None });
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
    let sql = "SELECT token_hash FROM sessions WHERE expires_at > ? UNION ALL SELECT token_hash FROM bots WHERE channel_id IS NULL";
    let sessions = all(&*app.db.lease().await?, sql, args![now()]).await?;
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

pub async fn announce(app: &App, user: i64, online: bool) {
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

/// O som que a pessoa escolheu tocar ao entrar, se escolheu.
async fn entrance(app: &App, user: i64) -> Option<String> {
    let connection = app.db.lease().await.ok()?;
    let row = one(&connection, "SELECT entrance FROM users WHERE id = ?", args![user]).await.ok()??;
    Some(string(&row, "entrance").to_owned()).filter(|sound| !sound.is_empty())
}

/// `dropped`: a conexão caiu, e a pessoa pode estar voltando.
async fn set_call(app: &App, id: u64, user: i64, next: Option<InCall>, dropped: bool) {
    let event = next.as_ref().map(|next| (next.channel, next.event(user)));
    let (from, changed, came) = app.hub.set_call(id, user, next);
    for channel in from {
        let mut event = left(user, channel);
        event["dropped"] = dropped.into();
        tell(app, channel, event).await;
    }
    if let (Some((channel, event)), true) = (event, changed) {
        tell(app, channel, event).await;
        if came && let Some(sound) = entrance(app, user).await {
            app.hub.announce_entrance(channel, user, &sound);
        }
    }
}

/// O que o app conta pela conexão: em que chamada está, e os sons que toca nela.
async fn heard(app: &App, id: u64, user: i64, text: &str) {
    let Ok(message) = serde_json::from_str::<Json>(text) else { return };
    if message["type"] == "sound" {
        app.hub.sound(id, message["sound"].as_str().unwrap_or_default());
    }
    match message["type"].as_str() {
        Some("signal") => return app.hub.signal(id, message["to"].as_i64().unwrap_or(0), &message["data"]),
        // Sem LiveKit não há para onde mudar, e quem não se achou fica sem se ouvir.
        Some("relay") if app.voice.is_some() => return app.hub.relay(id),
        Some("voice") => {}
        _ => return,
    }
    let mut next = InCall::read(&message["state"]);
    if let Some(next) = &mut next {
        if !voice::still_allowed(app, user, next.channel).await {
            return;
        }
        // Quem não pode falar também não mostra nada: os outros computadores seguem o que este servidor conta.
        if app.hub.allowed(next.channel, user) != Some(true) {
            (next.muted, next.camera, next.screen) = (true, false, false);
        }
    }
    set_call(app, id, user, next, false).await;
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

/// Anota quando a sessão foi usada, para a lista de aparelhos. Falhar não atrapalha ninguém.
async fn seen(app: &App, session: &str) {
    if let Ok(connection) = app.db.lease().await {
        let _ = auth::touch_session(&connection, session).await;
    }
}

/// Uma falha do banco não derruba quem está conectado.
async fn ended(app: &App, session: &str) -> bool {
    matches!(session_user(&app.db, session).await, Ok(None))
}

pub async fn serve(app: Arc<App>, mut socket: WebSocket, user: i64, session: String) {
    if let Ok(connection) = app.db.lease().await
        && let Ok(row) = one(&connection, "SELECT mode FROM users WHERE id = ?", args![user]).await
    {
        app.hub.hide(user, row.is_some_and(|row| string(&row, "mode") == "invisible"));
    }
    seen(&app, &session).await;
    let (id, first, mut events) = app.hub.join(user, session.clone());
    if first && !app.hub.is_hidden(user) {
        announce(&app, user, true).await;
    }
    // Pode haver um lembrete esperando por ela.
    app.due.store(0, Ordering::SeqCst);
    let online = app.hub.online();
    let near: Vec<i64> = contacts(&app, user).await.unwrap_or_default().into_iter().filter(|id| *id == user || online.contains(id)).collect();
    let mut open = send(&mut socket, Message::Text(json!({ "type": "ready", "online": near, "voice": calls_for(&app, user).await }).to_string().into())).await;

    let mut beat = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    let (mut alive, mut beats) = (true, 0u32);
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
                beats = beats.wrapping_add(1);
                if !alive || beats % RECHECK == 0 && ended(&app, &session).await {
                    break;
                }
                alive = false;
                open = send(&mut socket, Message::Ping(Default::default())).await;
            }
        }
    }
    let call = app.hub.call_of(id);
    let over = ended(&app, &session).await;
    seen(&app, &session).await;
    if open && over {
        let reason = CloseFrame { code: SESSION_ENDED, reason: "Sessão encerrada".into() };
        send(&mut socket, Message::Close(Some(reason))).await;
    }
    set_call(&app, id, user, None, !over).await;
    if app.hub.leave(id, user) && !app.hub.is_hidden(user) {
        announce(&app, user, false).await;
    }
    // Quem só perdeu a internet por um instante continua na chamada; quem saiu da conta, não.
    if let (true, Some(call)) = (over, call) {
        app.hub.expel(call.channel, user);
        voice::evict(&app, call.channel, user).await;
    }
}
