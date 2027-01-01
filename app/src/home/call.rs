//! A chamada vista pela janela: entrar, sair, botões, vídeos e quem está ligando.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use slint::Model;
use tokio::sync::mpsc::UnboundedSender;

use super::*;
use crate::call::{self, Key, Line, News, Order, Setup, Shown, Sight};
use crate::programs::{self, Allowed, Program};
use crate::screen::{self, Source};
use crate::sound::{self, Gadget};
use crate::{SeatItem, SourceItem, WireItem, camera, keys};

/// Uma ligação toca por 30 segundos.
const RINGS: u32 = 10;
const RING: Duration = Duration::from_secs(3);
const ESCAPE: i32 = 27;

#[derive(Default)]
pub(super) struct Calling {
    pub channel: i64,
    /// Servidor ou conversa direta do canal.
    place: i64,
    direct: bool,
    title: String,
    /// 0 conectando, 1 ligada, 2 voltando.
    status: i32,
    speak: bool,
    muted: bool,
    deafened: bool,
    camera: bool,
    screen: bool,
    pub speaking: HashSet<i64>,
    /// Quem falou por último, sem contar a própria pessoa.
    spoke: i64,
    pictures: HashMap<Key, Image>,
    /// Tamanho de cada vídeo na sala, para voltar a ele depois de ver um maior.
    fits: HashMap<Key, (u32, u32)>,
    watched: Option<Key>,
    watching: bool,
    orders: Option<UnboundedSender<Order>>,
    sight: Arc<Sight>,
    pub turn: u64,
    /// Quando ela ligou.
    since: Option<Instant>,
    /// Como está a ligação com cada pessoa; 0 é o LiveKit.
    lines: HashMap<i64, Line>,
}

impl Calling {
    /// Se a pessoa está calada e se não ouve.
    pub fn quiet(&self) -> (bool, bool) {
        (self.muted, self.deafened)
    }

    pub fn order(&self, order: Order) {
        if let Some(orders) = &self.orders {
            // Falha só se a chamada acabou agora mesmo, e o aviso já está a caminho.
            let _ = orders.send(order);
        }
    }
}

impl State {
    /// Quem mais está na chamada da pessoa.
    fn company(&self) -> HashMap<i64, Shown> {
        let Some(channel) = self.call.as_ref().map(|call| call.channel) else { return HashMap::new() };
        let there = self.calls.iter().filter(|(person, (place, _))| *place == channel && **person != self.me);
        let shown = |how: &Value| Shown { muted: how["muted"] == true, camera: how["camera"] == true, screen: how["screen"] == true };
        there.map(|(person, (_, how))| (*person, shown(how))).collect()
    }
}

/// Microfones, saídas de som e câmeras ligados ao computador.
pub(super) struct Shelf {
    gadgets: [Vec<Gadget>; 3],
    /// Nome do que o Windows usa quando a escolha é o padrão dele.
    usual: [String; 2],
    sources: Vec<Source>,
    /// Miniatura de cada uma; vazia enquanto não chega.
    glimpses: Vec<Image>,
    /// Só as miniaturas da última vez que a escolha abriu valem.
    looked: u64,
    /// Programas com som aberto, e quais os outros podem ouvir. A escolha vale até fechar a Mesinha.
    programs: Vec<Program>,
    allowed: Allowed,
}

impl Default for Shelf {
    fn default() -> Self {
        Shelf { gadgets: Default::default(), usual: Default::default(), sources: Vec::new(), glimpses: Vec::new(), looked: 0, programs: Vec::new(), allowed: Allowed { chosen: HashMap::new(), others: true } }
    }
}

impl Mesinha {
    /// Muda a chamada, se ela existe, e redesenha.
    fn with_call(&self, change: impl FnOnce(&mut Calling)) {
        if let Some(call) = &mut self.state.borrow_mut().call {
            change(call);
        }
        self.paint();
    }

    /// Conta ao servidor em que chamada a pessoa está.
    pub(super) fn report(&self) {
        let state = match &self.state.borrow().call {
            Some(call) if call.status == 0 => return,
            Some(Calling { channel, muted, deafened, camera, screen, .. }) => {
                json!({ "channelId": channel, "muted": muted, "deafened": deafened, "camera": camera, "screen": screen })
            }
            None => Value::Null,
        };
        self.say(json!({ "type": "voice", "state": state }));
    }

    fn say(&self, message: Value) {
        if let Some(wire) = &*self.wire.borrow() {
            // Sem conexão, a janela conta de novo quando ela volta.
            let _ = wire.send(message.to_string());
        }
    }

    pub(super) fn join_call(&self, channel: i64) {
        self.enter_call(channel, None);
    }

    /// Alguém com esse poder levou a pessoa para outro canal, que pode ser de um servidor que não está aberto.
    pub(super) fn moved(&self, event: &Value) {
        if self.state.borrow().call.is_none() {
            return;
        }
        let name = text(event, "name");
        self.enter_call(int(event, "channelId"), Some((int(event, "spaceId"), name.to_owned())));
        self.tell(&format!("Você foi levado para {name}."));
    }

    fn enter_call(&self, channel: i64, known: Option<(i64, String)>) {
        self.end_call("");
        let turn = {
            let mut state = self.state.borrow_mut();
            let direct = state.directs.iter().find(|direct| int(direct, "channel_id") == channel);
            let (place, title) = match direct {
                Some(direct) => (id(direct), view::direct_name(direct, state.me)),
                None if known.is_some() => known.unwrap_or_default(),
                None => (state.space, state.channel_row(channel).map(|row| text(row, "name").to_owned()).unwrap_or_default()),
            };
            let direct = direct.is_some();
            state.turns += 1;
            state.stage = true;
            state.seating.pinned = None;
            state.ringing = 0;
            let turn = state.turns;
            state.call = Some(Calling { channel, place, direct, title, turn, watching: true, ..Calling::default() });
            turn
        };
        self.paint();
        self.connect_call(channel, turn);
    }

    /// Alguém não conseguiu a ligação direta: a chamada recomeça pelo LiveKit, no mesmo lugar e do mesmo jeito.
    pub(super) fn relay_call(&self, channel: i64) {
        let turn = {
            let mut state = self.state.borrow_mut();
            state.turns += 1;
            let turn = state.turns;
            let Some(call) = state.call.as_mut().filter(|call| call.channel == channel) else { return };
            // Descartar os pedidos encerra a ligação direta. A câmera e a tela a pessoa liga de novo.
            call.orders = None;
            call.turn = turn;
            (call.camera, call.screen, call.status) = (false, false, 2);
            call.pictures.clear();
            call.speaking.clear();
            call.lines.clear();
            turn
        };
        self.paint();
        self.connect_call(channel, turn);
    }

    /// Conta à chamada quem está nela agora.
    pub(super) fn share_company(&self) {
        let state = self.state.borrow();
        if let Some(call) = &state.call {
            call.order(Order::People(state.company()));
        }
    }

    pub(super) fn heard_letter(&self, event: &Value) {
        if let Some(call) = &self.state.borrow().call {
            call.order(Order::Letter(int(event, "userId"), event["data"].clone()));
        }
    }

    fn connect_call(&self, channel: i64, turn: u64) {
        self.await_mute(turn, false);
        self.time_call(turn);
        let this = self.clone();
        self.spawn(async move {
            let pass = this.call(Method::POST, format!("/api/channels/{channel}/call"), Value::Null).await;
            let (setup, orders, news, sight) = {
                let settings = this.settings.borrow().clone();
                let mut state = this.state.borrow_mut();
                let (me, people, allowed) = (state.me, state.company(), state.shelf.allowed.clone());
                let Some(call) = state.call.as_mut().filter(|call| call.turn == turn) else { return };
                let pass = match pass {
                    Ok(pass) => pass,
                    Err(problem) => {
                        drop(state);
                        return this.end_call(&problem);
                    }
                };
                call.speak = pass["speak"] == true;
                call.muted |= !call.speak;
                let (orders, wanted) = unbounded_channel();
                call.orders = Some(orders);
                let setup = Setup {
                    me,
                    relay: pass["token"].as_str().map(|token| (text(&pass, "url").to_owned(), token.to_owned())),
                    people,
                    speak: call.speak,
                    muted: call.muted || call.deafened,
                    talk_key: settings.talk_key,
                    volumes: settings.volumes.keys().chain(settings.marks.get("hushed").into_iter().flatten()).map(|person| (*person, settings.loudness(*person))).collect(),
                    gadgets: settings.gadgets,
                    tuning: settings.tuning,
                    quality: settings.quality,
                    allowed,
                };
                *sound::locked(&call.sight.blind) = settings.marks.get("blind").cloned().unwrap_or_default();
                let (sender, news) = unbounded_channel();
                (setup, (wanted, sender), news, call.sight.clone())
            };
            let mut news = news;
            this.tasks.spawn(call::run(setup, orders.0, orders.1, sight));
            this.with_call(|call| {
                if call.deafened {
                    call.order(Order::Deafened(true));
                }
            });
            while let Some(news) = news.recv().await {
                if this.state.borrow().call.as_ref().is_none_or(|call| call.turn != turn) {
                    return;
                }
                this.call_news(news);
            }
        });
    }

    /// Conta o tempo na barra, enquanto a chamada `turn` durar.
    fn time_call(&self, turn: u64) {
        let Some(since) = self.state.borrow().call.as_ref().filter(|call| call.turn == turn).map(|call| call.since) else { return };
        let spent = since.map_or(0, |since| since.elapsed().as_secs());
        let (hours, minutes, seconds) = (spent / 3600, spent / 60 % 60, spent % 60);
        let shown = if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") };
        self.home(|home| home.set_call_time(shown.into()));
        let this = self.clone();
        Timer::single_shot(Duration::from_secs(1), move || this.time_call(turn));
    }

    fn call_news(&self, news: News) {
        match news {
            News::On | News::Back => self.with_call(|call| {
                call.status = 1;
                call.since.get_or_insert_with(Instant::now);
            }),
            News::Reconnecting => self.with_call(|call| call.status = 2),
            News::Speaking(people) => {
                let me = self.state.borrow().me;
                return self.with_call(|call| {
                    if !people.contains(&call.spoke) {
                        call.spoke = people.iter().copied().filter(|person| *person != me).min().unwrap_or(call.spoke);
                    }
                    call.speaking = people;
                });
            }
            News::Lines(lines) => return self.with_call(|call| call.lines = lines),
            News::Frame(key) => return self.show_frame(key),
            News::Gone(key) => {
                self.with_call(|call| drop(call.pictures.remove(&key)));
                if self.state.borrow().call.as_ref().is_some_and(|call| call.watched == Some(key)) {
                    self.close_panel();
                }
                return;
            }
            News::Muted => self.with_call(|call| call.muted = true),
            News::Camera(on) => self.with_call(|call| call.camera = on),
            News::Screen(on) => self.with_call(|call| call.screen = on),
            News::Trouble(problem) => return self.tell(&problem),
            News::Over(reason) => return self.end_call(&reason),
            News::Letter(person, letter) => return self.say(json!({ "type": "signal", "to": person, "data": letter })),
            News::Stuck(person) => {
                let name = self.state.borrow().person(person).map(|person| text(person, "display_name").to_owned()).unwrap_or_default();
                self.tell(&format!("A ligação direta com {name} não funcionou. Procurando outro caminho…"));
                return self.say(json!({ "type": "relay" }));
            }
        }
        self.report();
    }

    /// Troca só a imagem que chegou, sem redesenhar o resto.
    fn show_frame(&self, key: Key) {
        let (picture, watched) = {
            let mut state = self.state.borrow_mut();
            let Some(call) = &mut state.call else { return };
            let Some(pixels) = call.sight.take(key) else { return };
            let picture = Image::from_rgba8(pixels);
            call.pictures.insert(key, picture.clone());
            (picture, call.watched == Some(key))
        };
        let seats = &self.lists.seats;
        let seat = seats.iter().position(|seat| seat.person as i64 == key.person && seat.screen == key.screen);
        if let Some(index) = seat
            && let Some(old) = seats.row_data(index)
        {
            seats.set_row_data(index, SeatItem { picture: picture.clone(), video: true, ..old });
        }
        if watched {
            self.home(|home| home.set_watched(picture));
        }
    }

    /// Sai da chamada, se há uma. O motivo aparece na tela.
    pub(super) fn end_call(&self, reason: &str) {
        let Some(call) = self.state.borrow_mut().call.take() else { return };
        self.report();
        // Um painel da chamada não faz sentido sem ela.
        self.home(|home| {
            if matches!(home.get_panel(), Panel::Watch | Panel::Screens | Panel::Programs | Panel::Sounds | Panel::Volume | Panel::Wires | Panel::Status) {
                self.close_panel();
            }
        });
        if call.status != 0 {
            self.cue("sair");
        }
        if !reason.is_empty() {
            self.tell(reason);
        }
        // Descartar `call` fecha os pedidos, e é isso que desliga a chamada.
        drop(call);
        self.paint();
    }

    pub(super) fn toggle_microphone(&self) {
        self.with_call(|call| {
            // Voltar a falar também volta a ouvir.
            call.muted = !call.deafened && !call.muted;
            call.deafened = false;
            call.order(Order::Deafened(false));
            call.order(Order::Muted(call.muted));
        });
        self.report();
        let muted = self.state.borrow().call.as_ref().map(|call| call.muted);
        if let Some(muted) = muted {
            self.cue(if muted { "mudo" } else { "aberto" });
        }
    }

    pub(super) fn toggle_deaf(&self) {
        self.with_call(|call| {
            call.deafened = !call.deafened;
            call.order(Order::Deafened(call.deafened));
            if call.speak {
                call.order(Order::Muted(call.muted || call.deafened));
            }
        });
        self.report();
    }

    pub(super) fn toggle_camera(&self) {
        self.with_call(|call| call.order(Order::Camera(!call.camera)));
    }

    pub(super) fn toggle_screen(&self) {
        let on = self.state.borrow().call.as_ref().is_some_and(|call| call.screen);
        if on {
            return self.with_call(|call| call.order(Order::Screen(None)));
        }
        let looked = {
            let shelf = &mut self.state.borrow_mut().shelf;
            shelf.sources.clear();
            shelf.glimpses.clear();
            shelf.looked += 1;
            shelf.looked
        };
        self.open_panel(Panel::Screens, 0);
        self.look_for_programs();
        let this = self.clone();
        self.spawn(async move {
            let sources = this.run(heavy(screen::sources)).await.unwrap_or_default();
            this.home(|home| {
                home.set_error(if sources.is_empty() { "Nenhuma tela ou janela para mostrar." } else { "" }.into());
            });
            if this.state.borrow().shelf.looked != looked {
                return;
            }
            {
                let shelf = &mut this.state.borrow_mut().shelf;
                shelf.glimpses = vec![Image::default(); sources.len()];
                shelf.sources = sources.clone();
            }
            this.paint();
            this.glimpse(sources, looked).await;
        });
    }

    /// Miniaturas vivas enquanto a pessoa escolhe o que mostrar.
    async fn glimpse(&self, sources: Vec<Source>, looked: u64) {
        let (out, mut pictures) = unbounded_channel();
        screen::glimpses(sources, out);
        while let Some(found) = pictures.recv().await {
            let mut choosing = false;
            self.home(|home| choosing = home.get_panel() == Panel::Screens);
            // Sair daqui fecha o recebimento, e as miniaturas param.
            if !choosing || self.state.borrow().shelf.looked != looked {
                return;
            }
            let Some((index, pixels)) = found else { continue };
            let picture = Image::from_rgba8(pixels);
            if let Some(kept) = self.state.borrow_mut().shelf.glimpses.get_mut(index) {
                *kept = picture.clone();
            }
            // Troca só a imagem, sem redesenhar o resto.
            if let Some(row) = self.lists.sources.row_data(index) {
                self.lists.sources.set_row_data(index, SourceItem { picture, ..row });
            }
        }
    }

    /// Muda o que os outros ouvem sem parar de mostrar a tela.
    pub(super) fn open_programs(&self) {
        self.open_panel(Panel::Programs, 0);
        self.look_for_programs();
    }

    fn look_for_programs(&self) {
        let this = self.clone();
        self.spawn(async move {
            let programs = this.run(heavy(programs::programs)).await.unwrap_or_default();
            this.state.borrow_mut().shelf.programs = programs;
            this.paint();
        });
    }

    /// A última linha vale para os programas que tocarem depois.
    pub(super) fn toggle_program(&self, index: usize) {
        let allowed = {
            let Shelf { programs, allowed, .. } = &mut self.state.borrow_mut().shelf;
            match programs.get(index) {
                Some(program) => {
                    let now = !allowed.passes(&program.path);
                    allowed.chosen.insert(program.path.clone(), now);
                }
                None => {
                    // Quem já está na lista fica como aparece nela.
                    for program in programs.iter() {
                        let now = allowed.passes(&program.path);
                        allowed.chosen.insert(program.path.clone(), now);
                    }
                    allowed.others = !allowed.others;
                }
            }
            allowed.clone()
        };
        self.with_call(|call| call.order(Order::Allow(allowed)));
    }

    pub(super) fn pick_screen(&self, index: usize) {
        let source = self.state.borrow().shelf.sources.get(index).cloned();
        self.close_panel();
        self.with_call(|call| call.order(Order::Screen(source)));
    }

    /// Vai para onde a chamada está.
    pub(super) fn go_to_call(&self) {
        let Some((channel, place, direct)) = self.state.borrow().call.as_ref().map(|call| (call.channel, call.place, call.direct)) else { return };
        if direct {
            self.open_direct(place);
            self.state.borrow_mut().stage = true;
        } else {
            self.state.borrow_mut().visited.insert(place, channel);
            self.open_space(place);
            if self.state.borrow().channel_row(channel).is_some() {
                self.open_channel(channel);
            }
        }
        self.paint();
    }

    /// Do que trata a chamada. Vazio tira.
    pub(super) fn save_status(&self, status: &str) {
        let channel = self.state.borrow().target;
        self.act(Method::PUT, format!("/api/channels/{channel}/status"), json!({ "text": status }), |this, _| this.close_panel());
    }

    pub(super) fn play_sound(&self, index: usize) {
        if let Some((name, _)) = sound::SOUNDS.get(index) {
            self.say(json!({ "type": "sound", "sound": name }));
        }
    }

    // O que chega do servidor

    /// `voice`: alguém entrou, mudou ou saiu de uma chamada.
    pub(super) fn heard_voice(&self, event: &Value) {
        let (person, channel) = (int(event, "userId"), int(event, "channelId"));
        let ignored = self.settings.borrow().marked("ignored", person);
        let ring = {
            let mut state = self.state.borrow_mut();
            let state = &mut *state;
            let empty = !state.calls.values().any(|(place, _)| *place == channel);
            if event["state"].is_null() {
                if state.calls.get(&person).is_some_and(|(place, _)| *place == channel) {
                    state.calls.remove(&person);
                }
            } else {
                state.calls.insert(person, (channel, event["state"].clone()));
            }
            // Vazia, a chamada perde o status, como no servidor.
            if !state.calls.values().any(|(place, _)| *place == channel)
                && let Some(row) = state.row_mut(channel)
            {
                row["status"] = Value::Null;
            }
            if !state.calls.values().any(|(place, _)| *place == state.ringing) {
                state.ringing = 0;
            }
            if let Some(call) = state.call.as_ref().filter(|call| call.channel == channel && person != state.me)
                && event["state"].is_null()
                && event["dropped"] != true
            {
                call.order(Order::Left(person));
            }
            let direct = state.directs.iter().any(|direct| int(direct, "channel_id") == channel);
            let busy = state.call.as_ref().is_some_and(|call| call.channel == channel);
            let ring = empty && direct && !busy && person != state.me && !event["state"].is_null() && state.level(channel) != "none" && !ignored;
            if ring {
                state.ringing = channel;
                state.ringer = person;
            }
            ring
        };
        self.share_company();
        if ring {
            self.alert_ringing();
            self.ring(channel, RINGS);
        }
        self.paint();
    }

    /// Uma conversa nova pode chegar já com a ligação de quem a abriu: o aviso da chamada vem antes da conversa.
    pub(super) fn ring_new(&self, known: &HashSet<i64>) {
        let found = {
            let mut state = self.state.borrow_mut();
            let new = |channel: &i64| !known.contains(channel) && state.directs.iter().any(|direct| int(direct, "channel_id") == *channel);
            let busy = state.call.as_ref().map_or(0, |call| call.channel);
            let found = state.calls.iter().find(|(person, (channel, _))| **person != state.me && *channel != busy && new(channel)).map(|(person, (channel, _))| (*person, *channel));
            let found = found.filter(|(person, _)| !self.settings.borrow().marked("ignored", *person));
            if let Some((person, channel)) = found {
                state.ringing = channel;
                state.ringer = person;
            }
            found
        };
        if let Some((_, channel)) = found {
            self.alert_ringing();
            self.ring(channel, RINGS);
        }
    }

    fn ring(&self, channel: i64, left: u32) {
        if self.state.borrow().ringing != channel {
            return;
        }
        if left == 0 {
            self.state.borrow_mut().ringing = 0;
            return self.paint();
        }
        self.cue("chamar");
        let this = self.clone();
        Timer::single_shot(RING, move || this.ring(channel, left - 1));
    }

    pub(super) fn answer(&self, yes: bool) {
        let channel = std::mem::take(&mut self.state.borrow_mut().ringing);
        self.paint();
        if !yes || channel == 0 {
            return;
        }
        let direct = self.state.borrow().directs.iter().find(|direct| int(direct, "channel_id") == channel).map(id);
        if let Some(direct) = direct {
            self.open_direct(direct);
            self.join_call(channel);
        }
    }

    /// Quem desligou o aviso de "entrar" também não ouve o som de entrada dos outros.
    pub(super) fn heard_sound(&self, event: &Value) {
        let name = text(event, "sound");
        if event["entrance"] == true && self.settings.borrow().tuning.silent.iter().any(|silent| silent == "entrar") {
            return;
        }
        if self.settings.borrow().marked("quiet", int(event, "userId")) {
            return;
        }
        if let Some(call) = &self.state.borrow().call {
            call.order(Order::Sound(name.to_owned()));
        }
    }

    // Vídeos

    /// A tela conta o tamanho de cada vídeo, para ele não ser preparado maior do que aparece.
    pub(super) fn fit(&self, key: Key, width: f32, height: f32) {
        let scale = self.window.upgrade().map_or(1.0, |app| app.window().scale_factor());
        let size = ((width * scale) as u32, (height * scale) as u32);
        if let Ok(mut state) = self.state.try_borrow_mut()
            && let Some(call) = &mut state.call
            && size.0 > 0
            && size.1 > 0
        {
            if call.watched != Some(key) {
                call.fits.insert(key, size);
            }
            call.sight.fit(key, size);
        }
    }

    pub(super) fn watch(&self, key: Key) {
        let picture = {
            let mut state = self.state.borrow_mut();
            let Some(call) = &mut state.call else { return };
            call.watched = Some(key);
            call.pictures.get(&key).cloned().unwrap_or_default()
        };
        self.open_panel(Panel::Watch, key.person);
        self.home(|home| {
            home.set_watched(picture);
            home.set_watched_screen(key.screen);
        });
    }

    /// Ao fechar, o vídeo volta ao tamanho da sala.
    pub(super) fn stop_watching(&self) {
        if let Some(app) = self.window.upgrade() {
            app.window().set_fullscreen(false);
            app.global::<Home>().set_whole(false);
        }
        if let Some(call) = &mut self.state.borrow_mut().call
            && let Some(key) = call.watched.take()
            && let Some(size) = call.fits.get(&key)
        {
            call.sight.fit(key, *size);
        }
    }

    // Ajustes

    pub(super) fn load_gadgets(&self) {
        let this = self.clone();
        self.spawn(async move {
            let list = || ([sound::microphones(), sound::speakers(), camera::cameras()], sound::usual());
            let Ok((gadgets, usual)) = this.run(heavy(list)).await else { return };
            {
                let shelf = &mut this.state.borrow_mut().shelf;
                (shelf.gadgets, shelf.usual) = (gadgets, usual);
            }
            this.paint();
        });
    }

    /// `kind`: 0 microfone, 1 saída de som, 2 câmera. A posição 0 é o padrão do Windows.
    pub(super) fn pick_gadget(&self, kind: usize, index: usize) {
        let id = {
            let state = self.state.borrow();
            let gadget = index.checked_sub(1).and_then(|index| state.shelf.gadgets.get(kind)?.get(index));
            gadget.map(|gadget| gadget.id.clone()).unwrap_or_default()
        };
        let gadgets = {
            let mut settings = self.settings.borrow_mut();
            let gadgets = &mut settings.gadgets;
            *[&mut gadgets.microphone, &mut gadgets.speaker, &mut gadgets.camera][kind.min(2)] = id;
            let gadgets = gadgets.clone();
            settings.save();
            gadgets
        };
        self.with_call(|call| call.order(Order::Gadgets(gadgets)));
        if kind < 2 {
            self.follow_gadget(kind == 1);
        }
        if kind == 1 {
            self.move_memo();
        }
    }

    fn set_talk_key(&self, key: i32) {
        {
            let mut settings = self.settings.borrow_mut();
            settings.talk_key = key;
            settings.save();
        }
        self.with_call(|call| call.order(Order::TalkKey(key)));
    }

    /// Espera a próxima tecla. Se já estava escolhendo, desiste.
    pub(super) fn choose_key(&self, mute: bool) {
        let mut choosing = false;
        self.home(|home| {
            home.set_choosing_mute(mute);
            choosing = !home.get_choosing_key();
            home.set_choosing_key(choosing);
        });
        if choosing {
            self.await_key(false);
        }
    }

    /// `ready`: a tecla ou o clique que abriu a escolha já foi solto.
    fn await_key(&self, ready: bool) {
        let this = self.clone();
        Timer::single_shot(Duration::from_millis(30), move || {
            let mut choosing = false;
            this.home(|home| choosing = home.get_choosing_key() && home.get_panel() == Panel::Voice);
            match (choosing, keys::pressed()) {
                (false, _) => {}
                (true, None) => return this.await_key(true),
                (true, Some(_)) if !ready => return this.await_key(false),
                (true, Some(ESCAPE)) => {}
                (true, Some(key)) => this.set_key(key),
            }
            this.home(|home| home.set_choosing_key(false));
        });
    }

    fn set_key(&self, key: i32) {
        let mut mute = false;
        self.home(|home| mute = home.get_choosing_mute());
        if mute { self.set_mute_key(key) } else { self.set_talk_key(key) }
    }

    pub(super) fn clear_key(&self, mute: bool) {
        if mute { self.set_mute_key(0) } else { self.set_talk_key(0) }
    }

    pub(super) fn set_volume(&self, volume: i32) {
        let person = self.state.borrow().target;
        self.set_volume_of(person, volume);
    }

    pub(super) fn set_volume_of(&self, person: i64, volume: i32) {
        let volume = volume.clamp(0, 200);
        {
            let mut settings = self.settings.borrow_mut();
            if volume == 100 { settings.volumes.remove(&person) } else { settings.volumes.insert(person, volume) };
            settings.save();
        }
        self.hear_person(person);
    }

    fn hear_person(&self, person: i64) {
        let loud = self.settings.borrow().loudness(person);
        self.with_call(|call| call.order(Order::Volume(person, loud)));
    }

    /// Marca ou desmarca alguém: hushed, quiet, blind ou ignored. Só vale para quem marcou, e a pessoa não fica sabendo.
    pub(super) fn mark_person(&self, mark: &str, person: i64) {
        let blind = {
            let mut settings = self.settings.borrow_mut();
            let people = settings.marks.entry(mark.to_owned()).or_default();
            if !people.remove(&person) {
                people.insert(person);
            }
            settings.save();
            settings.marks.get("blind").cloned().unwrap_or_default()
        };
        self.with_call(|call| {
            call.pictures.retain(|key, _| key.screen || !blind.contains(&key.person));
            *sound::locked(&call.sight.blind) = blind;
        });
        self.hear_person(person);
    }

    /// Abre a conversa a dois e liga.
    pub(super) fn call_person(&self, person: i64) {
        self.act(Method::POST, "/api/direct".into(), json!({ "userIds": [person] }), |this, reply| {
            this.close_panel();
            let (this, direct, channel) = (this.clone(), id(&reply), int(&reply, "channelId"));
            this.clone().spawn(async move {
                // Uma conversa que acabou de nascer ainda não está na lista, e a chamada precisa do nome dela.
                if let Ok(reply) = this.call(Method::GET, "/api/direct".into(), Value::Null).await {
                    this.state.borrow_mut().directs = list(&reply, "direct").to_vec();
                }
                this.open_direct(direct);
                this.join_call(channel);
            });
        });
    }

    // Tela

    pub(super) fn paint_call(&self) {
        let (own, only_video, view) = {
            let settings = self.settings.borrow();
            (!settings.has("no-own-screen"), settings.has("only-video"), settings.stage)
        };
        let watching = {
            let mut state = self.state.borrow_mut();
            let on_stage = !state.direct || state.stage;
            let channel = state.channel;
            match &mut state.call {
                Some(call) => {
                    let watching = call.watched.is_some() || (on_stage && call.channel == channel);
                    if call.watching != watching {
                        call.watching = watching;
                        call.order(Order::Watching(watching));
                    }
                    call.sight.own.store(own && watching, Ordering::Relaxed);
                    watching
                }
                None => false,
            }
        };
        let state = self.state.borrow();
        let none = Calling::default();
        let call = state.call.as_ref().unwrap_or(&none);
        let here = |channel: i64| channel != 0 && state.calls.values().any(|(place, _)| *place == channel);
        self.home(|home| {
            home.set_call(call.channel as i32);
            home.set_call_title(call.title.as_str().into());
            home.set_call_status(call.status);
            let worst = call.lines.values().max_by_key(|line| (line.level(), line.ping));
            home.set_call_level(worst.map_or(0, |line| line.level()));
            home.set_call_ping(worst.map_or(0, |line| line.ping));
            home.set_channel_status(state.channel_row(state.channel).map_or("", |row| text(row, "status")).into());
            home.set_call_speak(call.speak);
            home.set_muted(call.muted);
            home.set_deafened(call.deafened);
            home.set_camera_on(call.camera);
            home.set_screen_on(call.screen);
            home.set_talking(call.speaking.contains(&state.me));
            home.set_may_connect(state.channel_perms() & view::CONNECT != 0);
            home.set_busy_line(here(state.channel));
            home.set_stage(state.direct && state.stage);
            home.set_ringing(state.ringing as i32);
            home.set_ringer(state.ringer as i32);
            home.set_ringer_name(state.person(state.ringer).map_or("", |person| text(person, "display_name")).into());
        });
        let mut seats = Vec::new();
        for screen in [true, false] {
            for member in list(&state.detail, "members") {
                let person = id(member);
                let Some((_, how)) = state.calls.get(&person).filter(|(channel, _)| *channel == state.channel) else { continue };
                let key = Key { person, screen };
                let picture = call.pictures.get(&key).filter(|_| watching);
                // Só quem está na chamada recebe vídeo, e cada um decide se vê a própria tela.
                if screen && (how["screen"] != true || person == state.me && !own || call.channel != state.channel) {
                    continue;
                }
                seats.push(SeatItem {
                    person: person as i32,
                    name: text(member, "display_name").into(),
                    screen,
                    mine: person == state.me,
                    video: picture.is_some() && (screen || how["camera"] == true),
                    picture: picture.cloned().unwrap_or_default(),
                    pinned: state.seating.pinned == Some(key),
                    speaking: !screen && call.speaking.contains(&person),
                    muted: how["muted"] == true,
                    deafened: how["deafened"] == true,
                });
            }
        }
        let filming = |seat: &SeatItem| seat.screen || state.calls.get(&seat.person.into()).is_some_and(|(_, how)| how["camera"] == true);
        // Fora da chamada não chega vídeo, e sem nenhum não sobraria ninguém.
        if only_video && call.channel == state.channel && seats.iter().any(filming) {
            seats.retain(filming);
        }
        let place = |seat: &SeatItem| Key { person: seat.person.into(), screen: seat.screen };
        let (order, mains) = stage::arrange(seats.iter().map(place).collect(), &state.seating, view, call.spoke);
        seats.sort_by_key(|seat| order.iter().position(|key| *key == place(seat)));
        self.home(|home| {
            home.set_screens(seats.iter().filter(|seat| seat.screen).count() as i32);
            home.set_mains(mains as i32);
            home.set_strip_beside(view == stage::BESIDE);
        });
        view::sync(&self.lists.seats, seats);
    }

    pub(super) fn paint_call_panel(&self, home: &Home, panel: Panel, state: &State) {
        if matches!(panel, Panel::Screens | Panel::Programs) {
            let Shelf { programs, allowed, .. } = &state.shelf;
            let rows = programs.iter().map(|program| CheckItem { id: 0, label: program.name.as_str().into(), on: allowed.passes(&program.path) });
            let later = CheckItem { id: 0, label: "Programas que tocarem depois".into(), on: allowed.others };
            view::sync(&self.lists.programs, rows.chain([later]).collect());
        }
        let settings = self.settings.borrow();
        match panel {
            Panel::Voice => {
                let chosen = [&settings.gadgets.microphone, &settings.gadgets.speaker, &settings.gadgets.camera];
                let usual = |kind: usize| match state.shelf.usual.get(kind).filter(|name| !name.is_empty()) {
                    Some(name) => format!("Padrão do Windows: {name}"),
                    None => "Padrão do Windows".into(),
                };
                let options = |kind: usize| names_after(&usual(kind), state.shelf.gadgets[kind].iter().map(|gadget| gadget.name.as_str()));
                let index = |kind: usize| state.shelf.gadgets[kind].iter().position(|gadget| gadget.id == *chosen[kind]).map_or(0, |at| at as i32 + 1);
                home.set_microphones(options(0));
                home.set_microphone(index(0));
                home.set_speakers(options(1));
                home.set_speaker(index(1));
                home.set_cameras(options(2));
                home.set_camera(index(2));
                home.set_talk_key(if settings.talk_key == 0 { String::new() } else { keys::name(settings.talk_key) }.into());
            }
            Panel::Wires => {
                let lines = state.call.as_ref().map(|call| call.lines.clone()).unwrap_or_default();
                let mut items: Vec<WireItem> = lines
                    .into_iter()
                    .map(|(person, line)| WireItem {
                        name: if person == 0 { "Servidor de chamadas".into() } else { state.person(person).map_or("", |person| text(person, "display_name")).into() },
                        note: format!("{} ms, {}% de perda", line.ping, line.lost).into(),
                        level: line.level(),
                    })
                    .collect();
                items.sort_by_key(|item| item.name.to_string());
                home.set_wires(ModelRc::new(VecModel::from(items)));
            }
            Panel::Status => home.set_target_status(state.channel_row(state.target).map_or("", |row| text(row, "status")).into()),
            Panel::Screens => {
                let pictures = state.shelf.glimpses.iter().cloned().chain(std::iter::repeat(Image::default()));
                let rows = state.shelf.sources.iter().zip(pictures);
                view::sync(&self.lists.sources, rows.map(|(source, picture)| SourceItem { label: source.name.as_str().into(), window: source.window, picture }).collect());
            }
            Panel::Volume | Panel::Watch => {
                home.set_target_name(state.person(state.target).map_or("", |person| text(person, "display_name")).into());
                home.set_volume(settings.volumes.get(&state.target).copied().unwrap_or(100));
            }
            _ => {}
        }
    }
}
