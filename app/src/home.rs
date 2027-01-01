//! O que acontece dentro do app: guarda o estado, faz os pedidos e atualiza a tela.

mod alerts;
mod call;
mod dressing;
mod faces;
mod forward;
mod later;
mod looks;
mod memo;
mod menus;
mod moderation;
mod motion;
mod options;
mod outfit;
mod overlay;
mod picker;
mod stage;
mod tune;
pub mod update;
mod words;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::mem::take;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::Local;
use reqwest::Method;
use serde_json::{Value, json};
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::keyboard::PhysicalKey;
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, VecModel, Weak};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::api::{Api, Signal, query};
use crate::art::Painter;
use crate::call::Key;
use crate::files::{self, Attachment, MAX_FILES};
use crate::markup;
use crate::settings::Settings;
use crate::tray::Tray;
use crate::update::{BUILD, News};
use crate::view::{self, ADMIN, BAN, INVITE, MANAGE_CHANNELS, MANAGE_MESSAGES, MANAGE_ROLES, SEND, Scene, find, holds, id, int, list, text};
use crate::{
    AppWindow, AttachItem, ChannelItem, CheckItem, DirectItem, EmojiItem, FileItem, FindItem, HintItem, Home, InboxItem, LedgerItem, LookItem, MemberItem, DeedItem, MessageItem, Panel, PersonItem, PickItem, ResultItem, RuleItem, SeatItem, SessionItem, SourceItem, SpaceItem,
};
use alerts::Alerted;
use call::{Calling, Shelf};
use dressing::Wall;
use faces::Faces;
use forward::Forwarding;
use looks::{Gauge, Trail};
use memo::Memo;
use outfit::Outfit;
use menus::Menu;
use motion::Motion;
pub use options::SHORTCUTS;
use overlay::Over;
use stage::Seating;
use tune::{Goal, Tester};
use words::Offer;

const TYPING: Duration = Duration::from_secs(6);
const MAX_MESSAGE: usize = 4000;
const MAX_OPTIONS: usize = 10;
/// Grupos da lista de amigos, como vêm do servidor.
const TIES: [&str; 4] = ["friends", "incoming", "outgoing", "blocked"];
const INTERRUPTED: &str = "O pedido foi interrompido. Tente de novo.";
/// O mesmo arquivo do servidor, que só aceita estas reações.
#[cfg(test)]
const EMOJIS: &str = include_str!("../../emojis.txt");

/// Conversa aberta: a do canal ou a do tópico ao lado.
#[derive(Default)]
struct Talk {
    messages: Vec<Value>,
    loaded: bool,
    more: bool,
    /// Faltam as mensagens mais novas.
    newer: bool,
    /// Última que chegou enquanto faltavam mensagens antes dela.
    missed: i64,
    /// Só a resposta do último pedido vale.
    asked: u64,
}

impl Talk {
    fn first(&self) -> i64 {
        self.messages.first().map_or(0, id)
    }

    fn last(&self) -> i64 {
        self.messages.last().map_or(0, id)
    }

    fn place(&self, message: i64) -> Result<usize, usize> {
        self.messages.binary_search_by_key(&message, id)
    }

    /// Troca a mensagem, se ela está nesta conversa.
    fn swap(&mut self, message: &Value) {
        if let Ok(at) = self.place(id(message)) {
            self.messages[at] = message.clone();
        }
    }

    fn put(&mut self, message: &Value) {
        match self.place(id(message)) {
            Ok(at) => self.messages[at] = message.clone(),
            Err(_) if self.newer => self.missed = self.missed.max(id(message)),
            Err(at) => self.messages.insert(at, message.clone()),
        }
    }

    /// Junta uma página do histórico sem desfazer o que já chegou ao vivo.
    fn merge(&mut self, page: &Value, gone: &HashSet<i64>) {
        for message in list(page, "messages") {
            if let Err(at) = self.place(id(message))
                && !gone.contains(&id(message))
            {
                self.messages.insert(at, message.clone());
            }
        }
        self.loaded = true;
    }

    fn remove(&mut self, gone: i64) {
        self.messages.retain(|message| id(message) != gone);
        for message in &mut self.messages {
            if id(&message["reply"]) == gone {
                message["reply"] = Value::Null;
            }
        }
    }
}

/// O que ainda não foi enviado em um canal ou tópico.
#[derive(Default)]
struct Draft {
    text: String,
    files: Vec<Attachment>,
    /// Mensagem que será respondida.
    reply: Value,
}

#[derive(Default)]
struct State {
    me: i64,
    /// A própria conta, como o servidor mandou.
    mine: Value,
    spaces: Vec<Value>,
    spaces_loaded: bool,
    /// Conversas diretas, da mais recente para a mais antiga.
    directs: Vec<Value>,
    /// Amigos, pedidos e bloqueados.
    people: Value,
    circle_loaded: bool,
    /// Só a resposta do último pedido vale.
    circle_asked: u64,
    /// Está nas conversas diretas; `space` é a conversa aberta.
    direct: bool,
    /// Amigos marcados para o grupo novo.
    picked: HashSet<i64>,
    space: i64,
    /// Servidor aberto, como o servidor mandou; nulo enquanto não chega.
    detail: Value,
    /// Só a resposta do último pedido vale.
    detail_asked: u64,
    channel: i64,
    /// Canal que estava aberto em cada servidor.
    visited: HashMap<i64, i64>,
    main: Talk,
    aside: Talk,
    /// Mensagem que abriu o tópico ao lado, ou 0.
    thread: i64,
    /// Mensagem destacada por um instante.
    marked: i64,
    asks: u64,
    /// Apagadas enquanto o histórico ainda vinha a caminho.
    gone: HashSet<i64>,
    /// Escritas aqui que o servidor ainda não confirmou.
    pending: Vec<Value>,
    /// Arquivos das que estão em `pending`.
    outbox: HashMap<String, Vec<Attachment>>,
    /// Fotos reduzidas do canal aberto; vazias enquanto não chegam.
    pictures: HashMap<String, Option<Image>>,
    /// GIFs que a pessoa guardou.
    gifs: Vec<Value>,
    forwarding: Forwarding,
    /// Foto aberta na tela inteira: arquivo e nome.
    shown: (String, String),
    read: i64,
    online: HashSet<i64>,
    typing: HashMap<i64, (String, Instant)>,
    typed: Option<Instant>,
    /// Por canal e tópico.
    drafts: HashMap<(i64, i64), Draft>,
    editing: i64,
    editing_side: bool,
    /// Sugestões de quem chamar com `@`.
    offer: Offer,
    /// Para onde leva cada linha de "achar".
    goals: Vec<Goal>,
    /// Mensagens com o spoiler à vista.
    revealed: HashSet<i64>,
    /// Canal, categoria, pessoa ou grupo do painel aberto.
    target: i64,
    role: i64,
    /// Permissões e cor ainda não salvas do cargo escolhido.
    role_draft: Option<(i64, i64, Option<String>)>,
    overrides: Vec<Value>,
    rule_target: usize,
    ask: (String, i64),
    poll: Vec<String>,
    query: String,
    results: Vec<Value>,
    results_more: bool,
    /// Chamada em que a pessoa está.
    call: Option<Calling>,
    /// Só a última chamada pedida vale.
    turns: u64,
    /// Quem está em chamada, em todos os canais que a pessoa vê.
    calls: view::Calls,
    /// Na conversa direta, mostra a chamada no lugar das mensagens.
    stage: bool,
    /// Canal que está chamando, ou 0, e quem ligou.
    ringing: i64,
    ringer: i64,
    shelf: Shelf,
    seating: Seating,
    alerted: Alerted,
    /// Não lidas, menções, favoritas e agendadas, como o servidor mandou.
    inbox: Value,
    /// Canal, tópico e mensagem para mostrar assim que o canal abrir.
    aim: (i64, i64, i64),
    trail: Trail,
    /// Banidos, convites, registro ou robôs, conforme o painel aberto.
    ledger: Vec<Value>,
    ledger_loaded: bool,
    ledger_more: bool,
}

impl State {
    /// Troca de servidor ou de conversa direta. O que ainda vinha do anterior não vale mais.
    fn settle_in(&mut self, direct: bool, space: i64) {
        // A lista de servidores ainda conta o que já foi lido neste.
        let channels = list(&self.detail, "channels");
        let (news, mentions) = (channels.iter().any(|row| row["unread"] == true), self.mentions());
        if !self.direct
            && !self.detail.is_null()
            && let Some(row) = self.spaces.iter_mut().find(|row| id(row) == self.space)
        {
            row["unread"] = news.into();
            row["mentions"] = mentions.into();
        }
        self.direct = direct;
        self.space = space;
        self.detail = Value::Null;
        self.detail_asked += 1;
        self.channel = 0;
        self.main = Talk::default();
        self.typing.clear();
        self.stage = false;
    }

    /// Junta o que o servidor contou sobre quem está em chamada.
    fn note_calls(&mut self, voice: &[Value]) {
        for event in voice {
            self.calls.insert(int(event, "userId"), (int(event, "channelId"), event["state"].clone()));
        }
    }

    fn talk(&self, side: bool) -> &Talk {
        if side { &self.aside } else { &self.main }
    }

    fn talk_mut(&mut self, side: bool) -> &mut Talk {
        if side { &mut self.aside } else { &mut self.main }
    }

    /// Canal e tópico da conversa.
    fn key(&self, side: bool) -> (i64, i64) {
        (self.channel, if side { self.thread } else { 0 })
    }

    fn draft(&mut self, side: bool) -> &mut Draft {
        let key = self.key(side);
        self.drafts.entry(key).or_default()
    }

    fn message(&self, message: i64) -> Option<&Value> {
        find(&self.main.messages, message).or_else(|| find(&self.aside.messages, message))
    }

    fn swap(&mut self, message: &Value) {
        self.main.swap(message);
        self.aside.swap(message);
    }

    /// Canais em que um webhook pode escrever.
    fn written(&self) -> impl Iterator<Item = &Value> {
        list(&self.detail, "channels").iter().filter(|channel| text(channel, "kind") != "voice")
    }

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
        int(channel, "perms") & perm != 0
    }

    fn silence(&self) -> String {
        if self.direct {
            return "Esta conversa não recebe novas mensagens.".into();
        }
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

    fn person(&self, wanted: i64) -> Option<&Value> {
        let circle = TIES.iter().flat_map(|tie| list(&self.people, tie));
        let talking = self.directs.iter().flat_map(|direct| list(direct, "members"));
        list(&self.detail, "members").iter().chain(circle).chain(talking).find(|person| id(person) == wanted)
    }

    fn tie(&self, person: i64) -> &'static str {
        TIES.into_iter().find(|tie| find(list(&self.people, tie), person).is_some()).unwrap_or_default()
    }

    /// Amigos que ainda não estão no grupo do painel.
    fn outside(&self) -> impl Iterator<Item = &Value> {
        let members = find(&self.directs, self.target).map_or(&[] as &[Value], |group| list(group, "members"));
        list(&self.people, "friends").iter().filter(|friend| find(members, id(friend)).is_none())
    }

    /// A conversa direta que recebeu mensagem vai para o começo da lista.
    fn raise(&mut self, channel: i64) {
        if let Some(at) = self.directs.iter().position(|direct| int(direct, "channel_id") == channel) {
            self.directs[..=at].rotate_right(1);
        }
    }

    /// Linha do canal, se ele é deste servidor ou de uma conversa direta.
    fn row_mut(&mut self, channel: i64) -> Option<&mut Value> {
        let direct = self.directs.iter_mut().find(|direct| int(direct, "channel_id") == channel);
        let rows = self.detail.get_mut("channels").and_then(Value::as_array_mut);
        direct.or_else(|| rows.and_then(|rows| rows.iter_mut().find(|row| id(row) == channel)))
    }

    fn row(&self, channel: i64) -> Option<&Value> {
        self.directs.iter().find(|direct| int(direct, "channel_id") == channel).or_else(|| self.channel_row(channel))
    }

    /// Mensagem nova em outro canal. Devolve se ele está à vista; se não, é a lista de servidores que muda.
    fn note(&mut self, message: &Value) -> bool {
        let (channel, called) = (int(message, "channel_id"), holds(&message["mentions"], self.me));
        let level = self.level(channel);
        let fresh = int(message, "thread_id") == 0 && (level == "all" || level == "mentions" && called);
        let Some(row) = self.row_mut(channel) else { return false };
        row["unread"] = (fresh || row["unread"] == true).into();
        row["mentions"] = (int(row, "mentions") + i64::from(called)).into();
        true
    }

    fn seen(&mut self, channel: i64) {
        if let Some(row) = self.row_mut(channel) {
            row["unread"] = false.into();
            row["mentions"] = 0.into();
        }
    }

    /// Menções ainda não vistas no servidor aberto.
    fn mentions(&self) -> i64 {
        list(&self.detail, "channels").iter().map(|row| int(row, "mentions")).sum()
    }

    /// Tira das que esperam a que o servidor confirmou.
    fn settle(&mut self, message: &Value) {
        let nonce = text(message, "nonce");
        if !nonce.is_empty() && int(message, "author_id") == self.me {
            self.pending.retain(|waiting| text(waiting, "nonce") != nonce);
            self.outbox.remove(nonce);
        }
    }

    fn upsert(&mut self, message: &Value) {
        self.settle(message);
        if int(message, "channel_id") != self.channel {
            return;
        }
        let root = int(message, "thread_id");
        if root == 0 {
            self.main.put(message);
        }
        if self.thread != 0 && [id(message), root].contains(&self.thread) {
            self.aside.put(message);
        }
    }

    fn merge(&mut self, side: bool, page: &Value) {
        list(page, "messages").iter().for_each(|message| self.settle(message));
        let talk = if side { &mut self.aside } else { &mut self.main };
        talk.merge(page, &self.gone);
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
    directs: Rc<VecModel<DirectItem>>,
    persons: Rc<VecModel<PersonItem>>,
    picks: Rc<VecModel<CheckItem>>,
    members: Rc<VecModel<MemberItem>>,
    messages: Rc<VecModel<MessageItem>>,
    aside: Rc<VecModel<MessageItem>>,
    files: Rc<VecModel<AttachItem>>,
    aside_files: Rc<VecModel<AttachItem>>,
    poll: Rc<VecModel<SharedString>>,
    results: Rc<VecModel<ResultItem>>,
    perms: Rc<VecModel<CheckItem>>,
    holders: Rc<VecModel<CheckItem>>,
    rules: Rc<VecModel<RuleItem>>,
    seats: Rc<VecModel<SeatItem>>,
    sources: Rc<VecModel<SourceItem>>,
    ledger: Rc<VecModel<LedgerItem>>,
    programs: Rc<VecModel<CheckItem>>,
    hints: Rc<VecModel<HintItem>>,
    menu: Rc<VecModel<DeedItem>>,
    more: Rc<VecModel<DeedItem>>,
    emojis: Rc<VecModel<EmojiItem>>,
    stickers: Rc<VecModel<EmojiItem>>,
    palette: Rc<VecModel<PickItem>>,
    gifs: Rc<VecModel<FileItem>>,
    sessions: Rc<VecModel<SessionItem>>,
    shortcuts: Rc<VecModel<FindItem>>,
    cues: Rc<VecModel<CheckItem>>,
    finds: Rc<VecModel<FindItem>>,
    letters: Rc<VecModel<InboxItem>>,
    /// Altura da voz na gravação, da mais antiga para a de agora.
    levels: Rc<VecModel<i32>>,
}

type Bell = Box<dyn Fn(&str, &str)>;

#[derive(Clone)]
pub struct Mesinha {
    window: Weak<AppWindow>,
    api: Api,
    tasks: Handle,
    state: Rc<RefCell<State>>,
    lists: Rc<Lists>,
    live: Rc<RefCell<Option<JoinHandle<()>>>>,
    /// O que vai pela conexão ao vivo.
    wire: Rc<RefCell<Option<UnboundedSender<String>>>>,
    settings: Rc<RefCell<Settings>>,
    awake: Rc<Cell<bool>>,
    bell: Rc<RefCell<Option<Bell>>>,
    opened: Instant,
    /// O fundo da entrada está sendo animado.
    backdrop: Rc<Cell<bool>>,
    /// Quando o vidro da entrada foi refeito.
    frosted: Rc<Cell<Option<Instant>>>,
    /// Quadros que a janela já pôs na tela.
    drawn: Rc<Cell<u32>>,
    /// `mesinha --fps`: 1 segue a tela e 2 vai o mais rápido que dá.
    rush: Rc<Cell<u32>>,
    /// Quem desenha o fundo da entrada, enquanto ela está aberta.
    painter: Rc<RefCell<Option<Painter>>>,
    /// Quando a janela começou a pôr o último quadro na tela.
    painting: Rc<Cell<Option<Instant>>>,
    gauge: Rc<Cell<Gauge>>,
    /// A chamada por cima do jogo.
    over: Rc<RefCell<Option<Over>>>,
    faces: Rc<RefCell<Faces>>,
    motion: Rc<RefCell<Motion>>,
    wall: Rc<RefCell<Wall>>,
    /// Os enfeites que a tela mostra agora.
    outfit: Rc<RefCell<Outfit>>,
    /// Visual sendo experimentado: a vez, e o que estava guardado antes.
    fitting: Rc<RefCell<(u64, Option<String>)>>,
    /// Novidades que o ícone mostra agora.
    counted: Rc<Cell<usize>>,
    tray: Rc<Cell<Option<Tray>>>,
    /// O que cada linha do menu aberto faz.
    menu: Rc<RefCell<Menu>>,
    memo: Rc<RefCell<Memo>>,
    /// O teste do microfone, enquanto está aberto.
    tester: Rc<RefCell<Option<Tester>>>,
    /// Só o último teste pedido vale.
    tests: Rc<Cell<u64>>,
    /// Ctrl, Shift e Alt apertados.
    held: Rc<Cell<(bool, bool, bool)>>,
    /// Versão nova que o servidor oferece, e o número desta.
    news: Rc<RefCell<Option<News>>>,
    pub build: Rc<Cell<i64>>,
}

fn names(rows: &[Value], field: &str) -> ModelRc<SharedString> {
    ModelRc::new(rows.iter().map(|row| text(row, field).into()).collect::<VecModel<SharedString>>())
}

/// Lista de escolha com uma primeira opção que vale para tudo.
fn names_after<'a>(first: &'a str, rest: impl Iterator<Item = &'a str>) -> ModelRc<SharedString> {
    ModelRc::new(std::iter::once(first).chain(rest).map(SharedString::from).collect::<VecModel<_>>())
}

fn new_nonce() -> String {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos().to_string()
}

/// Trabalho pesado, fora da janela e dos pedidos.
async fn heavy<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    spawn_blocking(work).await.map_err(|_| INTERRUPTED.into())
}

/// Envia o arquivo e, se for foto, a versão reduzida. Devolve o número dele.
async fn upload(api: Api, path: String, file: Attachment) -> Result<String, String> {
    let read = heavy(move || file.read().map(|data| (files::preview(&data), data))).await?;
    let (preview, data) = read?;
    let reply = api.upload(Method::POST, &path, data).await?;
    let file = text(&reply["file"], "id").to_owned();
    if let Some(preview) = preview {
        // Sem a foto reduzida, o arquivo ainda aparece, só com o nome.
        let _ = api.upload(Method::PUT, &format!("/api/files/{file}/preview"), preview).await;
    }
    Ok(file)
}

impl Mesinha {
    pub fn connect(app: &AppWindow, api: Api, tasks: Handle) -> Self {
        let this = Self {
            window: app.as_weak(),
            api,
            tasks,
            state: Rc::default(),
            lists: Rc::default(),
            live: Rc::default(),
            wire: Rc::default(),
            settings: Rc::new(RefCell::new(Settings::load())),
            awake: Rc::new(Cell::new(true)),
            bell: Rc::default(),
            opened: Instant::now(),
            backdrop: Rc::default(),
            frosted: Rc::default(),
            drawn: Rc::default(),
            rush: Rc::default(),
            painter: Rc::default(),
            painting: Rc::default(),
            gauge: Rc::default(),
            over: Rc::default(),
            faces: Rc::default(),
            motion: Rc::default(),
            wall: Rc::default(),
            outfit: Rc::default(),
            fitting: Rc::default(),
            counted: Rc::default(),
            tray: Rc::default(),
            menu: Rc::default(),
            memo: Rc::default(),
            tester: Rc::default(),
            tests: Rc::default(),
            held: Rc::default(),
            news: Rc::default(),
            build: Rc::new(Cell::new(BUILD)),
        };
        this.bind(app);
        this
    }

    fn bind(&self, app: &AppWindow) {
        let home = app.global::<Home>();
        home.set_spaces(self.lists.spaces.clone().into());
        home.set_channels(self.lists.channels.clone().into());
        home.set_members(self.lists.members.clone().into());
        home.set_directs(self.lists.directs.clone().into());
        home.set_persons(self.lists.persons.clone().into());
        home.set_picks(self.lists.picks.clone().into());
        home.set_messages(self.lists.messages.clone().into());
        home.set_thread_messages(self.lists.aside.clone().into());
        home.set_files(self.lists.files.clone().into());
        home.set_thread_files(self.lists.aside_files.clone().into());
        home.set_poll_options(self.lists.poll.clone().into());
        home.set_results(self.lists.results.clone().into());
        home.set_role_perms(self.lists.perms.clone().into());
        home.set_role_members(self.lists.holders.clone().into());
        home.set_rules(self.lists.rules.clone().into());
        home.set_seats(self.lists.seats.clone().into());
        home.set_sources(self.lists.sources.clone().into());
        home.set_ledger(self.lists.ledger.clone().into());
        home.set_programs(self.lists.programs.clone().into());
        home.set_hints(self.lists.hints.clone().into());
        home.set_cues(self.lists.cues.clone().into());
        home.set_finds(self.lists.finds.clone().into());
        home.set_mail(self.lists.letters.clone().into());
        home.set_levels(self.lists.levels.clone().into());
        home.set_own_emojis(self.lists.emojis.clone().into());
        home.set_menu_items(self.lists.menu.clone().into());
        home.set_menu_more_items(self.lists.more.clone().into());
        home.set_sounds(ModelRc::new(crate::sound::SOUNDS.iter().map(|(_, label)| SharedString::from(*label)).collect::<VecModel<_>>()));
        home.set_entrances(names_after("Nenhum", crate::sound::SOUNDS.iter().map(|(_, label)| *label)));
        home.set_role_colors(ModelRc::new(view::ROLE_COLORS.iter().map(|hex| view::color(hex)).collect::<VecModel<_>>()));
        self.bind_picker(&home);
        self.bind_motion(&home);
        self.bind_dressing(&home);
        self.bind_outfit(&home);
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
        on!(home.on_leave, |this| this.leave());
        on!(home.on_open_space, |this, space| this.open_space(space.into()));
        on!(home.on_open_direct, |this, direct| this.open_direct(direct.into()));
        on!(home.on_open_channel, |this, channel| this.open_channel(channel.into()));
        on!(home.on_open_panel, |this, panel, target| this.open_panel(panel, target.into()));
        on!(home.on_close_panel, |this| this.step_back());
        on!(home.on_older, |this, side| this.turn_page(side, false));
        on!(home.on_newer_ones, |this, side| this.turn_page(side, true));
        on!(home.on_latest, |this, side| this.load(side));
        on!(home.on_show, |this, side, message| this.show(side, message.into()));
        on!(home.on_read, |this| this.read());
        on!(home.on_write, |this, side| this.write(side));
        on!(home.on_send, |this, side, body| this.send(side, &body));
        on!(home.on_look_up, |this, side, body, cursor| this.offer(side, &body, cursor.max(0) as usize));
        on!(home.on_complete, |this, index, body| this.complete(index as usize, &body).into());
        on!(home.on_insert, |this, body, cursor, word| this.insert(&body, cursor.max(0) as usize, &word).into());
        on!(home.on_drop_emoji, |this, emoji| this.act(Method::DELETE, format!("/api/emojis/{emoji}"), Value::Null, |_, _| {}));
        on!(home.on_close_hints, |this| this.close_offer());
        on!(home.on_follow, |this, link| this.follow(&link));
        on!(home.on_pick_image, |this, what| this.pick_image(&what));
        on!(home.on_drop_image, |this, what| this.drop_image(&what));
        on!(home.on_retry, |this, nonce| this.retry(&nonce));
        on!(home.on_discard, |this, nonce| {
            let mut state = this.state.borrow_mut();
            state.pending.retain(|message| text(message, "nonce") != nonce.as_str());
            state.outbox.remove(nonce.as_str());
            drop(state);
            this.paint();
        });
        on!(home.on_edit, |this, side, message| this.edit(side, message.into()));
        on!(home.on_edit_last, |this, side| this.edit_last(side));
        on!(home.on_stop_editing, |this| this.stop_editing());
        on!(home.on_reply, |this, side, message| this.reply(side, message.into()));
        on!(home.on_menu, |this, kind, target, x, y| this.open_menu(&kind, target.into(), x, y));
        on!(home.on_close_menu, |this| this.close_menu());
        on!(home.on_pick_menu, |this, index| this.pick_menu(index as usize));
        on!(home.on_pick_more, |this, index| this.pick_more(index as usize));
        on!(home.on_open_more, |this, index| this.open_more(index));
        on!(home.on_change_menu_volume, |this, volume| this.change_menu_volume(volume));
        on!(home.on_save_note, |this, note| this.save_note(&note));
        on!(home.on_react, |this, message, emoji| this.react(message.into(), &emoji));
        on!(home.on_vote, |this, message, option| this.vote(message.into(), option.into()));
        on!(home.on_open_thread, |this, message| this.open_thread(message.into()));
        on!(home.on_close_thread, |this| this.close_thread());
        on!(home.on_attach, |this, side| this.attach(side));
        on!(home.on_paste, |this, side| this.paste(side));
        on!(home.on_detach, |this, side, index| {
            let mut state = this.state.borrow_mut();
            let files = &mut state.draft(side).files;
            if (index as usize) < files.len() {
                files.remove(index as usize);
            }
            drop(state);
            this.paint();
        });
        on!(home.on_open_picture, |this, file, name| this.open_picture(&file, &name));
        on!(home.on_save_file, |this, file, name| this.save_file(&file, &name));
        on!(home.on_save_picture, |this| {
            let (file, name) = this.state.borrow().shown.clone();
            this.save_file(&file, &name);
        });
        on!(home.on_write_option, |this, index, option| {
            if let Some(old) = this.state.borrow_mut().poll.get_mut(index as usize) {
                *old = option.into();
            }
        });
        on!(home.on_add_option, |this| {
            let mut state = this.state.borrow_mut();
            if state.poll.len() < MAX_OPTIONS {
                state.poll.push(String::new());
                this.lists.poll.push(Default::default());
            }
        });
        on!(home.on_create_poll, |this, question, multiple| this.create_poll(&question, multiple));
        on!(home.on_search, |this, words, person, channel, only_files| this.search(&words, person, channel, only_files));
        on!(home.on_more_results, |this| this.more_results());
        on!(home.on_open_result, |this, index| this.open_result(index as usize));
        on!(home.on_create_space, |this, name| {
            this.act(Method::POST, "/api/spaces".into(), json!({ "name": name.as_str() }), |this, reply| {
                this.close_panel();
                this.open_space(id(&reply["space"]));
            })
        });
        on!(home.on_join, |this, code| {
            this.act(Method::POST, "/api/invites/accept".into(), json!({ "code": code.rsplit('/').next() }), |this, reply| {
                this.close_panel();
                this.open_space(int(&reply, "spaceId"));
            })
        });
        on!(home.on_ask_friend, |this, username| this.ask_friend(&username));
        on!(home.on_with_person, |this, what, person| this.with_person(&what, person.into()));
        on!(home.on_toggle_pick, |this, index| {
            let mut state = this.state.borrow_mut();
            let friend = list(&state.people, "friends").get(index as usize).map_or(0, id);
            if !state.picked.remove(&friend) {
                state.picked.insert(friend);
            }
            drop(state);
            this.paint();
        });
        on!(home.on_create_group, |this, name| {
            let picked: Vec<i64> = this.state.borrow().picked.iter().copied().collect();
            this.talk_to(json!({ "userIds": picked, "name": name.as_str() }));
        });
        on!(home.on_add_to_group, |this, index| {
            let path = {
                let state = this.state.borrow();
                let Some(friend) = (index as usize).checked_sub(1).and_then(|index| state.outside().nth(index)) else { return };
                format!("/api/direct/{}/members/{}", state.target, id(friend))
            };
            this.act(Method::PUT, path, Value::Null, |_, _| {});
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
        on!(home.on_more_ledger, |this| this.load_ledger(true));
        on!(home.on_strike, |this, index| this.strike(index as usize));
        on!(home.on_create_bot, |this, name, job| this.create_bot(&name, job));
        on!(home.on_hush, |this, index| this.hush(index));
        on!(home.on_set_alert, |this, channel, index| this.set_alert(channel, index as usize));
        on!(home.on_toggle_stay, |this| this.toggle_stay());
        on!(home.on_join_call, |this, channel| this.join_call(channel.into()));
        on!(home.on_leave_call, |this| this.end_call(""));
        on!(home.on_toggle_microphone, |this| this.toggle_microphone());
        on!(home.on_toggle_deaf, |this| this.toggle_deaf());
        on!(home.on_toggle_camera, |this| this.toggle_camera());
        on!(home.on_toggle_screen, |this| this.toggle_screen());
        on!(home.on_toggle_program, |this, index| this.toggle_program(index as usize));
        on!(home.on_open_programs, |this| this.open_programs());
        on!(home.on_pick_screen, |this, index| this.pick_screen(index as usize));
        on!(home.on_go_to_call, |this| this.go_to_call());
        on!(home.on_show_stage, |this, on| {
            this.state.borrow_mut().stage = on;
            this.paint();
            this.read_if_at_end();
        });
        on!(home.on_show_beside, |this, on| {
            this.home(|home| home.set_beside(on));
            this.paint();
            this.read_if_at_end();
        });
        on!(home.on_record, |this, side| this.record(side));
        on!(home.on_stop_recording, |this, send| this.stop_recording(send));
        on!(home.on_play_memo, |this, file, share| this.play_memo(&file, share));
        on!(home.on_save_status, |this, status| this.save_status(&status));
        on!(home.on_pick_tab, |this, tab| {
            this.home(|home| home.set_inbox_tab(tab));
            this.paint();
        });
        on!(home.on_open_letter, |this, index| this.open_letter(index as usize));
        on!(home.on_strike_letter, |this, index| this.strike_letter(index as usize));
        on!(home.on_read_everything, |this| this.read_everything());
        on!(home.on_pick_preset, |this, index| this.pick_preset(index as usize));
        on!(home.on_set_later, |this, day, hour| this.set_later(&day, &hour));
        on!(home.on_renew, |this| this.update());
        on!(home.on_play_sound, |this, index| this.play_sound(index as usize));
        on!(home.on_answer, |this, yes| this.answer(yes));
        on!(home.on_fit, |this, person, screen, width, height| this.fit(Key { person: person.into(), screen }, width, height));
        on!(home.on_watch, |this, person, screen| this.watch(Key { person: person.into(), screen }));
        on!(home.on_pin, |this, person, screen| this.pin(Key { person: person.into(), screen }));
        on!(home.on_swap_seats, |this, from, to| this.swap_seats(from.max(0) as usize, to.max(0) as usize));
        on!(home.on_toggle_fullscreen, |this| {
            if let Some(app) = this.window.upgrade() {
                let whole = !app.window().is_fullscreen();
                app.window().set_fullscreen(whole);
                app.global::<Home>().set_whole(whole);
            }
        });
        on!(home.on_pick_gadget, |this, kind, index| this.pick_gadget(kind as usize, index as usize));
        on!(home.on_choose_key, |this, mute| this.choose_key(mute));
        on!(home.on_clear_key, |this, mute| this.clear_key(mute));
        on!(home.on_tune, |this, what, value| this.tune(&what, value));
        on!(home.on_toggle_cue, |this, index| this.toggle_cue(index as usize));
        on!(home.on_toggle_test, |this| this.toggle_test());
        on!(home.on_pick_letter, |this, index| this.pick_letter(index));
        on!(home.on_toggle_autostart, |this| this.toggle_autostart());
        on!(home.on_find, |this, words| this.find(&words));
        on!(home.on_seek_place, |this, words| this.seek_place(&words));
        on!(home.on_forward, |this, index| this.forward(index as usize));
        on!(home.on_pick_entrance, |this, index| this.pick_entrance(index as usize));
        on!(home.on_pick_find, |this, index| this.pick_find(index as usize));
        on!(home.on_save_me, |this, name, status, bio| this.save_me(&name, &status, &bio));
        on!(home.on_pick_mode, |this, index| this.pick_mode(index as usize));
        on!(home.on_change_volume, |this, volume| this.set_volume(volume));
        on!(home.on_copied, |this, text| {
            if let Some(app) = this.window.upgrade() {
                app.invoke_copy(text);
            }
        });
        let this = self.clone();
        app.window().on_close_requested(move || this.close());
        // Arquivos arrastados para a janela, e se ela está na frente.
        let this = self.clone();
        app.window().on_winit_window_event(move |_, event| {
            match event {
                WindowEvent::HoveredFile(_) => this.home(|home| home.set_dropping(true)),
                WindowEvent::HoveredFileCancelled => this.home(|home| home.set_dropping(false)),
                WindowEvent::DroppedFile(path) => this.dropped(path),
                WindowEvent::Focused(on) => this.set_awake(*on),
                WindowEvent::RedrawRequested => {
                    this.drawn.set(this.drawn.get().wrapping_add(1));
                    this.painting.set(Some(Instant::now()));
                }
                WindowEvent::ModifiersChanged(keys) => {
                    let keys = keys.state();
                    this.held.set((keys.control_key(), keys.shift_key(), keys.alt_key()));
                }
                WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                    if let PhysicalKey::Code(key) = event.physical_key
                        && this.shortcut(key, this.held.get())
                    {
                        return EventResult::PreventDefault;
                    }
                }
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => this.resized(),
                _ => {}
            }
            EventResult::Propagate
        });
        self.bind_looks(app);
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

    /// O trabalho corre fora da janela; a resposta volta para ela.
    async fn run<T: Send + 'static>(&self, work: impl Future<Output = Result<T, String>> + Send + 'static) -> Result<T, String> {
        self.tasks.spawn(work).await.unwrap_or_else(|_| Err(INTERRUPTED.into()))
    }

    async fn call(&self, method: Method, path: String, body: Value) -> Result<Value, String> {
        let api = self.api.clone();
        self.run(async move { api.call(method, &path, body).await }).await
    }

    /// Problema com o que foi escrito, perto do campo. Vazio limpa.
    fn warn(&self, side: bool, message: &str) {
        self.home(|home| {
            home.set_notice(message.into());
            home.set_notice_side(side);
        });
    }

    /// Recado que some sozinho.
    fn tell(&self, message: &str) {
        self.home(|home| home.set_told(message.into()));
        let (this, message) = (self.clone(), message.to_owned());
        Timer::single_shot(Duration::from_secs(5), move || {
            this.home(|home| {
                if home.get_told() == message.as_str() {
                    home.set_told(Default::default());
                }
            });
        });
    }

    fn show_text(&self, side: bool, text: &str) {
        self.close_offer();
        self.home(|home| if side { home.set_thread_draft(text.into()) } else { home.set_draft(text.into()) });
    }

    // Entrada e saída

    fn enter(&self, path: &'static str, mut body: Value) {
        // Para a pessoa reconhecer este computador na lista de aparelhos.
        body["device"] = std::env::var("COMPUTERNAME").unwrap_or_default().into();
        self.arrive(Method::POST, path, body, false);
    }

    /// Pede a conta e abre o app nela. `quiet`: se não der, a tela de entrada fica sem aviso.
    fn arrive(&self, method: Method, path: &'static str, body: Value, quiet: bool) {
        let this = self.clone();
        let Some(app) = self.window.upgrade() else { return };
        app.set_busy(true);
        app.set_error(Default::default());
        self.spawn(async move {
            let reply = this.call(method, path.into(), body).await;
            let Some(app) = this.window.upgrade() else { return };
            app.set_busy(false);
            match reply {
                Ok(reply) => {
                    *this.state.borrow_mut() = State { me: id(&reply["user"]), mine: reply["user"].clone(), ..State::default() };
                    this.paint();
                    app.global::<Home>().set_me(id(&reply["user"]) as i32);
                    app.global::<Home>().set_connected(true);
                    // Se a sessão acabar, a pessoa volta para "Entrar", mesmo que tenha acabado de criar a conta.
                    app.set_creating(false);
                    this.show_me();
                    this.start_live();
                }
                Err(_) if quiet => {}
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
        self.end_call("");
        self.hush_memos();
        if let Some(live) = self.live.borrow_mut().take() {
            live.abort();
        }
        *self.state.borrow_mut() = State::default();
        self.close_panel();
        self.show_text(false, "");
        self.show_text(true, "");
        self.paint();
        if let Some(app) = self.window.upgrade() {
            app.set_person(Default::default());
            app.set_error(message.into());
        }
        self.show_backdrop();
    }

    fn start_live(&self) {
        let (sender, mut signals) = unbounded_channel();
        let (wire, sayings) = unbounded_channel();
        *self.wire.borrow_mut() = Some(wire);
        let task = self.tasks.spawn(self.api.clone().listen(sender, sayings));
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
                state.calls.clear();
                state.note_calls(list(&event, "voice"));
                drop(state);
                self.home(|home| home.set_connected(true));
                self.report();
                self.share_company();
                self.look_for_update();
                self.retry_faces();
                self.load_gifs();
                self.load_inbox();
                self.reload();
                return;
            }
            "presence" => {
                let person = int(&event, "userId");
                // Invisível, a própria pessoa continua se vendo.
                if person == state.me {
                    return;
                }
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
            "person.changed" => {
                let person = int(&event, "userId");
                state.wear(person, &event);
                if person == state.me {
                    drop(state);
                    self.show_me();
                    return self.paint();
                }
            }
            "voice.status" => {
                if let Some(row) = state.row_mut(int(&event, "channelId")) {
                    row["status"] = event["text"].clone();
                }
            }
            "reminder" => {
                drop(state);
                return self.heard_reminder(&event);
            }
            "call.move" => {
                drop(state);
                return self.moved(&event);
            }
            "voice" => {
                drop(state);
                return self.heard_voice(&event);
            }
            "alert" => {
                drop(state);
                return self.heard_alert(&event);
            }
            "sound" => {
                drop(state);
                return self.heard_sound(&event);
            }
            "signal" => {
                drop(state);
                return self.heard_letter(&event);
            }
            "call.relay" => {
                drop(state);
                return self.relay_call(int(&event, "channelId"));
            }
            "call.lost" => {
                drop(state);
                return self.end_call("Seu acesso a esta chamada mudou.");
            }
            "people.changed" | "direct.changed" => {
                drop(state);
                self.refresh_circle();
                return;
            }
            "message.created" => {
                let message = event["message"].clone();
                let (channel, author) = (int(&message, "channel_id"), int(&message, "author_id"));
                state.raise(channel);
                let mut hidden = false;
                self.home(|home| hidden = home.get_chat_hidden());
                // A agendada saiu: a lista dela mudou.
                if author == state.me && text(&message, "nonce").starts_with("agendada-") {
                    self.load_inbox();
                }
                if here(&state, channel) {
                    state.typing.remove(&author);
                    state.upsert(&message);
                    // Com a chamada no lugar da conversa, ela conta como novidade.
                    if hidden && author != state.me {
                        state.note(&message);
                    }
                } else if author != state.me && !state.note(&message) && (int(&message, "thread_id") == 0 || holds(&message["mentions"], state.me)) {
                    drop(state);
                    self.refresh_spaces();
                    return;
                }
            }
            "message.updated" => state.swap(&event["message"]),
            "message.deleted" => {
                let gone = id(&event);
                state.gone.insert(gone);
                state.main.remove(gone);
                state.aside.remove(gone);
                state.drafts.values_mut().filter(|draft| id(&draft.reply) == gone).for_each(|draft| draft.reply = Value::Null);
                let (edited, root) = (state.editing == gone, state.thread == gone);
                drop(state);
                if edited {
                    self.stop_editing();
                }
                if root {
                    self.close_thread();
                }
                self.paint();
                return;
            }
            "typing" => {
                let person = int(&event, "userId");
                if !here(&state, int(&event, "channelId")) || person == state.me || self.settings.borrow().marked("ignored", person) {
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
        self.refresh_circle();
        self.refresh_space();
        let (channel, thread) = self.state.borrow().key(true);
        if channel != 0 {
            self.load(false);
        }
        if thread != 0 {
            self.load(true);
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
            let lost = !state.direct && find(&state.spaces, state.space).is_none();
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
        self.close_thread();
        self.keep_draft(false);
        {
            let mut state = self.state.borrow_mut();
            if state.space == space && !state.detail.is_null() {
                return;
            }
            state.settle_in(false, space);
        }
        self.show_text(false, "");
        self.paint();
        self.refresh_space();
        self.refresh_spaces_once(space);
    }

    /// 0 abre a conversa mais recente, se houver alguma.
    fn open_direct(&self, direct: i64) {
        let direct = if direct == 0 { self.state.borrow().directs.first().map_or(0, id) } else { direct };
        self.close_thread();
        self.keep_draft(false);
        {
            let mut state = self.state.borrow_mut();
            if state.direct && state.space == direct && !state.detail.is_null() {
                return;
            }
            state.settle_in(true, direct);
        }
        self.show_text(false, "");
        self.show_direct();
        self.paint();
        // Uma conversa recém-criada ainda não está na lista.
        if direct != 0 && self.state.borrow().detail.is_null() {
            self.refresh_circle();
        }
    }

    /// Mostra a conversa escolhida como ela está na lista. Devolve se ela está lá.
    fn show_direct(&self) -> bool {
        let channel = {
            let mut state = self.state.borrow_mut();
            let Some(direct) = find(&state.directs, state.space) else { return false };
            let (detail, channel) = (view::conversation(direct, state.me), int(direct, "channel_id"));
            state.detail = detail;
            channel
        };
        self.open_channel(channel);
        true
    }

    /// Amigos, pedidos e conversas diretas.
    fn refresh_circle(&self) {
        let asked = {
            let mut state = self.state.borrow_mut();
            state.circle_asked += 1;
            state.circle_asked
        };
        let this = self.clone();
        self.spawn(async move {
            let people = this.call(Method::GET, "/api/people".into(), Value::Null).await;
            let directs = this.call(Method::GET, "/api/direct".into(), Value::Null).await;
            let (Ok(people), Ok(directs)) = (people, directs) else { return };
            let (direct, known) = {
                let mut state = this.state.borrow_mut();
                if state.me == 0 || state.circle_asked != asked {
                    return;
                }
                let known: Option<HashSet<i64>> = state.circle_loaded.then(|| state.directs.iter().map(|direct| int(direct, "channel_id")).collect());
                state.people = people;
                state.directs = list(&directs, "direct").to_vec();
                state.circle_loaded = true;
                (state.direct, known)
            };
            if let Some(known) = known {
                this.ring_new(&known);
            }
            if direct && !this.show_direct() {
                this.open_direct(0);
            }
            this.close_orphan_panel();
            this.paint();
            this.read_if_at_end();
        });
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
            (if state.direct { 0 } else { state.space }, state.detail_asked)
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
            state.note_calls(list(&detail, "voice"));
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
            this.await_voice();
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
        if self.state.borrow().channel == channel {
            return;
        }
        self.close_thread();
        self.keep_draft(false);
        let draft = {
            let mut state = self.state.borrow_mut();
            let space = state.space;
            state.visited.insert(space, channel);
            state.channel = channel;
            if state.aim.0 != channel {
                state.aim = Default::default();
            }
            state.main = Talk::default();
            state.marked = 0;
            state.gone.clear();
            // As fotos dos GIFs guardados servem em qualquer canal.
            let State { pictures, gifs, .. } = &mut *state;
            pictures.retain(|file, _| gifs.iter().any(|gif| text(gif, "id") == file));
            state.typing.clear();
            state.read = 0;
            state.typed = None;
            state.draft(false).text.clone()
        };
        self.show_text(false, &draft);
        self.warn(false, "");
        self.paint();
        self.load(false);
        self.reach();
    }

    /// Guarda o que estava escrito na conversa que vai fechar.
    fn keep_draft(&self, side: bool) {
        let editing = {
            let state = self.state.borrow();
            state.editing != 0 && state.editing_side == side
        };
        if editing {
            self.stop_editing();
        }
        self.drop_recording(side);
        self.home(|home| {
            let text = if side { home.get_thread_draft() } else { home.get_draft() };
            self.state.borrow_mut().draft(side).text = text.into();
        });
    }

    fn open_thread(&self, root: i64) {
        if self.state.borrow().thread == root {
            return;
        }
        self.close_thread();
        let draft = {
            let mut state = self.state.borrow_mut();
            state.aside.messages = find(&state.main.messages, root).cloned().into_iter().collect();
            state.thread = root;
            state.draft(true).text.clone()
        };
        self.show_text(true, &draft);
        self.paint();
        self.load(true);
    }

    fn close_thread(&self) {
        if self.state.borrow().thread == 0 {
            return;
        }
        self.keep_draft(true);
        {
            let mut state = self.state.borrow_mut();
            state.thread = 0;
            state.aside = Talk::default();
        }
        self.home(|home| home.set_side(false));
        self.paint();
    }

    fn page_path(&self, side: bool, rest: &str) -> String {
        let (channel, thread) = self.state.borrow().key(side);
        let thread = if side { format!("thread={thread}&") } else { String::new() };
        format!("/api/channels/{channel}/messages?{thread}{rest}")
    }

    /// Marca o começo de um pedido que troca a conversa. Serve para saber, na volta, se ele ainda vale.
    fn asking(&self, side: bool) -> ((i64, i64), u64) {
        let mut state = self.state.borrow_mut();
        state.asks += 1;
        let (key, asked) = (state.key(side), state.asks);
        state.talk_mut(side).asked = asked;
        (key, asked)
    }

    fn still(&self, side: bool, asked: ((i64, i64), u64)) -> bool {
        let state = self.state.borrow();
        (state.key(side), state.talk(side).asked) == asked
    }

    /// Fim da conversa.
    fn load(&self, side: bool) {
        let (this, asked, path) = (self.clone(), self.asking(side), self.page_path(side, ""));
        self.state.borrow_mut().talk_mut(side).missed = 0;
        self.spawn(async move {
            let reply = this.call(Method::GET, path, Value::Null).await;
            if !this.still(side, asked) {
                return;
            }
            match reply {
                Ok(page) => {
                    let mut state = this.state.borrow_mut();
                    // shortcut: ao reconectar, o histórico recomeça da última página; rever se incomodar quem lê mensagens antigas.
                    let newest = list(&page, "messages").last().map_or(0, id);
                    state.talk_mut(side).messages.retain(|message| id(message) > newest);
                    state.merge(side, &page);
                    let talk = state.talk_mut(side);
                    talk.more = page["more"] == true;
                    talk.newer = talk.missed > talk.last();
                }
                Err(message) => this.warn(side, &message),
            }
            this.paint();
            this.read_if_at_end();
        });
    }

    fn turn_page(&self, side: bool, newer: bool) {
        let (key, asked, rest) = {
            let state = self.state.borrow();
            let talk = state.talk(side);
            let rest = if newer { format!("after={}", talk.last()) } else { format!("before={}", talk.first()) };
            (state.key(side), talk.asked, rest)
        };
        let (this, path) = (self.clone(), self.page_path(side, &rest));
        self.spawn(async move {
            let reply = this.call(Method::GET, path, Value::Null).await;
            if !this.still(side, (key, asked)) {
                return;
            }
            match reply {
                Ok(page) => {
                    let mut state = this.state.borrow_mut();
                    state.merge(side, &page);
                    let talk = state.talk_mut(side);
                    if newer {
                        talk.newer = page["more"] == true || talk.missed > talk.last();
                    } else {
                        talk.more = page["more"] == true;
                    }
                }
                Err(message) => this.warn(side, &message),
            }
            this.paint();
            this.read_if_at_end();
        });
    }

    /// Vai até uma mensagem, que pode estar longe do que já foi carregado.
    fn show(&self, side: bool, message: i64) {
        if find(&self.state.borrow().talk(side).messages, message).is_some() {
            self.mark(message);
            return;
        }
        let (this, asked) = (self.clone(), self.asking(side));
        let before = self.page_path(side, &format!("before={}", message + 1));
        let after = self.page_path(side, &format!("after={message}"));
        self.spawn(async move {
            let older = this.call(Method::GET, before, Value::Null).await;
            let newer = this.call(Method::GET, after, Value::Null).await;
            if !this.still(side, asked) {
                return;
            }
            let (older, newer) = match (older, newer) {
                (Ok(older), Ok(newer)) => (older, newer),
                (Err(problem), _) | (_, Err(problem)) => return this.tell(&problem),
            };
            if list(&older, "messages").last().map_or(0, id) != message {
                this.tell("Essa mensagem foi apagada.");
                // Quem acabou de abrir o canal ainda não tem nada na tela.
                if !this.state.borrow().talk(side).loaded {
                    this.load(side);
                }
                return;
            }
            {
                let mut state = this.state.borrow_mut();
                state.talk_mut(side).messages.clear();
                state.merge(side, &older);
                state.merge(side, &newer);
                let talk = state.talk_mut(side);
                talk.more = older["more"] == true;
                talk.newer = newer["more"] == true || talk.missed > talk.last();
            }
            this.mark(message);
        });
    }

    fn mark(&self, message: i64) {
        self.state.borrow_mut().marked = message;
        self.paint();
        let this = self.clone();
        Timer::single_shot(Duration::from_secs(3), move || {
            if this.state.borrow().marked == message {
                this.state.borrow_mut().marked = 0;
                this.paint();
            }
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
        let mut hidden = false;
        self.home(|home| hidden = home.get_chat_hidden());
        if !self.awake.get() || hidden {
            return;
        }
        let (channel, last) = {
            let mut state = self.state.borrow_mut();
            let last = state.main.last();
            if !state.main.loaded || state.main.newer || last <= state.read {
                return;
            }
            state.read = last;
            let channel = state.channel;
            state.seen(channel);
            (channel, last)
        };
        self.paint();
        self.tell_read(channel, json!({ "messageId": last }));
    }

    fn write(&self, side: bool) {
        self.warn(side, "");
        let mut empty = true;
        self.home(|home| empty = home.get_draft().trim().is_empty());
        let channel = {
            let mut state = self.state.borrow_mut();
            let recent = state.typed.is_some_and(|at| at.elapsed() < TYPING - Duration::from_secs(2));
            // Quem está no canal não vê o tópico; avisar ali confundiria.
            if side || empty || recent || state.editing != 0 {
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

    fn send(&self, side: bool, body: &str) -> bool {
        let body = body.trim();
        let length = body.chars().count();
        if length > MAX_MESSAGE {
            self.warn(side, &format!("A mensagem tem {length} caracteres e o limite é {MAX_MESSAGE}. Divida em duas."));
            return false;
        }
        let (editing, has_files) = {
            let state = self.state.borrow();
            let editing = if state.editing_side == side { state.editing } else { 0 };
            (editing, state.message(editing).is_some_and(|message| !list(message, "files").is_empty()))
        };
        if editing != 0 {
            if body.is_empty() && !has_files {
                self.ask("message", editing);
                return false;
            }
            let (this, body) = (self.clone(), json!({ "body": body }));
            self.spawn(async move {
                match this.call(Method::PATCH, format!("/api/messages/{editing}"), body).await {
                    Ok(reply) => {
                        this.state.borrow_mut().swap(&reply["message"]);
                        this.stop_editing();
                    }
                    Err(message) => this.warn(side, &message),
                }
            });
            return false;
        }
        let nonce = new_nonce();
        let behind = {
            let mut state = self.state.borrow_mut();
            let (channel, thread) = state.key(side);
            let author = find(list(&state.detail, "members"), state.me).map(|me| text(me, "display_name").to_owned()).unwrap_or_default();
            let me = state.me;
            let draft = state.draft(side);
            if body.is_empty() && draft.files.is_empty() {
                return false;
            }
            let (files, reply) = (take(&mut draft.files), take(&mut draft.reply));
            let rows: Vec<Value> = files.iter().map(|file| json!({ "id": "", "name": file.name, "size": file.size })).collect();
            state.pending.push(json!({
                "id": 0, "nonce": nonce, "channel_id": channel, "thread_id": thread, "author_id": me, "author_name": author,
                "body": body, "created_at": Local::now().timestamp_millis(), "state": 1, "files": rows, "reply": reply,
            }));
            state.outbox.insert(nonce.clone(), files);
            state.typed = None;
            state.talk(side).newer
        };
        self.paint();
        self.deliver(nonce);
        if behind {
            self.load(side);
        }
        true
    }

    fn deliver(&self, nonce: String) {
        let this = self.clone();
        self.spawn(async move {
            let waiting = |state: &State| state.pending.iter().position(|message| text(message, "nonce") == nonce);
            let message = {
                let state = this.state.borrow();
                let Some(at) = waiting(&state) else { return };
                state.pending[at].clone()
            };
            match this.post(&message, &nonce).await {
                Ok(reply) => this.state.borrow_mut().upsert(&reply["message"]),
                Err(problem) => {
                    let mut state = this.state.borrow_mut();
                    if let Some(at) = waiting(&state) {
                        state.pending[at]["state"] = 2.into();
                    }
                    drop(state);
                    this.warn(int(&message, "thread_id") != 0, &problem);
                }
            }
            this.paint();
        });
    }

    /// Envia os arquivos um a um e depois a mensagem. Numa nova tentativa, os que já subiram não vão de novo.
    async fn post(&self, message: &Value, nonce: &str) -> Result<Value, String> {
        let channel = int(message, "channel_id");
        let files = self.state.borrow().outbox.get(nonce).cloned().unwrap_or_default();
        let mut sent = Vec::new();
        for (index, file) in files.into_iter().enumerate() {
            let mut uploaded = text(&message["files"][index], "id").to_owned();
            if uploaded.is_empty() {
                let path = format!("/api/channels/{channel}/files?{}", query(&[("name", file.name.clone())]));
                uploaded = self.run(upload(self.api.clone(), path, file)).await?;
                let mut state = self.state.borrow_mut();
                if let Some(waiting) = state.pending.iter_mut().find(|waiting| text(waiting, "nonce") == nonce) {
                    waiting["files"][index]["id"] = uploaded.as_str().into();
                }
            }
            sent.push(uploaded);
        }
        let thread = Some(int(message, "thread_id")).filter(|thread| *thread != 0);
        let body = json!({ "body": message["body"], "nonce": nonce, "files": sent, "replyTo": message["reply"]["id"], "thread": thread });
        self.call(Method::POST, format!("/api/channels/{channel}/messages"), body).await
    }

    /// 0 desiste de responder.
    fn reply(&self, side: bool, message: i64) {
        {
            let mut state = self.state.borrow_mut();
            let reply = state.message(message).cloned().unwrap_or_default();
            state.draft(side).reply = reply;
        }
        self.paint();
    }

    fn retry(&self, nonce: &str) {
        let mut side = false;
        if let Some(message) = self.state.borrow_mut().pending.iter_mut().find(|message| text(message, "nonce") == nonce) {
            message["state"] = 1.into();
            side = int(message, "thread_id") != 0;
        }
        self.warn(side, "");
        self.paint();
        self.deliver(nonce.to_owned());
    }

    fn edit(&self, side: bool, message: i64) {
        self.stop_editing();
        self.keep_draft(side);
        let body = {
            let mut state = self.state.borrow_mut();
            let Some(body) = state.message(message).map(|message| text(message, "body").to_owned()) else { return };
            state.editing = message;
            state.editing_side = side;
            body
        };
        self.show_text(side, &body);
        self.paint();
    }

    fn edit_last(&self, side: bool) {
        let last = {
            let state = self.state.borrow();
            let mine = |message: &&Value| int(message, "author_id") == state.me && message["poll"].is_null() && int(message, "forwarded") == 0;
            state.talk(side).messages.iter().rev().find(mine).map_or(0, id)
        };
        if last != 0 {
            self.edit(side, last);
        }
    }

    fn stop_editing(&self) {
        let (side, draft) = {
            let mut state = self.state.borrow_mut();
            if state.editing == 0 {
                return;
            }
            state.editing = 0;
            let side = state.editing_side;
            (side, state.draft(side).text.clone())
        };
        self.show_text(side, &draft);
        self.warn(side, "");
        self.paint();
    }

    /// Reação ou voto: a resposta traz a mensagem como ficou.
    fn change(&self, method: Method, path: String, body: Value) {
        let this = self.clone();
        self.spawn(async move {
            match this.call(method, path, body).await {
                Ok(reply) => this.state.borrow_mut().swap(&reply["message"]),
                Err(message) => this.tell(&message),
            }
            this.paint();
        });
    }

    fn react(&self, message: i64, emoji: &str) {
        let mine = {
            let state = self.state.borrow();
            let Some(row) = state.message(message) else { return };
            list(row, "reactions").iter().any(|reaction| text(reaction, "emoji") == emoji && holds(&reaction["users"], state.me))
        };
        if !mine {
            self.used(emoji);
        }
        let method = if mine { Method::DELETE } else { Method::PUT };
        self.change(method, format!("/api/messages/{message}/reactions"), json!({ "emoji": emoji }));
    }

    fn vote(&self, message: i64, option: i64) {
        let votes = {
            let state = self.state.borrow();
            let Some(row) = state.message(message) else { return };
            let options = list(&row["poll"], "options").iter();
            let mut votes: Vec<i64> = options.filter(|option| holds(&option["users"], state.me)).map(id).collect();
            let had = votes.contains(&option);
            if row["poll"]["multiple"] == true {
                votes.retain(|voted| *voted != option);
            } else {
                votes.clear();
            }
            if !had {
                votes.push(option);
            }
            votes
        };
        self.change(Method::PUT, format!("/api/messages/{message}/vote"), json!({ "options": votes }));
    }

    // Arquivos

    fn add_file(&self, side: bool, file: Result<Attachment, String>) {
        let problem = file.and_then(|file| {
            let mut state = self.state.borrow_mut();
            let files = &mut state.draft(side).files;
            if files.len() >= MAX_FILES {
                return Err(format!("Uma mensagem leva até {MAX_FILES} arquivos."));
            }
            files.push(file);
            Ok(())
        });
        self.warn(side, &problem.err().unwrap_or_default());
        self.paint();
    }

    pub fn add_paths(&self, side: bool, paths: &[impl AsRef<Path>]) {
        for path in paths {
            let file = Attachment::open(path.as_ref());
            let stop = file.is_err();
            self.add_file(side, file);
            // O aviso do que não entrou fica na tela.
            if stop {
                return;
            }
        }
    }

    fn attach(&self, side: bool) {
        let Some(app) = self.window.upgrade() else { return };
        let dialog = app.window().with_winit_window(|window| rfd::AsyncFileDialog::new().set_parent(window));
        let choice = dialog.unwrap_or_else(rfd::AsyncFileDialog::new).set_title("Anexar arquivos").pick_files();
        let this = self.clone();
        self.spawn(async move {
            let files = choice.await.unwrap_or_default();
            this.add_paths(side, &files.iter().map(|file| file.path()).collect::<Vec<_>>());
        });
    }

    fn dropped(&self, path: &Path) {
        let mut side = false;
        let mut covered = true;
        self.home(|home| {
            home.set_dropping(false);
            side = home.get_side();
            covered = home.get_covered() || home.get_chat_hidden();
        });
        let (may_send, thread) = {
            let state = self.state.borrow();
            (state.may_send(), state.thread != 0)
        };
        if may_send && !covered {
            self.add_paths(side && thread, &[path]);
        }
    }

    /// Arquivos copiados e capturas de tela viram anexo. Texto fica com o campo.
    fn paste(&self, side: bool) -> bool {
        let Ok(mut clipboard) = arboard::Clipboard::new() else { return false };
        if let Ok(paths) = clipboard.get().file_list()
            && !paths.is_empty()
        {
            self.add_paths(side, &paths);
            return true;
        }
        if clipboard.get_text().is_ok_and(|text| !text.is_empty()) {
            return false;
        }
        let Ok(image) = clipboard.get_image() else { return false };
        let this = self.clone();
        self.spawn(async move {
            let (width, height, pixels) = (image.width, image.height, image.bytes.into_owned());
            let work = heavy(move || files::from_pixels(width, height, pixels));
            let data = this.run(async move { work.await?.ok_or("Não foi possível colar a imagem.".into()) }).await;
            this.add_file(side, data.and_then(Attachment::pasted));
        });
        true
    }

    fn open_picture(&self, file: &str, name: &str) {
        let small = {
            let mut state = self.state.borrow_mut();
            state.shown = (file.into(), name.into());
            state.pictures.get(file).cloned().flatten().unwrap_or_default()
        };
        self.home(|home| {
            home.set_picture(small);
            home.set_picture_name(name.into());
            home.set_panel(Panel::Picture);
        });
        let (this, api, file) = (self.clone(), self.api.clone(), file.to_owned());
        self.spawn(async move {
            let path = format!("/api/files/{file}");
            let picture = this.run(async move {
                let data = api.download(&path).await?;
                let open = move || files::picture(&data, files::LARGE).map(|picture| (picture, files::moves(&data).then_some(data)));
                heavy(open).await?.ok_or("Não foi possível abrir a foto.".into())
            });
            let picture = picture.await;
            // A pessoa pode ter fechado ou aberto outra.
            if this.state.borrow().shown.0 != file {
                return;
            }
            match picture {
                Ok((picture, moving)) => {
                    this.home(|home| home.set_picture(Image::from_rgba8(picture)));
                    if let Some(data) = moving {
                        this.play_opened(&file, data);
                    }
                }
                Err(message) => this.tell(&message),
            }
        });
    }

    fn save_file(&self, file: &str, name: &str) {
        self.tell(&format!("Baixando {name}…"));
        let (this, api) = (self.clone(), self.api.clone());
        let (path, name) = (format!("/api/files/{file}"), name.to_owned());
        self.spawn(async move {
            let saved = this.run(async move {
                let data = api.download(&path).await?;
                let saved = heavy(move || files::save(&name, &data)).await?;
                saved.map_err(|_| "Não foi possível salvar em Downloads. Veja se há espaço no disco.".into())
            });
            match saved.await {
                Ok(name) => this.tell(&format!("{name} foi salvo em Downloads.")),
                Err(message) => this.tell(&message),
            }
        });
    }

    /// Busca as fotos reduzidas das mensagens que estão na tela.
    fn fetch_pictures(&self) {
        if self.has("no-photos") {
            return;
        }
        let missing: Vec<String> = {
            let mut state = self.state.borrow_mut();
            let State { main, aside, pictures, gifs, .. } = &mut *state;
            let files = main.messages.iter().chain(&aside.messages).flat_map(|message| list(message, "files")).chain(gifs.iter());
            let photos = files.filter(|file| file["preview"] == true).map(|file| text(file, "id"));
            let missing = photos.filter(|file| !pictures.contains_key(*file)).map(str::to_owned).collect::<HashSet<_>>();
            missing.iter().for_each(|file| drop(pictures.insert(file.clone(), None)));
            missing.into_iter().collect()
        };
        for file in missing {
            let (this, api) = (self.clone(), self.api.clone());
            self.spawn(async move {
                let path = format!("/api/files/{file}/preview");
                let picture = this.run(async move {
                    let data = api.download(&path).await?;
                    heavy(move || files::picture(&data, files::SMALL)).await
                });
                // Sem a foto reduzida, fica o nome do arquivo, que ainda abre a original.
                let Ok(Some(picture)) = picture.await else { return };
                if let Some(place) = this.state.borrow_mut().pictures.get_mut(&file) {
                    *place = Some(Image::from_rgba8(picture));
                }
                this.paint();
            });
        }
    }

    // Enquete e busca

    fn create_poll(&self, question: &str, multiple: bool) {
        let (channel, body) = {
            let state = self.state.borrow();
            let options: Vec<&str> = state.poll.iter().map(|option| option.trim()).filter(|option| !option.is_empty()).collect();
            let poll = json!({ "options": options, "multiple": multiple });
            (state.channel, json!({ "body": question, "nonce": new_nonce(), "poll": poll }))
        };
        self.act(Method::POST, format!("/api/channels/{channel}/messages"), body, |this, reply| {
            this.close_panel();
            this.state.borrow_mut().upsert(&reply["message"]);
            if this.state.borrow().main.newer {
                this.load(false);
            }
        });
    }

    fn search(&self, words: &str, person: i32, channel: i32, only_files: bool) {
        {
            let mut state = self.state.borrow_mut();
            let mut pairs = vec![("q", words.to_owned())];
            let place = |index: i32| usize::try_from(index - 1).ok();
            if let Some(person) = place(person).and_then(|index| list(&state.detail, "members").get(index)) {
                pairs.push(("from", id(person).to_string()));
            }
            if let Some(channel) = place(channel).and_then(|index| list(&state.detail, "channels").get(index)) {
                pairs.push(("channel", id(channel).to_string()));
            }
            if only_files {
                pairs.push(("has", "file".into()));
            }
            state.query = query(&pairs);
            state.results.clear();
            state.results_more = false;
        }
        self.home(|home| home.set_search_note(Default::default()));
        self.more_results();
    }

    fn more_results(&self) {
        let rest = {
            let state = self.state.borrow();
            let before = state.results.last().map(|last| format!("&before={}", id(last))).unwrap_or_default();
            format!("/search?{}{before}", state.query)
        };
        self.act(Method::GET, self.space_path(&rest), Value::Null, |this, reply| {
            let mut state = this.state.borrow_mut();
            state.results.extend_from_slice(list(&reply, "messages"));
            state.results_more = reply["more"] == true;
            let none = state.results.is_empty();
            drop(state);
            this.home(|home| home.set_search_note(if none { "Nenhuma mensagem encontrada." } else { "" }.into()));
        });
    }

    /// As fixadas usam a mesma lista da busca.
    fn load_pins(&self) {
        let channel = self.state.borrow().channel;
        self.act(Method::GET, format!("/api/channels/{channel}/pins"), Value::Null, |this, reply| {
            let none = list(&reply, "messages").is_empty();
            this.state.borrow_mut().results = list(&reply, "messages").to_vec();
            this.home(|home| home.set_search_note(if none { "Nada fixado neste canal ainda." } else { "" }.into()));
        });
    }

    fn open_result(&self, index: usize) {
        let Some(found) = self.state.borrow().results.get(index).cloned() else { return };
        self.close_panel();
        let (direct, space) = (self.state.borrow().direct, self.state.borrow().space);
        self.go_to_message((direct, space, int(&found, "channel_id")), int(&found, "thread_id"), id(&found));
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
        let this = self.clone();
        self.work(async move { this.call(method, path, body).await }, done);
    }

    fn work(&self, work: impl Future<Output = Result<Value, String>> + 'static, done: impl FnOnce(&Self, Value) + 'static) {
        self.home(|home| {
            home.set_busy(true);
            home.set_error(Default::default());
        });
        let this = self.clone();
        self.spawn(async move {
            let reply = work.await;
            this.home(|home| home.set_busy(false));
            match reply {
                Ok(reply) => done(&this, reply),
                Err(message) => {
                    let mut panel = Panel::None;
                    this.home(|home| {
                        panel = home.get_panel();
                        home.set_error(message.as_str().into());
                    });
                    // Pedido feito por um menu, sem painel onde mostrar o erro.
                    if panel == Panel::None {
                        this.tell(&message);
                    }
                }
            }
            this.paint();
        });
    }

    fn open_panel(&self, panel: Panel, target: i64) {
        // Um painel aberto a partir de outro continua mostrando a conversa atrás.
        let mut covered = false;
        self.home(|home| covered = home.get_covered());
        if !covered {
            self.freeze();
        }
        {
            let mut state = self.state.borrow_mut();
            state.target = target;
            state.overrides.clear();
            state.rule_target = list(&state.detail, "roles").len().saturating_sub(1);
            state.role = list(&state.detail, "roles").first().map_or(0, id);
            state.role_draft = None;
            state.picked.clear();
            state.poll = vec![String::new(); 2];
            state.results.clear();
            state.results_more = false;
            state.ledger.clear();
            state.ledger_loaded = false;
            state.ledger_more = false;
        }
        self.forget_passwords();
        self.lists.poll.set_vec(vec![SharedString::default(); 2]);
        self.lists.results.set_vec(Vec::new());
        self.home(|home| {
            home.set_error(Default::default());
            home.set_invite_code(Default::default());
            home.set_friend_name(Default::default());
            home.set_search_note(Default::default());
            home.set_choosing_shortcut(-1);
            home.set_join_code(Default::default());
            home.set_later_day("hoje".into());
            home.set_presets(ModelRc::new(later::presets(Local::now()).iter().map(|(label, _)| SharedString::from(*label)).collect::<VecModel<_>>()));
            home.set_later_hour(Default::default());
            home.set_results_more(false);
            // As listas do painel precisam estar prontas antes de ele aparecer.
            self.paint_panel(home, panel);
            home.set_panel(panel);
        });
        self.fetch_faces();
        if panel == Panel::Channel && self.state.borrow().space_perm(MANAGE_ROLES) {
            self.load_rules();
        }
        if panel == Panel::Voice {
            self.load_gadgets();
        }
        if panel == Panel::Pins {
            self.load_pins();
        }
        if panel == Panel::Forward {
            self.load_places();
        }
        if panel == Panel::Account {
            self.load_sessions();
        }
        if panel == Panel::Inbox {
            self.load_inbox();
        }
        self.open_ledger(panel);
    }

    fn close_panel(&self) {
        self.home(|home| {
            home.set_panel(Panel::None);
            home.set_error(Default::default());
            home.set_picture(Default::default());
            home.set_watched(Default::default());
        });
        self.stop_watching();
        self.state.borrow_mut().shown = Default::default();
        self.drive();
    }

    /// Fecha o painel. A confirmação sobre uma pessoa volta para o painel de onde veio.
    fn step_back(&self) {
        let mut open = Panel::None;
        self.home(|home| open = home.get_panel());
        let (what, target) = {
            let state = self.state.borrow();
            (state.ask.0.clone(), state.target)
        };
        match (open, what.as_str()) {
            (Panel::Confirm, "unfriend" | "block" | "expel" | "ban") => self.open_panel(Panel::Person, target),
            (Panel::Confirm, "kick") => self.open_panel(Panel::Group, target),
            (Panel::Confirm, "bot") => self.open_panel(Panel::Bots, 0),
            _ => self.close_panel(),
        }
    }

    fn ask_friend(&self, username: &str) {
        let name = username.trim().to_lowercase();
        self.act(Method::POST, "/api/friends".into(), json!({ "username": username }), move |this, reply| {
            this.home(|home| home.set_friend_name(Default::default()));
            let accepted = reply["accepted"] == true;
            this.tell(&if accepted { format!("Você e {name} agora são amigos.") } else { format!("Pedido enviado para {name}.") });
        });
    }

    fn with_person(&self, what: &str, person: i64) {
        let (method, path) = match what {
            "talk" => return self.talk_to(json!({ "userIds": [person] })),
            "call" => return self.call_person(person),
            "befriend" => {
                let username = self.state.borrow().person(person).map(|person| text(person, "username").to_owned());
                return self.ask_friend(&username.unwrap_or_default());
            }
            "accept" => (Method::PUT, format!("/api/friends/{person}")),
            "unblock" => (Method::DELETE, format!("/api/blocks/{person}")),
            _ => (Method::DELETE, format!("/api/friends/{person}")),
        };
        self.act(method, path, Value::Null, |_, _| {});
    }

    /// Abre a conversa a dois, ou cria o grupo.
    fn talk_to(&self, body: Value) {
        self.act(Method::POST, "/api/direct".into(), body, |this, reply| {
            this.close_panel();
            this.open_direct(id(&reply));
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
            Panel::Person => state.person(state.target).is_none(),
            Panel::Group => find(&state.directs, state.target).is_none(),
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
            Panel::Group => (format!("/api/direct/{target}"), json!({ "name": name })),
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
            let person = state.person(target).map(|person| text(person, "display_name").to_owned()).unwrap_or_default();
            let (target, texts) = match what {
                "unfriend" => (target, (
                    "Desfazer amizade".into(),
                    format!("{person} sai da sua lista de amigos. A conversa de vocês continua aberta."),
                    "Desfazer amizade",
                )),
                "block" => (target, (
                    format!("Bloquear {person}"),
                    "Vocês deixam de ser amigos, e nenhum dos dois consegue escrever na conversa a dois.".into(),
                    "Bloquear",
                )),
                "kick" => (target, (format!("Tirar {person} do grupo"), "Essa pessoa deixa de ver a conversa.".into(), "Tirar do grupo")),
                "expel" => (target, (format!("Expulsar {person}"), format!("{person} sai do servidor e só volta com um convite novo."), "Expulsar")),
                "ban" => (target, (
                    format!("Banir {person}"),
                    format!("{person} sai do servidor e não consegue voltar, nem com convite."),
                    "Banir",
                )),
                "bot" => {
                    let name = find(&state.ledger, target).map_or("", |bot| text(bot, "display_name"));
                    let line = "As mensagens antigas ficam. A chave ou o endereço para de funcionar na hora.";
                    (target, (format!("Apagar {name}"), line.into(), "Apagar"))
                }
                "leave-group" => {
                    let alone = find(&state.directs, target).is_some_and(|group| list(group, "members").len() == 1);
                    let line = if alone {
                        "Só resta você. Ao sair, as mensagens do grupo são apagadas. Não dá para recuperar."
                    } else {
                        "Você deixa de ver a conversa. Para voltar, um amigo que está no grupo precisa adicionar você."
                    };
                    (target, ("Sair do grupo".into(), line.into(), "Sair do grupo"))
                }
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
                    let Some(heir) = usize::try_from(target - 1).ok().and_then(|index| state.heirs().nth(index)) else { return };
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
            home.set_confirm_asks(what == "ban");
            home.set_confirm_note(Default::default());
            home.set_panel(Panel::Confirm);
        });
    }

    fn confirm(&self) {
        let ((what, target), group, me) = {
            let state = self.state.borrow();
            (state.ask.clone(), state.target, state.me)
        };
        let (method, path, body) = match what.as_str() {
            "unfriend" => (Method::DELETE, format!("/api/friends/{target}"), Value::Null),
            "block" => (Method::PUT, format!("/api/blocks/{target}"), Value::Null),
            "kick" => (Method::DELETE, format!("/api/direct/{group}/members/{target}"), Value::Null),
            "expel" => (Method::DELETE, self.space_path(&format!("/members/{target}")), Value::Null),
            "ban" => {
                let mut reason = SharedString::default();
                self.home(|home| reason = home.get_confirm_note());
                (Method::PUT, self.space_path(&format!("/bans/{target}")), json!({ "reason": reason.as_str() }))
            }
            "bot" => (Method::DELETE, self.space_path(&format!("/bots/{target}")), Value::Null),
            "leave-group" => (Method::DELETE, format!("/api/direct/{target}/members/{me}"), Value::Null),
            "message" => (Method::DELETE, format!("/api/messages/{target}"), Value::Null),
            "channel" => (Method::DELETE, format!("/api/channels/{target}"), Value::Null),
            "category" => (Method::DELETE, format!("/api/categories/{target}"), Value::Null),
            "role" => (Method::DELETE, format!("/api/roles/{target}"), Value::Null),
            "space" => (Method::DELETE, self.space_path(""), Value::Null),
            "leave" => (Method::POST, self.space_path("/leave"), json!({})),
            _ => (Method::POST, self.space_path("/transfer"), json!({ "userId": target })),
        };
        // Quem foi expulso ou banido não tem mais painel para onde voltar.
        self.act(method, path, body, move |this, _| if ["expel", "ban"].contains(&what.as_str()) { this.close_panel() } else { this.step_back() });
    }

    // Tela

    fn paint(&self) {
        self.home(|home| {
            let mut state = self.state.borrow_mut();
            state.typing.retain(|_, (_, since)| since.elapsed() < TYPING);
            let place = (state.direct, state.space, state.channel);
            state.trail.pass(place);
            let state = &*state;
            let spaces = state.spaces.iter().map(|space| SpaceItem {
                id: id(space) as i32,
                name: text(space, "name").into(),
                unread: space["unread"] == true && id(space) != state.space,
                mentions: if id(space) == state.space && !state.detail.is_null() { state.mentions() } else { int(space, "mentions") } as i32,
            });
            view::sync(&self.lists.spaces, spaces.collect());
            let speaking = state.call.as_ref().map(|call| call.speaking.clone()).unwrap_or_default();
            view::sync(&self.lists.channels, if state.direct { Vec::new() } else { view::channels(&state.detail, &state.calls, &speaking) });
            view::sync(&self.lists.directs, view::directs(&state.directs, state.me, &state.calls));
            let news = |rows: &[Value]| rows.iter().any(|row| row["unread"] == true && id(row) != state.space);
            let requests = list(&state.people, "incoming").len();
            home.set_direct(state.direct);
            home.set_direct_unread(news(&state.directs));
            home.set_requests(requests as i32);
            home.set_inbox_news(news(&state.spaces) || news(&state.directs) || list(&state.detail, "channels").iter().any(|row| row["unread"] == true));
            home.set_elsewhere(news(&state.spaces) || !state.direct && (requests > 0 || news(&state.directs)));
            let members = view::members(&state.detail, &state.online);
            let alone = state.direct && find(&state.directs, state.space).is_some_and(|direct| direct["group"] != true);
            let peer = members.iter().find(|member| alone && i64::from(member.id) != state.me).cloned();
            home.set_with_peer(peer.is_some());
            home.set_peer(peer.unwrap_or_default());
            if let Some(person) = find(list(&state.detail, "members"), home.get_peer().id.into()) {
                home.set_peer_card(view::card(person, &Value::Null, state.online.contains(&id(person))));
            }
            home.set_may_go_back(state.trail.has(-1));
            home.set_may_go_on(state.trail.has(1));
            view::sync(&self.lists.members, members);
            self.paint_picker(state);
            let ignored = self.settings.borrow().marks.get("ignored").cloned().unwrap_or_default();
            let scene = Scene {
                detail: &state.detail,
                me: state.me,
                perms: state.channel_perms(),
                may_send: state.may_send(),
                pictures: &state.pictures,
                today: Local::now(),
                revealed: &state.revealed,
                ignored: &ignored,
            };
            for (side, messages, files) in [(false, &self.lists.messages, &self.lists.files), (true, &self.lists.aside, &self.lists.aside_files)] {
                let key = state.key(side);
                let here = |message: &&Value| !(side && key.1 == 0) && (int(message, "channel_id"), int(message, "thread_id")) == key;
                let rows = state.talk(side).messages.iter().chain(state.pending.iter().filter(here));
                view::sync_messages(messages, view::messages(rows, &scene));
                let waiting = state.drafts.get(&key).filter(|_| !(side && key.1 == 0)).map_or(&[] as &[Attachment], |draft| draft.files.as_slice());
                let items = waiting.iter().map(|file| AttachItem { name: file.name.as_str().into(), note: files::size_label(file.size).into() });
                view::sync(files, items.collect());
            }
            let reply = |side: bool| state.drafts.get(&state.key(side)).map_or("", |draft| text(&draft.reply, "author_name"));
            home.set_reply_name(reply(false).into());
            home.set_thread_reply_name(reply(true).into());
            view::sync(&self.lists.results, state.results.iter().map(|row| view::result(row, &state.detail)).collect());
            home.set_results_more(state.results_more);

            let channel = state.channel_row(state.channel).unwrap_or(&Value::Null);
            home.set_space(state.space as i32);
            home.set_space_name(text(&state.detail["space"], "name").into());
            home.set_space_ready(!state.detail.is_null());
            home.set_owner(state.owner());
            home.set_may_invite(state.space_perm(INVITE));
            home.set_may_channels(state.space_perm(MANAGE_CHANNELS));
            home.set_may_roles(state.space_perm(MANAGE_ROLES));
            home.set_may_admin(state.space_perm(ADMIN));
            home.set_may_bans(state.space_perm(BAN));
            home.set_quiet(state.level(state.channel) == "none");
            home.set_channel(id(channel) as i32);
            home.set_channel_name(text(channel, "name").into());
            home.set_channel_kind(text(channel, "kind").into());
            home.set_chat_news(home.get_chat_hidden() && state.row(state.channel).is_some_and(|row| row["unread"] == true));
            home.set_may_send(state.may_send());
            home.set_silence(state.silence().into());
            home.set_loaded(match (state.space, state.direct) {
                (0, true) => state.circle_loaded,
                (0, false) => state.spaces_loaded,
                _ => state.main.loaded,
            });
            home.set_more(state.main.more);
            home.set_newer(state.main.newer);
            home.set_marked(state.marked as i32);
            home.set_thread(state.thread as i32);
            home.set_thread_loaded(state.aside.loaded);
            home.set_thread_more(state.aside.more);
            home.set_thread_newer(state.aside.newer);
            home.set_editing(state.editing as i32);
            home.set_editing_side(state.editing_side);
            let mut typing: Vec<_> = state.typing.values().collect();
            typing.sort_by_key(|(_, since)| *since);
            home.set_typing(view::typing_line(&typing.into_iter().map(|(name, _)| name.clone()).collect::<Vec<_>>()).into());
        });
        self.paint_call();
        self.home(|home| self.paint_panel(home, home.get_panel()));
        self.ready_overlay();
        self.paint_overlay();
        self.fetch_pictures();
        self.fetch_faces();
        self.drive();
        self.count_news();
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
                let every: Vec<Value> = first.as_array().into_iter().flatten().chain(state.heirs()).cloned().collect();
                home.set_people(names(&every, "display_name"));
            }
            Panel::Search => {
                home.set_search_people(names_after("Qualquer pessoa", list(&detail, "members").iter().map(|member| text(member, "display_name"))));
                home.set_search_channels(names_after("Todos os canais", list(&detail, "channels").iter().map(|channel| text(channel, "name"))));
            }
            Panel::Friends => view::sync(&self.lists.persons, view::friends(&state.people, &state.online)),
            Panel::Person => {
                let person = state.person(state.target).unwrap_or(&Value::Null);
                home.set_person_card(view::card(person, &state.detail, state.online.contains(&state.target)));
                home.set_target_name(text(person, "display_name").into());
                home.set_target_detail(view::handle(person).into());
                home.set_target_status(text(person, "status_text").into());
                home.set_target_bio(text(person, "bio").into());
                home.set_target_presence(view::presence(person, state.online.contains(&state.target)));
                home.set_target_roles(view::roles(&state.detail, state.target).into());
                home.set_note(self.settings.borrow().notes.get(&state.target).map_or("", String::as_str).into());
                home.set_target_tie(state.tie(state.target).into());
                self.paint_moderation(home, panel, &state);
            }
            Panel::NewGroup => {
                let friends = list(&state.people, "friends").iter().map(|friend| CheckItem {
                    id: id(friend) as i32,
                    label: text(friend, "display_name").into(),
                    on: state.picked.contains(&id(friend)),
                });
                view::sync(&self.lists.picks, friends.collect());
                home.set_may_group(state.picked.len() > 1);
            }
            Panel::Group => {
                let group = find(&state.directs, state.target).unwrap_or(&Value::Null);
                home.set_target_name(text(group, "name").into());
                home.set_outside(names_after("Escolha uma pessoa", state.outside().map(|friend| text(friend, "display_name"))));
                view::sync(&self.lists.persons, view::group(group, state.me, &state.online));
            }
            Panel::Alerts => self.paint_alerts(home, &state),
            Panel::Note => {
                home.set_target_name(state.person(state.target).map_or("", |person| text(person, "display_name")).into());
                home.set_note(self.settings.borrow().notes.get(&state.target).map_or("", String::as_str).into());
            }
            Panel::Forward => self.paint_forward(home, &mut state),
            Panel::Inbox => self.paint_inbox(home, &state),
            Panel::Later => {
                let named = view::named(&state.detail);
                let body = state.message(state.target).map_or_else(|| markup::plain(&home.get_draft(), &named), |message| view::summary(message, &named));
                home.set_target_detail(body.chars().take(300).collect::<String>().into());
            }
            Panel::Bans | Panel::Invites | Panel::Audit | Panel::Bots => self.paint_moderation(home, panel, &state),
            _ => self.paint_call_panel(home, panel, &state),
        }
        home.set_target(state.target as i32);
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
