//! O que acontece dentro do app: guarda o estado, faz os pedidos e atualiza a tela.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::Local;
use reqwest::Method;
use serde_json::{Value, json};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, VecModel, Weak};
use tokio::runtime::Handle;
use tokio::sync::mpsc::unbounded_channel;
use tokio::task::JoinHandle;

use crate::api::{Api, Signal};
use crate::view::{self, ADMIN, INVITE, MANAGE_CHANNELS, MANAGE_MESSAGES, MANAGE_ROLES, SEND, find, id, int, list, text};
use crate::{AppWindow, ChannelItem, CheckItem, Home, MemberItem, MessageItem, Panel, RuleItem, SpaceItem};

const TYPING: Duration = Duration::from_secs(6);
const MAX_MESSAGE: usize = 4000;

#[derive(Default)]
struct State {
    me: i64,
    spaces: Vec<Value>,
    spaces_loaded: bool,
    space: i64,
    /// Servidor aberto, como o servidor mandou; nulo enquanto não chega.
    detail: Value,
    /// Só a resposta do último pedido vale.
    detail_asked: u64,
    channel: i64,
    /// Canal que estava aberto em cada servidor.
    visited: HashMap<i64, i64>,
    messages: Vec<Value>,
    messages_loaded: bool,
    more: bool,
    /// Apagadas enquanto o histórico ainda vinha a caminho.
    gone: HashSet<i64>,
    /// Escritas aqui que o servidor ainda não confirmou.
    pending: Vec<Value>,
    read: i64,
    online: HashSet<i64>,
    typing: HashMap<i64, (String, Instant)>,
    typed: Option<Instant>,
    drafts: HashMap<i64, String>,
    editing: i64,
    /// Canal ou categoria do painel aberto.
    target: i64,
    role: i64,
    /// Permissões e cor ainda não salvas do cargo escolhido.
    role_draft: Option<(i64, i64, Option<String>)>,
    overrides: Vec<Value>,
    rule_target: usize,
    ask: (String, i64),
}

impl State {
    fn space_perm(&self, perm: i64) -> bool {
        int(&self.detail, "perms") & perm != 0
    }

    fn channel_row(&self, wanted: i64) -> Option<&Value> {
        find(list(&self.detail, "channels"), wanted)
    }

    fn channel_perms(&self) -> i64 {
        self.channel_row(self.channel).map_or(0, |channel| int(channel, "perms"))
    }

    fn may_send(&self) -> bool {
        let Some(channel) = self.channel_row(self.channel) else { return false };
        let perm = if text(channel, "kind") == "news" { MANAGE_MESSAGES } else { SEND };
        text(channel, "kind") != "voice" && int(channel, "perms") & perm != 0
    }

    fn silence(&self) -> String {
        let until = find(list(&self.detail, "members"), self.me).map_or(0, |member| int(member, "muted_until"));
        if until <= Local::now().timestamp_millis() || self.owner() {
            return String::new();
        }
        format!("Você está em silêncio neste servidor até {}.", view::when(until).format("%d/%m às %H:%M"))
    }

    fn owner(&self) -> bool {
        int(&self.detail["space"], "owner_id") == self.me
    }

    /// Canais com que o painel aberto divide a lista: os da mesma categoria.
    fn siblings(&self, channel: &Value) -> Vec<i64> {
        let rows = list(&self.detail, "channels").iter().filter(|row| row["category_id"] == channel["category_id"]);
        rows.map(id).collect()
    }

    /// Ordem do que o painel aberto pode subir e descer, e o que está escolhido nela.
    fn order(&self, panel: Panel) -> (Vec<i64>, i64) {
        match panel {
            Panel::Channel => (self.channel_row(self.target).map(|row| self.siblings(row)).unwrap_or_default(), self.target),
            Panel::Category => (list(&self.detail, "categories").iter().map(id).collect(), self.target),
            // "Todos" fica sempre por último.
            Panel::Roles => (list(&self.detail, "roles").iter().filter(|role| int(role, "everyone") == 0).map(id).collect(), self.role),
            _ => (Vec::new(), 0),
        }
    }

    /// Marca ou desmarca a novidade no canal. Devolve se ele é deste servidor.
    fn set_unread(&mut self, channel: i64, unread: bool) -> bool {
        let rows = self.detail.get_mut("channels").and_then(Value::as_array_mut);
        let row = rows.and_then(|rows| rows.iter_mut().find(|row| id(row) == channel));
        row.map(|row| row["unread"] = unread.into()).is_some()
    }

    fn upsert(&mut self, message: Value) {
        let nonce = text(&message, "nonce");
        if !nonce.is_empty() && int(&message, "author_id") == self.me {
            self.pending.retain(|waiting| text(waiting, "nonce") != nonce);
        }
        if int(&message, "channel_id") != self.channel {
            return;
        }
        match self.messages.binary_search_by_key(&id(&message), id) {
            Ok(at) => self.messages[at] = message,
            Err(at) => self.messages.insert(at, message),
        }
    }

    /// Junta uma página do histórico sem desfazer o que já chegou ao vivo.
    fn merge(&mut self, page: &Value) {
        for message in list(page, "messages") {
            let known = self.messages.binary_search_by_key(&id(message), id).is_ok();
            if !known && !self.gone.contains(&id(message)) {
                self.upsert(message.clone());
            }
        }
        self.more = page["more"] == true;
        self.messages_loaded = true;
    }

    /// Cargo ou pessoa escolhida em "Quem pode o quê neste canal".
    fn rule_target(&self) -> (&'static str, i64) {
        let roles = list(&self.detail, "roles");
        match roles.get(self.rule_target) {
            Some(role) => ("role", id(role)),
            None => ("user", list(&self.detail, "members").get(self.rule_target - roles.len()).map_or(0, id)),
        }
    }

    /// Permitido e negado na exceção escolhida.
    fn rule(&self) -> (i64, i64) {
        let (kind, target) = self.rule_target();
        let saved = self.overrides.iter().find(|row| text(row, "target") == kind && int(row, "target_id") == target);
        saved.map_or((0, 0), |row| (int(row, "allow"), int(row, "deny")))
    }
}

/// Listas da tela que mudam linha a linha.
#[derive(Default)]
struct Lists {
    spaces: Rc<VecModel<SpaceItem>>,
    channels: Rc<VecModel<ChannelItem>>,
    members: Rc<VecModel<MemberItem>>,
    messages: Rc<VecModel<MessageItem>>,
    perms: Rc<VecModel<CheckItem>>,
    holders: Rc<VecModel<CheckItem>>,
    rules: Rc<VecModel<RuleItem>>,
}

#[derive(Clone)]
pub struct Varanda {
    window: Weak<AppWindow>,
    api: Api,
    tasks: Handle,
    state: Rc<RefCell<State>>,
    lists: Rc<Lists>,
    live: Rc<RefCell<Option<JoinHandle<()>>>>,
}

fn names(rows: &[Value], field: &str) -> ModelRc<SharedString> {
    ModelRc::new(rows.iter().map(|row| text(row, field).into()).collect::<VecModel<SharedString>>())
}

impl Varanda {
    pub fn connect(app: &AppWindow, api: Api, tasks: Handle) -> Self {
        let this = Self { window: app.as_weak(), api, tasks, state: Rc::default(), lists: Rc::default(), live: Rc::default() };
        this.bind(app);
        this
    }

    fn bind(&self, app: &AppWindow) {
        let home = app.global::<Home>();
        home.set_spaces(self.lists.spaces.clone().into());
        home.set_channels(self.lists.channels.clone().into());
        home.set_members(self.lists.members.clone().into());
        home.set_messages(self.lists.messages.clone().into());
        home.set_role_perms(self.lists.perms.clone().into());
        home.set_role_members(self.lists.holders.clone().into());
        home.set_rules(self.lists.rules.clone().into());
        home.set_role_colors(ModelRc::new(view::ROLE_COLORS.iter().map(|hex| view::color(hex)).collect::<VecModel<_>>()));
        home.on_tile(view::tile);
        home.on_glaze(view::glaze);
        home.on_initial(|name| view::initial(&name).into());

        /// Liga um pedido da tela a um método daqui.
        macro_rules! on {
            ($target:ident.$event:ident, |$this:ident $(, $arg:ident)*| $body:expr) => {
                let $this = self.clone();
                $target.$event(move |$($arg),*| $body);
            };
        }
        on!(app.on_enter, |this, username, password| {
            this.enter("/api/login", json!({ "username": username.as_str(), "password": password.as_str() }))
        });
        on!(app.on_create, |this, username, name, password, invite| {
            let body = json!({
                "username": username.as_str(), "displayName": name.as_str(),
                "password": password.as_str(), "invite": invite.as_str(),
            });
            this.enter("/api/register", body)
        });
        on!(app.on_leave, |this| this.leave());
        on!(home.on_open_space, |this, space| this.open_space(space.into()));
        on!(home.on_open_channel, |this, channel| this.open_channel(channel.into()));
        on!(home.on_open_panel, |this, panel, target| this.open_panel(panel, target.into()));
        on!(home.on_close_panel, |this| this.close_panel());
        on!(home.on_older, |this| this.older());
        on!(home.on_read, |this| this.read());
        on!(home.on_write, |this| this.write());
        on!(home.on_send, |this, body| this.send(&body));
        on!(home.on_retry, |this, nonce| this.retry(&nonce));
        on!(home.on_discard, |this, nonce| {
            this.state.borrow_mut().pending.retain(|message| text(message, "nonce") != nonce.as_str());
            this.paint();
        });
        on!(home.on_edit, |this, message| this.edit(message.into()));
        on!(home.on_edit_last, |this| this.edit_last());
        on!(home.on_stop_editing, |this| this.stop_editing());
        on!(home.on_create_space, |this, name| {
            this.act(Method::POST, "/api/spaces".into(), json!({ "name": name.as_str() }), |this, reply| {
                this.close_panel();
                this.open_space(id(&reply["space"]));
            })
        });
        on!(home.on_join, |this, code| {
            this.act(Method::POST, "/api/invites/accept".into(), json!({ "code": code.as_str() }), |this, reply| {
                this.close_panel();
                this.open_space(int(&reply, "spaceId"));
            })
        });
        on!(home.on_create_invite, |this, lasts, uses| {
            let pick = |options: [i64; 4], index: i32| options.get(index as usize).copied().filter(|value| *value > 0);
            let body = json!({ "expiresIn": pick([3600, 86_400, 604_800, 0], lasts), "maxUses": pick([1, 5, 25, 0], uses) });
            this.act(Method::POST, this.space_path("/invites"), body, |this, reply| {
                this.home(|home| home.set_invite_code(text(&reply, "code").into()));
            })
        });
        on!(home.on_create_channel, |this, name, kind, category| {
            let kind = ["text", "news", "voice", "category"][kind.clamp(0, 3) as usize];
            let path = this.space_path(if kind == "category" { "/categories" } else { "/channels" });
            let body = json!({ "name": name.as_str(), "kind": kind, "categoryId": this.category_at(category) });
            this.act(Method::POST, path, body, |this, _| this.close_panel())
        });
        on!(home.on_save, |this, name, category| this.save(&name, category));
        on!(home.on_move, |this, step| this.shift(step.into()));
        on!(home.on_pick_role, |this, index| {
            let mut state = this.state.borrow_mut();
            state.role = list(&state.detail, "roles").get(index as usize).map_or(0, id);
            drop(state);
            this.paint();
        });
        on!(home.on_create_role, |this| {
            this.act(Method::POST, this.space_path("/roles"), json!({ "name": "Novo cargo" }), |this, reply| {
                this.state.borrow_mut().role = id(&reply["role"]);
            })
        });
        on!(home.on_save_role, |this, name| {
            let Some((role, perms, color)) = this.state.borrow().role_draft.clone() else { return };
            this.act(Method::PATCH, format!("/api/roles/{role}"), json!({ "name": name.as_str(), "perms": perms, "color": color }), |_, _| {})
        });
        on!(home.on_pick_color, |this, index| {
            let color = (index as usize).checked_sub(1).and_then(|index| view::ROLE_COLORS.get(index));
            this.change_role(|_, saved| *saved = color.map(|hex| hex.to_string()));
        });
        on!(home.on_toggle_perm, |this, index| {
            this.change_role(|perms, _| *perms ^= view::PERMS.get(index as usize).map_or(0, |(perm, _)| *perm));
        });
        on!(home.on_toggle_member, |this, index| this.toggle_member(index as usize));
        on!(home.on_pick_rule_target, |this, index| {
            this.state.borrow_mut().rule_target = index as usize;
            this.paint();
        });
        on!(home.on_set_rule, |this, index, value| this.set_rule(index as usize, value));
        on!(home.on_ask, |this, what, target| this.ask(&what, target.into()));
        on!(home.on_confirm, |this| this.confirm());
        on!(home.on_copied, |this, text| {
            if let Some(app) = this.window.upgrade() {
                app.invoke_copy(text);
            }
        });
    }

    fn home(&self, change: impl FnOnce(&Home)) {
        if let Some(app) = self.window.upgrade() {
            change(&app.global::<Home>());
        }
    }

    fn spawn(&self, work: impl Future<Output = ()> + 'static) {
        // Falha só se a janela já fechou.
        let _ = slint::spawn_local(work);
    }

    /// O pedido corre fora da janela; a resposta volta para ela.
    async fn call(&self, method: Method, path: String, body: Value) -> Result<Value, String> {
        let api = self.api.clone();
        let reply = self.tasks.spawn(async move { api.call(method, &path, body).await }).await;
        reply.unwrap_or_else(|_| Err("O pedido foi interrompido. Tente de novo.".into()))
    }

    // Entrada e saída

    fn enter(&self, path: &'static str, body: Value) {
        let this = self.clone();
        let Some(app) = self.window.upgrade() else { return };
        app.set_busy(true);
        app.set_error(Default::default());
        self.spawn(async move {
            let reply = this.call(Method::POST, path.into(), body).await;
            let Some(app) = this.window.upgrade() else { return };
            app.set_busy(false);
            match reply {
                Ok(reply) => {
                    *this.state.borrow_mut() = State { me: id(&reply["user"]), ..State::default() };
                    this.paint();
                    app.global::<Home>().set_me(id(&reply["user"]) as i32);
                    app.global::<Home>().set_connected(true);
                    app.set_person(text(&reply["user"], "display_name").into());
                    this.start_live();
                }
                Err(message) => app.set_error(message.into()),
            }
        });
    }

    fn leave(&self) {
        self.signed_out("");
        let this = self.clone();
        self.spawn(async move {
            // Sem internet, a sessão deste app já foi esquecida ao limpar a tela; a do servidor vence sozinha.
            let _ = this.call(Method::POST, "/api/logout".into(), json!({})).await;
        });
    }

    fn signed_out(&self, message: &str) {
        if let Some(live) = self.live.borrow_mut().take() {
            live.abort();
        }
        *self.state.borrow_mut() = State::default();
        self.close_panel();
        self.home(|home| home.set_draft(Default::default()));
        if let Some(app) = self.window.upgrade() {
            app.set_person(Default::default());
            app.set_error(message.into());
        }
    }

    fn start_live(&self) {
        let (sender, mut signals) = unbounded_channel();
        let task = self.tasks.spawn(self.api.clone().listen(sender));
        if let Some(old) = self.live.borrow_mut().replace(task) {
            old.abort();
        }
        let this = self.clone();
        self.spawn(async move {
            while let Some(signal) = signals.recv().await {
                match signal {
                    Signal::Event(event) => this.happened(event),
                    Signal::Down => this.home(|home| home.set_connected(false)),
                    Signal::Ended => this.signed_out("Sua sessão terminou. Entre de novo."),
                }
            }
        });
    }

    fn happened(&self, event: Value) {
        let mut state = self.state.borrow_mut();
        let here = |state: &State, channel: i64| channel == state.channel;
        match text(&event, "type") {
            "ready" => {
                state.online = list(&event, "online").iter().filter_map(Value::as_i64).collect();
                drop(state);
                self.home(|home| home.set_connected(true));
                self.reload();
                return;
            }
            "presence" => {
                let person = int(&event, "userId");
                if event["online"] == true { state.online.insert(person) } else { state.online.remove(&person) };
            }
            "space.changed" => {
                let current = int(&event, "spaceId") == state.space;
                drop(state);
                self.refresh_spaces();
                if current {
                    self.refresh_space();
                }
                return;
            }
            "message.created" => {
                let message = event["message"].clone();
                let (channel, author) = (int(&message, "channel_id"), int(&message, "author_id"));
                if here(&state, channel) {
                    state.typing.remove(&author);
                    state.upsert(message);
                } else if author != state.me && !state.set_unread(channel, true) {
                    drop(state);
                    self.refresh_spaces();
                    return;
                }
            }
            "message.updated" => {
                if here(&state, int(&event["message"], "channel_id")) && find(&state.messages, id(&event["message"])).is_some() {
                    state.upsert(event["message"].clone());
                }
            }
            "message.deleted" => {
                let gone = id(&event);
                state.gone.insert(gone);
                state.messages.retain(|message| id(message) != gone);
                if state.editing == gone {
                    drop(state);
                    self.stop_editing();
                    return;
                }
            }
            "typing" => {
                let person = int(&event, "userId");
                if !here(&state, int(&event, "channelId")) || person == state.me {
                    return;
                }
                state.typing.insert(person, (text(&event, "name").to_owned(), Instant::now()));
                let this = self.clone();
                Timer::single_shot(TYPING + Duration::from_millis(50), move || this.paint());
            }
            _ => return,
        }
        drop(state);
        self.paint();
        self.read_if_at_end();
    }

    // Servidores

    fn reload(&self) {
        self.refresh_spaces();
        self.refresh_space();
        let channel = self.state.borrow().channel;
        if channel != 0 {
            self.load_messages(channel);
        }
    }

    fn refresh_spaces(&self) {
        let this = self.clone();
        self.spawn(async move {
            let Ok(reply) = this.call(Method::GET, "/api/spaces".into(), Value::Null).await else { return };
            let mut state = this.state.borrow_mut();
            if state.me == 0 {
                return;
            }
            state.spaces = list(&reply, "spaces").to_vec();
            state.spaces_loaded = true;
            let lost = find(&state.spaces, state.space).is_none();
            let next = state.spaces.first().map_or(0, id);
            drop(state);
            if lost {
                this.open_space(next);
            }
            this.paint();
        });
    }

    /// 0 quando não sobrou nenhum servidor.
    fn open_space(&self, space: i64) {
        self.keep_draft();
        {
            let mut state = self.state.borrow_mut();
            if state.space == space && !state.detail.is_null() {
                return;
            }
            state.space = space;
            state.detail = Value::Null;
            state.channel = 0;
            state.messages.clear();
            state.typing.clear();
        }
        self.home(|home| home.set_draft(Default::default()));
        self.paint();
        self.refresh_space();
        self.refresh_spaces_once(space);
    }

    /// Um servidor recém-criado ainda não está na lista.
    fn refresh_spaces_once(&self, space: i64) {
        if space != 0 && find(&self.state.borrow().spaces, space).is_none() {
            self.refresh_spaces();
        }
    }

    fn refresh_space(&self) {
        let (space, asked) = {
            let mut state = self.state.borrow_mut();
            state.detail_asked += 1;
            (state.space, state.detail_asked)
        };
        if space == 0 {
            return;
        }
        let this = self.clone();
        self.spawn(async move {
            let reply = this.call(Method::GET, format!("/api/spaces/{space}"), Value::Null).await;
            let mut state = this.state.borrow_mut();
            // Sem acesso, a lista de servidores decide para onde ir.
            let Ok(detail) = reply else { return };
            if state.detail_asked != asked {
                return;
            }
            state.detail = detail;
            let current = state.channel;
            let next = if state.channel_row(current).is_some() {
                current
            } else {
                let visited = state.visited.get(&space).copied().unwrap_or(0);
                let rows = list(&state.detail, "channels");
                let first = rows.iter().find(|row| text(row, "kind") != "voice").or(rows.first());
                state.channel_row(visited).or(first).map_or(0, id)
            };
            drop(state);
            if next != current {
                this.open_channel(next);
            }
            this.close_orphan_panel();
            this.paint();
            this.read_if_at_end();
        });
    }

    // Conversa

    fn open_channel(&self, channel: i64) {
        self.keep_draft();
        let draft = {
            let mut state = self.state.borrow_mut();
            if state.channel == channel {
                return;
            }
            let space = state.space;
            state.visited.insert(space, channel);
            state.channel = channel;
            state.messages.clear();
            state.gone.clear();
            state.typing.clear();
            state.messages_loaded = false;
            state.more = false;
            state.read = 0;
            state.typed = None;
            state.drafts.get(&channel).cloned().unwrap_or_default()
        };
        self.home(|home| {
            home.set_draft(draft.into());
            home.set_notice(Default::default());
        });
        self.paint();
        let voice = self.state.borrow().channel_row(channel).is_none_or(|row| text(row, "kind") == "voice");
        if !voice {
            self.load_messages(channel);
        }
    }

    /// Guarda o que estava escrito no canal que vai fechar.
    fn keep_draft(&self) {
        self.stop_editing();
        self.home(|home| {
            let mut state = self.state.borrow_mut();
            let channel = state.channel;
            state.drafts.insert(channel, home.get_draft().into());
        });
    }

    fn load_messages(&self, channel: i64) {
        let this = self.clone();
        self.spawn(async move {
            let reply = this.call(Method::GET, format!("/api/channels/{channel}/messages"), Value::Null).await;
            if this.state.borrow().channel != channel {
                return;
            }
            match reply {
                Ok(page) => {
                    let mut state = this.state.borrow_mut();
                    // shortcut: ao reconectar, o histórico recomeça da última página; rever se incomodar quem lê mensagens antigas.
                    let newest = list(&page, "messages").last().map_or(0, id);
                    state.messages.retain(|message| id(message) > newest);
                    state.merge(&page);
                }
                Err(message) => this.home(|home| home.set_notice(message.into())),
            }
            this.paint();
            this.read_if_at_end();
        });
    }

    fn older(&self) {
        let (channel, first) = {
            let state = self.state.borrow();
            (state.channel, state.messages.first().map_or(0, id))
        };
        let this = self.clone();
        self.spawn(async move {
            let reply = this.call(Method::GET, format!("/api/channels/{channel}/messages?before={first}"), Value::Null).await;
            if this.state.borrow().channel != channel {
                return;
            }
            match reply {
                Ok(page) => this.state.borrow_mut().merge(&page),
                Err(message) => this.home(|home| home.set_notice(message.into())),
            }
            this.paint();
        });
    }

    fn read_if_at_end(&self) {
        self.home(|home| {
            if home.get_at_end() {
                self.read();
            }
        });
    }

    fn read(&self) {
        // shortcut: conta como lida com a janela aberta, mesmo atrás de outra; rever com os avisos do Windows (etapa 6).
        if self.window.upgrade().is_none_or(|app| app.window().is_minimized()) {
            return;
        }
        let (channel, last) = {
            let mut state = self.state.borrow_mut();
            let last = state.messages.last().map_or(0, id);
            if !state.messages_loaded || last <= state.read {
                return;
            }
            state.read = last;
            let channel = state.channel;
            state.set_unread(channel, false);
            (channel, last)
        };
        self.paint();
        let this = self.clone();
        self.spawn(async move {
            // Se falhar, a próxima leitura marca de novo.
            let _ = this.call(Method::POST, format!("/api/channels/{channel}/read"), json!({ "messageId": last })).await;
        });
    }

    fn write(&self) {
        let mut empty = true;
        self.home(|home| {
            home.set_notice(Default::default());
            empty = home.get_draft().trim().is_empty();
        });
        let channel = {
            let mut state = self.state.borrow_mut();
            let recent = state.typed.is_some_and(|at| at.elapsed() < TYPING - Duration::from_secs(2));
            if empty || recent || state.editing != 0 {
                return;
            }
            state.typed = Some(Instant::now());
            state.channel
        };
        let this = self.clone();
        self.spawn(async move {
            let _ = this.call(Method::POST, format!("/api/channels/{channel}/typing"), json!({})).await;
        });
    }

    fn send(&self, body: &str) -> bool {
        let body = body.trim();
        if body.is_empty() {
            return false;
        }
        let length = body.chars().count();
        if length > MAX_MESSAGE {
            self.home(|home| home.set_notice(format!("A mensagem tem {length} caracteres e o limite é {MAX_MESSAGE}. Divida em duas.").into()));
            return false;
        }
        let editing = self.state.borrow().editing;
        if editing != 0 {
            let (this, body) = (self.clone(), json!({ "body": body }));
            self.spawn(async move {
                match this.call(Method::PATCH, format!("/api/messages/{editing}"), body).await {
                    Ok(reply) => {
                        this.state.borrow_mut().upsert(reply["message"].clone());
                        this.stop_editing();
                    }
                    Err(message) => this.home(|home| home.set_notice(message.into())),
                }
            });
            return false;
        }
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos().to_string();
        let mut state = self.state.borrow_mut();
        let author = find(list(&state.detail, "members"), state.me).map(|me| text(me, "display_name").to_owned()).unwrap_or_default();
        let message = json!({
            "id": 0, "nonce": nonce, "channel_id": state.channel, "author_id": state.me, "author_name": author,
            "body": body, "created_at": Local::now().timestamp_millis(), "state": 1,
        });
        state.pending.push(message);
        state.typed = None;
        drop(state);
        self.paint();
        self.deliver(nonce);
        true
    }

    fn deliver(&self, nonce: String) {
        let waiting = self.state.borrow().pending.iter().find(|message| text(message, "nonce") == nonce).cloned();
        let Some(message) = waiting else { return };
        let this = self.clone();
        self.spawn(async move {
            let channel = int(&message, "channel_id");
            let body = json!({ "body": message["body"], "nonce": nonce });
            let reply = this.call(Method::POST, format!("/api/channels/{channel}/messages"), body).await;
            match reply {
                Ok(reply) => this.state.borrow_mut().upsert(reply["message"].clone()),
                Err(message) => {
                    if let Some(waiting) = this.state.borrow_mut().pending.iter_mut().find(|waiting| text(waiting, "nonce") == nonce) {
                        waiting["state"] = 2.into();
                    }
                    this.home(|home| home.set_notice(message.into()));
                }
            }
            this.paint();
        });
    }

    fn retry(&self, nonce: &str) {
        if let Some(message) = self.state.borrow_mut().pending.iter_mut().find(|message| text(message, "nonce") == nonce) {
            message["state"] = 1.into();
        }
        self.home(|home| home.set_notice(Default::default()));
        self.paint();
        self.deliver(nonce.to_owned());
    }

    fn edit(&self, message: i64) {
        self.keep_draft();
        let body = {
            let mut state = self.state.borrow_mut();
            let Some(body) = find(&state.messages, message).map(|message| text(message, "body").to_owned()) else { return };
            state.editing = message;
            body
        };
        self.home(|home| home.set_draft(body.into()));
        self.paint();
    }

    fn edit_last(&self) {
        let last = {
            let state = self.state.borrow();
            state.messages.iter().rev().find(|message| int(message, "author_id") == state.me).map_or(0, id)
        };
        if last != 0 {
            self.edit(last);
        }
    }

    fn stop_editing(&self) {
        let draft = {
            let mut state = self.state.borrow_mut();
            if state.editing == 0 {
                return;
            }
            state.editing = 0;
            state.drafts.get(&state.channel).cloned().unwrap_or_default()
        };
        self.home(|home| {
            home.set_draft(draft.into());
            home.set_notice(Default::default());
        });
        self.paint();
    }

    // Painéis

    fn space_path(&self, rest: &str) -> String {
        format!("/api/spaces/{}{rest}", self.state.borrow().space)
    }

    /// Categoria na posição da lista, onde 0 é "Nenhuma".
    fn category_at(&self, index: i32) -> Option<i64> {
        let state = self.state.borrow();
        list(&state.detail, "categories").get((index as usize).checked_sub(1)?).map(id)
    }

    /// Pedido de um painel: trava os botões e mostra o erro nele.
    fn act(&self, method: Method, path: String, body: Value, done: impl FnOnce(&Self, Value) + 'static) {
        self.home(|home| {
            home.set_busy(true);
            home.set_error(Default::default());
        });
        let this = self.clone();
        self.spawn(async move {
            let reply = this.call(method, path, body).await;
            this.home(|home| home.set_busy(false));
            match reply {
                Ok(reply) => done(&this, reply),
                Err(message) => this.home(|home| home.set_error(message.into())),
            }
            this.paint();
        });
    }

    fn open_panel(&self, panel: Panel, target: i64) {
        {
            let mut state = self.state.borrow_mut();
            state.target = target;
            state.overrides.clear();
            state.rule_target = list(&state.detail, "roles").len().saturating_sub(1);
            state.role = list(&state.detail, "roles").first().map_or(0, id);
            state.role_draft = None;
        }
        self.home(|home| {
            home.set_error(Default::default());
            home.set_invite_code(Default::default());
            // As listas do painel precisam estar prontas antes de ele aparecer.
            self.paint_panel(home, panel);
            home.set_panel(panel);
        });
        if panel == Panel::Channel && self.state.borrow().space_perm(MANAGE_ROLES) {
            self.load_rules();
        }
    }

    fn close_panel(&self) {
        self.home(|home| {
            home.set_panel(Panel::None);
            home.set_error(Default::default());
        });
    }

    /// Outra pessoa apagou o que o painel mostrava.
    fn close_orphan_panel(&self) {
        let mut open = Panel::None;
        self.home(|home| open = home.get_panel());
        let state = self.state.borrow();
        let orphan = match open {
            Panel::Channel => state.channel_row(state.target).is_none(),
            Panel::Category => find(list(&state.detail, "categories"), state.target).is_none(),
            _ => false,
        };
        drop(state);
        if orphan {
            self.close_panel();
        }
    }

    fn load_rules(&self) {
        let (this, channel) = (self.clone(), self.state.borrow().target);
        self.spawn(async move {
            match this.call(Method::GET, format!("/api/channels/{channel}/overrides"), Value::Null).await {
                Ok(reply) if this.state.borrow().target == channel => {
                    this.state.borrow_mut().overrides = list(&reply, "overrides").to_vec();
                }
                Ok(_) => return,
                Err(message) => this.home(|home| home.set_error(message.into())),
            }
            this.paint();
        });
    }

    fn save(&self, name: &str, category: i32) {
        let mut panel = Panel::None;
        self.home(|home| panel = home.get_panel());
        let target = self.state.borrow().target;
        let (path, body) = match panel {
            Panel::Channel => (format!("/api/channels/{target}"), json!({ "name": name, "categoryId": self.category_at(category) })),
            Panel::Category => (format!("/api/categories/{target}"), json!({ "name": name })),
            _ => (self.space_path(""), json!({ "name": name })),
        };
        self.act(Method::PATCH, path, body, |this, _| this.close_panel());
    }

    fn shift(&self, step: i64) {
        let mut panel = Panel::None;
        self.home(|home| panel = home.get_panel());
        let (path, position) = {
            let state = self.state.borrow();
            let (order, chosen) = state.order(panel);
            let Some(at) = order.iter().position(|item| *item == chosen) else { return };
            let to = at as i64 + step;
            let Some(neighbor) = usize::try_from(to).ok().and_then(|to| order.get(to)) else { return };
            match panel {
                // O servidor conta a posição entre todos os canais que a pessoa vê.
                Panel::Channel => {
                    let place = list(&state.detail, "channels").iter().position(|row| id(row) == *neighbor);
                    (format!("/api/channels/{chosen}"), place.unwrap_or(0) as i64)
                }
                Panel::Category => (format!("/api/categories/{chosen}"), to),
                _ => (format!("/api/roles/{chosen}"), order.len() as i64 - to),
            }
        };
        self.act(Method::PATCH, path, json!({ "position": position }), |_, _| {});
    }

    fn change_role(&self, change: impl FnOnce(&mut i64, &mut Option<String>)) {
        if let Some((_, perms, color)) = &mut self.state.borrow_mut().role_draft {
            change(perms, color);
        }
        self.paint();
    }

    fn toggle_member(&self, index: usize) {
        let (role, person, has) = {
            let state = self.state.borrow();
            let person = list(&state.detail, "members").get(index).map_or(0, id);
            let held = list(&state.detail, "memberRoles");
            (state.role, person, held.iter().any(|row| int(row, "role_id") == state.role && int(row, "user_id") == person))
        };
        let method = if has { Method::DELETE } else { Method::PUT };
        self.act(method, format!("/api/roles/{role}/members/{person}"), Value::Null, |_, _| {});
    }

    fn set_rule(&self, index: usize, value: i32) {
        let (path, body) = {
            let state = self.state.borrow();
            let Some(channel) = state.channel_row(state.target) else { return };
            let Some(perm) = view::channel_perms(text(channel, "kind")).get(index) else { return };
            let (target, target_id) = state.rule_target();
            let (allow, deny) = state.rule();
            let with = |bits: i64, on: bool| if on { bits | perm } else { bits & !perm };
            let body = json!({ "target": target, "targetId": target_id, "allow": with(allow, value == 1), "deny": with(deny, value == 2) });
            (format!("/api/channels/{}/overrides", state.target), body)
        };
        self.act(Method::PUT, path, body, |this, _| this.load_rules());
    }

    fn ask(&self, what: &str, target: i64) {
        let (title, body, action) = {
            let mut state = self.state.borrow_mut();
            let space = text(&state.detail["space"], "name").to_owned();
            let named = |rows: &str, wanted: i64| find(list(&state.detail, rows), wanted).map(|row| text(row, "name").to_owned()).unwrap_or_default();
            let (target, texts) = match what {
                "message" => (target, ("Apagar mensagem".into(), "Ela some para todo mundo. Não dá para recuperar.".into(), "Apagar mensagem")),
                "channel" => (state.target, (
                    format!("Apagar {}", named("channels", state.target)),
                    "O canal e todas as mensagens dele somem para todo mundo. Não dá para recuperar.".into(),
                    "Apagar canal",
                )),
                "category" => (state.target, (
                    format!("Apagar {}", named("categories", state.target)),
                    "Os canais dela continuam no servidor, sem categoria.".into(),
                    "Apagar categoria",
                )),
                "role" => (state.role, (
                    format!("Apagar {}", named("roles", state.role)),
                    "Quem tem este cargo perde as permissões que vinham dele.".into(),
                    "Apagar cargo",
                )),
                "space" => (0, (
                    format!("Apagar {space}"),
                    "Todos os canais e mensagens somem para todo mundo. Não dá para recuperar.".into(),
                    "Apagar servidor",
                )),
                "leave" => (0, (format!("Sair de {space}"), "Para voltar, você vai precisar de um novo convite.".into(), "Sair do servidor")),
                _ => {
                    let others: Vec<_> = list(&state.detail, "members").iter().filter(|member| id(member) != state.me).collect();
                    let Some(heir) = usize::try_from(target - 1).ok().and_then(|index| others.get(index)) else { return };
                    let line = format!("{} passa a ser dono do servidor, e só essa pessoa pode devolver.", text(heir, "display_name"));
                    (id(heir), ("Transferir servidor".to_owned(), line, "Transferir servidor"))
                }
            };
            state.ask = (what.to_owned(), target);
            texts
        };
        self.home(|home| {
            home.set_error(Default::default());
            home.set_confirm_title(title.into());
            home.set_confirm_text(body.into());
            home.set_confirm_action(action.into());
            home.set_panel(Panel::Confirm);
        });
    }

    fn confirm(&self) {
        let (what, target) = self.state.borrow().ask.clone();
        let (method, path, body) = match what.as_str() {
            "message" => (Method::DELETE, format!("/api/messages/{target}"), Value::Null),
            "channel" => (Method::DELETE, format!("/api/channels/{target}"), Value::Null),
            "category" => (Method::DELETE, format!("/api/categories/{target}"), Value::Null),
            "role" => (Method::DELETE, format!("/api/roles/{target}"), Value::Null),
            "space" => (Method::DELETE, self.space_path(""), Value::Null),
            "leave" => (Method::POST, self.space_path("/leave"), json!({})),
            _ => (Method::POST, self.space_path("/transfer"), json!({ "userId": target })),
        };
        self.act(method, path, body, |this, _| this.close_panel());
    }

    // Tela

    fn paint(&self) {
        self.home(|home| {
            let mut state = self.state.borrow_mut();
            state.typing.retain(|_, (_, since)| since.elapsed() < TYPING);
            let state = &*state;
            let spaces = state.spaces.iter().map(|space| SpaceItem {
                id: id(space) as i32,
                name: text(space, "name").into(),
                unread: space["unread"] == true && id(space) != state.space,
            });
            view::sync(&self.lists.spaces, spaces.collect());
            view::sync(&self.lists.channels, view::channels(&state.detail));
            view::sync(&self.lists.members, view::members(&state.detail, &state.online));
            let rights = (state.channel_perms(), state.may_send());
            let waiting = state.pending.iter().filter(|message| int(message, "channel_id") == state.channel);
            let rows = state.messages.iter().chain(waiting);
            view::sync(&self.lists.messages, view::messages(rows, &state.detail, state.me, rights, Local::now()));

            let channel = state.channel_row(state.channel).unwrap_or(&Value::Null);
            home.set_space(state.space as i32);
            home.set_space_name(text(&state.detail["space"], "name").into());
            home.set_space_ready(!state.detail.is_null());
            home.set_owner(state.owner());
            home.set_may_invite(state.space_perm(INVITE));
            home.set_may_channels(state.space_perm(MANAGE_CHANNELS));
            home.set_may_roles(state.space_perm(MANAGE_ROLES));
            home.set_may_admin(state.space_perm(ADMIN));
            home.set_channel(id(channel) as i32);
            home.set_channel_name(text(channel, "name").into());
            home.set_channel_kind(text(channel, "kind").into());
            home.set_may_send(state.may_send());
            home.set_silence(state.silence().into());
            home.set_loaded(if state.space == 0 { state.spaces_loaded } else { state.messages_loaded });
            home.set_more(state.more);
            home.set_editing(state.editing as i32);
            let mut typing: Vec<_> = state.typing.values().collect();
            typing.sort_by_key(|(_, since)| *since);
            home.set_typing(view::typing_line(&typing.into_iter().map(|(name, _)| name.clone()).collect::<Vec<_>>()).into());
        });
        self.home(|home| self.paint_panel(home, home.get_panel()));
    }

    fn paint_panel(&self, home: &Home, panel: Panel) {
        let mut state = self.state.borrow_mut();
        let detail = state.detail.clone();
        let (order, chosen) = state.order(panel);
        home.set_first(order.first() == Some(&chosen));
        home.set_last(order.last() == Some(&chosen));
        let categories = list(&detail, "categories");
        match panel {
            Panel::NewChannel | Panel::Channel => {
                let none = json!([{ "name": "Nenhuma" }]);
                let every: Vec<Value> = none.as_array().into_iter().flatten().chain(categories).cloned().collect();
                home.set_categories(names(&every, "name"));
            }
            Panel::Category => {
                home.set_target_name(find(categories, state.target).map_or("", |category| text(category, "name")).into());
            }
            Panel::Space => {
                let first = json!([{ "display_name": "Escolha uma pessoa" }]);
                let others = list(&detail, "members").iter().filter(|member| id(member) != state.me);
                let every: Vec<Value> = first.as_array().into_iter().flatten().chain(others).cloned().collect();
                home.set_people(names(&every, "display_name"));
            }
            _ => {}
        }
        if let (Panel::Channel, Some(channel)) = (panel, state.channel_row(state.target)) {
            let category = categories.iter().position(|category| channel["category_id"] == category["id"]).map_or(0, |index| index + 1);
            home.set_target_name(text(channel, "name").into());
            home.set_target_category(category as i32);
            let roles = list(&detail, "roles").iter().map(|role| text(role, "name"));
            let people = list(&detail, "members").iter().map(|member| text(member, "display_name"));
            home.set_rule_targets(ModelRc::new(roles.chain(people).map(SharedString::from).collect::<VecModel<_>>()));
            home.set_rule_target(state.rule_target as i32);
            let (allow, deny) = state.rule();
            let rules = view::channel_perms(text(channel, "kind")).iter().map(|perm| RuleItem {
                label: view::perm_label(*perm).into(),
                value: if allow & perm != 0 { 1 } else if deny & perm != 0 { 2 } else { 0 },
            });
            view::sync(&self.lists.rules, rules.collect());
        }
        if panel == Panel::Roles {
            let roles = list(&detail, "roles");
            let index = roles.iter().position(|role| id(role) == state.role).unwrap_or(0);
            let Some(role) = roles.get(index) else { return };
            // Um cargo recém-criado pode ainda não ter chegado; enquanto isso, mostra o primeiro sem trocar a escolha.
            if state.role_draft.as_ref().is_none_or(|(draft, ..)| *draft != id(role)) {
                state.role_draft = Some((id(role), int(role, "perms"), role["color"].as_str().map(str::to_owned)));
            }
            let Some((_, perms, color)) = &state.role_draft else { return };
            home.set_role_names(names(roles, "name"));
            home.set_role(index as i32);
            home.set_role_everyone(int(role, "everyone") == 1);
            home.set_role_color(match color {
                None => 0,
                Some(hex) => view::ROLE_COLORS.iter().position(|known| known == hex).map_or(-1, |index| index as i32 + 1),
            });
            let checks = view::PERMS.iter().map(|(perm, label)| CheckItem { id: *perm as i32, label: (*label).into(), on: perms & perm != 0 });
            view::sync(&self.lists.perms, checks.collect());
            let held = list(&detail, "memberRoles");
            let holders = list(&detail, "members").iter().map(|member| CheckItem {
                id: id(member) as i32,
                label: text(member, "display_name").into(),
                on: held.iter().any(|row| int(row, "role_id") == id(role) && int(row, "user_id") == id(member)),
            });
            view::sync(&self.lists.holders, holders.collect());
        }
    }
}
