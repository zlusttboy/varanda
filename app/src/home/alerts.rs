//! A Mesinha fora da janela: avisos do Windows e o ícone ao lado do relógio.

use slint::CloseRequestResponse;
use slint::winit_030::winit::window::UserAttentionType;
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::tray::{self, Tap, Tray};

/// Lugar que o último aviso abre.
#[derive(Default)]
pub(super) struct Alerted {
    pub direct: bool,
    pub space: i64,
    pub channel: i64,
    /// Mensagem de um lembrete, e o tópico dela; quase sempre, 0.
    pub thread: i64,
    pub message: i64,
}

impl State {
    fn news(&self) -> usize {
        let here = |space: &Value| !self.detail.is_null() && id(space) == self.space;
        let mentions: i64 = self.spaces.iter().map(|space| if here(space) { self.mentions() } else { int(space, "mentions") }).sum();
        mentions.max(0) as usize + self.directs.iter().filter(|direct| direct["unread"] == true).count()
    }

    /// De que mensagens deste canal a pessoa quer saber: all, mentions ou none. O canal vale mais que o servidor.
    pub(super) fn level(&self, channel: i64) -> &str {
        if let Some(direct) = self.directs.iter().find(|direct| int(direct, "channel_id") == channel) {
            return direct["alert"].as_str().unwrap_or("all");
        }
        self.channel_row(channel).and_then(|row| row["alert"].as_str().or(self.detail["alert"].as_str())).unwrap_or("all")
    }
}

impl Mesinha {
    /// Quem mostra os avisos. Sem ninguém, eles se perdem.
    pub fn on_alert(&self, show: impl Fn(&str, &str) + 'static) {
        *self.bell.borrow_mut() = Some(Box::new(show));
    }

    /// Deixa o programa viver ao lado do relógio quando a janela fecha.
    pub fn stay_by_the_clock(&self, tray: Tray, mut taps: UnboundedReceiver<Tap>) {
        self.tray.set(Some(tray));
        self.on_alert(move |title, body| tray.alert(title, body));
        self.home(|home| home.set_tray(true));
        let this = self.clone();
        self.spawn(async move {
            while let Some(tap) = taps.recv().await {
                match tap {
                    Tap::Open => this.show_window(),
                    Tap::Alert => {
                        this.show_window();
                        this.open_alerted();
                    }
                    Tap::Quit => drop(slint::quit_event_loop()),
                }
            }
        });
    }

    fn show_window(&self) {
        let Some(app) = self.window.upgrade() else { return };
        let _ = app.show();
        app.window().set_minimized(false);
        app.window().with_winit_window(|window| window.focus_window());
        // O Windows esquece o número enquanto a janela está fechada.
        self.counted.set(0);
        self.count_news();
    }

    /// Fechar a janela só fecha o programa se não há ícone, se ninguém entrou ou se a pessoa escolheu assim.
    pub(super) fn close(&self) -> CloseRequestResponse {
        let mut tray = false;
        self.home(|home| tray = home.get_tray());
        if !tray || self.state.borrow().me == 0 || self.settings.borrow().closes {
            let _ = slint::quit_event_loop();
            return CloseRequestResponse::HideWindow;
        }
        self.set_awake(false);
        let explained = std::mem::replace(&mut self.settings.borrow_mut().explained, true);
        if !explained {
            self.settings.borrow().save();
            self.alert("A Mesinha continua aberto", "Ele fica ao lado do relógio e avisa de mensagens novas. Para fechar, clique nele com o botão direito.");
        }
        CloseRequestResponse::HideWindow
    }

    /// Se a pessoa está com a Mesinha na frente. Só assim o que chega conta como visto.
    pub fn set_awake(&self, awake: bool) {
        self.awake.set(awake);
        if awake {
            self.read_if_at_end();
        }
        self.drive();
        self.dress_up();
    }

    /// Menções e conversas diretas não lidas, no ícone da barra de tarefas e no do relógio.
    pub(super) fn count_news(&self) {
        let count = self.state.borrow().news();
        if self.counted.replace(count) == count {
            return;
        }
        if let Some(app) = self.window.upgrade() {
            tray::mark(app.window(), count);
        }
        if let Some(tray) = self.tray.get() {
            tray.count(count);
        }
    }

    pub(super) fn alert(&self, title: &str, body: &str) {
        if self.notice_over_game(title, body) {
            return;
        }
        if let Some(show) = &*self.bell.borrow() {
            show(title, body);
        }
    }

    /// Mensagem nova, para quem está em outra janela.
    pub(super) fn heard_alert(&self, event: &Value) {
        if self.awake.get() || self.has("streamer") || self.settings.borrow().marked("ignored", int(event, "authorId")) {
            return;
        }
        self.state.borrow_mut().alerted =
            Alerted { direct: event["direct"] == true, space: int(event, "spaceId"), channel: int(event, "channelId"), ..Alerted::default() };
        // Os nomes de quem foi chamado só são conhecidos no servidor aberto.
        let body = {
            let state = self.state.borrow();
            let here = int(event, "spaceId") == state.space;
            markup::plain(text(event, "body"), &if here { view::named(&state.detail) } else { Vec::new() })
        };
        self.alert(text(event, "title"), &body);
        self.cue("mensagem");
        // Pisca na barra de tarefas até a pessoa voltar.
        if let Some(app) = self.window.upgrade() {
            app.window().with_winit_window(|window| window.request_user_attention(Some(UserAttentionType::Informational)));
        }
    }

    pub(super) fn alert_ringing(&self) {
        if self.awake.get() || self.has("streamer") {
            return;
        }
        let name = {
            let mut state = self.state.borrow_mut();
            let channel = state.ringing;
            let space = state.directs.iter().find(|direct| int(direct, "channel_id") == channel).map_or(0, id);
            state.alerted = Alerted { direct: true, space, channel, ..Alerted::default() };
            state.person(state.ringer).map(|person| text(person, "display_name").to_owned()).unwrap_or_default()
        };
        self.alert(&format!("{name} está ligando"), "Abra a Mesinha para atender.");
    }

    pub fn open_alerted(&self) {
        let Alerted { direct, space, channel, thread, message } = take(&mut self.state.borrow_mut().alerted);
        if space == 0 {
            return;
        }
        self.close_panel();
        self.go_to_message((direct, space, channel), thread, message);
    }

    /// Vai até uma mensagem de qualquer lugar. Com `message` 0, só abre o canal.
    pub(super) fn go_to_message(&self, (direct, space, channel): (bool, i64, i64), thread: i64, message: i64) {
        self.state.borrow_mut().aim = (channel, thread, message);
        self.go_to(direct, space, channel);
        self.reach();
    }

    /// Mostra a mensagem procurada, se o canal dela já abriu.
    pub(super) fn reach(&self) {
        let (_, thread, message) = {
            let mut state = self.state.borrow_mut();
            if state.aim.2 == 0 || state.aim.0 != state.channel {
                return;
            }
            take(&mut state.aim)
        };
        // Num canal de voz, a conversa fica ao lado da chamada.
        self.home(|home| home.set_beside(home.get_beside() || home.get_channel_kind() == "voice"));
        if thread != 0 {
            self.open_thread(thread);
        }
        self.show(thread != 0, message);
    }

    /// Abre um canal, também de outro servidor.
    pub(super) fn go_to(&self, direct: bool, space: i64, channel: i64) {
        if direct {
            return self.open_direct(space);
        }
        // Em outro servidor, o canal abre quando a resposta chega.
        self.state.borrow_mut().visited.insert(space, channel);
        self.open_space(space);
        if self.state.borrow().channel_row(channel).is_some() {
            self.open_channel(channel);
        }
    }

    /// `index` segue a lista da tela: em um canal de servidor, a primeira opção é seguir o servidor.
    pub(super) fn set_alert(&self, channel: bool, index: usize) {
        let body = {
            let state = self.state.borrow();
            let levels: &[Option<&str>] = if channel && !state.direct { &[None, Some("all"), Some("mentions"), Some("none")] } else if channel { &[None, Some("none")] } else { &[None, Some("mentions"), Some("none")] };
            let Some(level) = levels.get(index) else { return };
            let (target, place) = if channel { ("channel", state.channel) } else { ("space", state.space) };
            json!({ "target": target, "targetId": place, "level": level })
        };
        self.act(Method::PUT, "/api/alerts".into(), body, |_, _| {});
    }

    pub(super) fn toggle_stay(&self) {
        {
            let mut settings = self.settings.borrow_mut();
            settings.closes = !settings.closes;
            settings.save();
        }
        self.show_options();
        self.paint();
    }

    pub(super) fn paint_alerts(&self, home: &Home, state: &State) {
        let direct = find(&state.directs, state.space).filter(|_| state.direct);
        let level = direct.or(state.channel_row(state.channel)).map_or("", |row| text(row, "alert"));
        home.set_channel_alert(match (level, state.direct) {
            ("none", true) => 1,
            ("none", false) => 3,
            ("mentions", false) => 2,
            ("all", false) => 1,
            _ => 0,
        });
        home.set_space_alert(match text(&state.detail, "alert") {
            "mentions" => 1,
            "none" => 2,
            _ => 0,
        });
        home.set_stays(!self.settings.borrow().closes);
    }
}
