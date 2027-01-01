//! A chamada por cima do jogo: quando aparece, o que mostra e onde cada quadro fica.

use slint::{Model, TimerMode};

use super::*;
use crate::game::{self, Game};
use crate::settings::{PLACES, Place};
use crate::{CrewItem, LineItem, Overlay, PlaceItem, Veil, keys};

const BEAT: Duration = Duration::from_millis(50);
/// Procurar o jogo a cada dez batidas basta.
const LOOK: u32 = 10;
/// Shift e a tecla do apóstrofo, à esquerda do 1.
const SHIFT: i32 = 0x10;
const QUOTE: i32 = 0xc0;
const NOTICE: Duration = Duration::from_secs(5);
const LINES: usize = 12;

const NAMES: [(&str, &str); 4] = [
    ("Voz", "Quem está falando na chamada"),
    ("Ações rápidas", "Microfone, fone e câmera"),
    ("Avisos", "Mensagens e ligações"),
    ("Conversa", "Ler e responder sem sair do jogo"),
];

pub(super) struct Over {
    pane: Overlay,
    veil: Veil,
    crew: Rc<VecModel<CrewItem>>,
    lines: Rc<VecModel<LineItem>>,
    places: Rc<VecModel<PlaceItem>>,
    game: Option<Game>,
    open: bool,
    /// O atalho continua apertado.
    held: bool,
    beats: u32,
    /// As janelas já estão com o jeito certo.
    laid: bool,
    notices: u64,
    _clock: Timer,
}

impl Over {
    pub fn show_faces(&self, version: i32) {
        self.pane.global::<Home>().set_faces(version);
    }
}

impl Mesinha {
    /// As janelas nascem fora da vista quando a chamada começa: criá-las com o jogo na frente tiraria o teclado dele.
    pub(super) fn ready_overlay(&self) {
        let wanted = self.state.borrow().call.is_some() && !self.settings.borrow().no_overlay && self.windowed();
        if !wanted {
            if let Some(over) = self.over.borrow_mut().take() {
                let _ = (over.pane.hide(), over.veil.hide());
            }
            return;
        }
        if self.over.borrow().is_some() {
            return;
        }
        let (Ok(veil), Ok(pane)) = (Veil::new(), Overlay::new()) else { return };
        let home = pane.global::<Home>();
        self.bind_faces(&home);
        home.on_initial(|name| view::initial(&name).into());
        macro_rules! on {
            ($target:ident.$event:ident, |$this:ident $(, $arg:ident)*| $body:expr) => {
                let $this = self.clone();
                $target.$event(move |$($arg),*| $body);
            };
        }
        on!(home.on_toggle_microphone, |this| this.toggle_microphone());
        on!(home.on_toggle_deaf, |this| this.toggle_deaf());
        on!(home.on_toggle_camera, |this| this.toggle_camera());
        on!(home.on_leave_call, |this| {
            this.unlock(false);
            // Fechar a janela de dentro do clique dela seria cedo demais.
            let this = this.clone();
            Timer::single_shot(Duration::ZERO, move || this.end_call(""));
        });
        on!(veil.on_lock, |this| this.unlock(false));
        on!(pane.on_lock, |this| this.unlock(false));
        on!(pane.on_place, |this, index, right, bottom, x, y| this.change_place(index, |place| {
            // Perto da borda, gruda nela.
            let stick = |far: f32| if far < 16.0 { 0 } else { far as i32 };
            (place.2, place.3, place.4, place.5) = (right, bottom, stick(x), stick(y));
        }));
        on!(pane.on_pin, |this, index| this.change_place(index, |place| place.1 = !place.1));
        on!(pane.on_toggle, |this, index| this.change_place(index, |place| place.0 = !place.0));
        on!(pane.on_hide_all, |this| (0..4).for_each(|index| this.change_place(index, |place| place.0 = false)));
        on!(pane.on_reset, |this| (0..4).for_each(|index| this.change_place(index, |place| *place = PLACES[index as usize])));
        on!(pane.on_write, |this, text| {
            this.send(false, &text);
        });
        let clock = Timer::default();
        let this = self.clone();
        clock.start(TimerMode::Repeated, BEAT, move || this.beat());
        let mut over = Over {
            crew: Rc::default(),
            lines: Rc::default(),
            places: Rc::default(),
            game: None,
            open: false,
            held: false,
            beats: 0,
            laid: false,
            notices: 0,
            _clock: clock,
            pane,
            veil,
        };
        over.pane.set_crew(over.crew.clone().into());
        over.pane.set_lines(over.lines.clone().into());
        over.pane.set_places(over.places.clone().into());
        for window in [over.veil.window(), over.pane.window()] {
            window.set_position(slint::PhysicalPosition::new(-32_000, -32_000));
        }
        let _ = (over.veil.show(), over.pane.show());
        // Já, para elas não piscarem na barra de tarefas.
        over.laid = over.lay();
        *self.over.borrow_mut() = Some(over);
        self.paint_overlay();
    }

    /// Uma chamada de mentira, para fotografar o painel por cima de uma tela cheia: `mesinha --painel`.
    pub fn pretend_call(&self) {
        {
            let mut state = self.state.borrow_mut();
            let friends = [(1, "Ana Clara", false), (2, "Leo", true), (3, "Bia", false)];
            state.people = json!({ "friends": friends.map(|(id, name, _)| json!({ "id": id, "display_name": name })) });
            state.calls = friends.map(|(id, _, muted)| (id, (1, json!({ "muted": muted })))).into();
            let call = state.call.insert(Calling::default());
            (call.channel, call.speaking) = (1, [1].into());
        }
        self.paint();
    }

    /// Só o programa de verdade abre outras janelas; o teste tem uma só.
    fn windowed(&self) -> bool {
        self.window.upgrade().is_some_and(|app| app.window().has_winit_window())
    }

    fn beat(&self) {
        let Ok(mut held) = self.over.try_borrow_mut() else { return };
        let Some(over) = held.as_mut() else { return };
        over.beats += 1;
        if (over.beats % LOOK == 1 || !over.laid) && !over.open {
            let game = game::in_front();
            // Com um jogo na frente, repete: a janela pode ter nascido depois, e o jogo pode ter passado por cima.
            if game != over.game || game.is_some() || !over.laid {
                over.game = game;
                over.laid = over.lay();
            }
        }
        let pressed = over.game.is_some() && keys::held(SHIFT) && keys::held(QUOTE);
        let tapped = pressed && !over.held;
        over.held = pressed;
        let open = over.open;
        drop(held);
        if tapped {
            self.unlock(!open);
        }
    }

    /// Destravado, o painel recebe o mouse e o teclado; travado, tudo passa para o jogo.
    fn unlock(&self, open: bool) {
        let mut over = self.over.borrow_mut();
        let Some(over) = over.as_mut().filter(|over| over.game.is_some() && over.open != open) else { return };
        over.open = open;
        over.pane.set_open(open);
        over.lay();
        if open {
            game::focus(over.pane.window());
        } else if let Some(game) = over.game {
            game.resume();
        }
    }

    fn change_place(&self, index: i32, change: impl FnOnce(&mut Place)) {
        {
            let mut settings = self.settings.borrow_mut();
            if let Some(place) = settings.places.0.get_mut(index as usize) {
                change(place);
            }
            // shortcut: arrastar grava o arquivo a cada passo do mouse; juntar se um disco lento engasgar.
            settings.save();
        }
        self.paint_overlay();
    }

    pub(super) fn paint_overlay(&self) {
        let over = self.over.borrow();
        let Some(over) = over.as_ref() else { return };
        let state = self.state.borrow();
        let Some(call) = &state.call else { return };
        let home = over.pane.global::<Home>();
        self.home(|from| {
            home.set_scale(over.pane.window().scale_factor());
            home.set_call_title(from.get_call_title());
            home.set_call_status(from.get_call_status());
            home.set_muted(from.get_muted());
            home.set_deafened(from.get_deafened());
            home.set_camera_on(from.get_camera_on());
            over.pane.set_chat_title(from.get_channel_name());
            over.pane.set_may_write(from.get_may_send());
        });
        let mut crew: Vec<_> = state.calls.iter().filter(|(_, (channel, _))| *channel == call.channel).collect();
        crew.sort_by_key(|(person, _)| **person);
        let crew = crew.into_iter().map(|(person, (_, how))| CrewItem {
            person: *person as i32,
            name: state.person(*person).map_or("", |row| text(row, "display_name")).into(),
            speaking: call.speaking.contains(person),
            muted: how["muted"] == true || how["deafened"] == true,
            live: how["screen"] == true,
        });
        view::sync(&over.crew, crew.collect());
        let named = view::named(&state.detail);
        let lines: Vec<_> = self.lists.messages.iter().filter(|message| !message.body.is_empty()).collect();
        let lines = lines.iter().skip(lines.len().saturating_sub(LINES)).map(|message| LineItem {
            author: message.author.clone(),
            color: if message.colored { message.color } else { slint::Color::from_rgb_u8(0xb7, 0xa2, 0xff) },
            body: markup::plain(&message.body, &named).into(),
        });
        view::sync(&over.lines, lines.collect());
        let places = self.settings.borrow().places.0;
        let places = places.iter().zip(NAMES).map(|(&(on, pinned, right, bottom, x, y), (name, about))| PlaceItem {
            name: name.into(),
            about: about.into(),
            on,
            pinned,
            right,
            bottom,
            x: x as f32,
            y: y as f32,
        });
        view::sync(&over.places, places.collect());
    }

    /// Mostra o aviso por cima do jogo. Devolve se há um jogo na frente para isso.
    pub(super) fn notice_over_game(&self, title: &str, body: &str) -> bool {
        let mut over = self.over.borrow_mut();
        let Some(over) = over.as_mut().filter(|over| over.game.is_some()) else { return false };
        let (on, pinned, ..) = self.settings.borrow().places.0[2];
        if !on || !pinned {
            return false;
        }
        over.notices += 1;
        let number = over.notices;
        over.pane.set_notice_title(title.into());
        over.pane.set_notice_body(body.into());
        let this = self.clone();
        Timer::single_shot(NOTICE, move || {
            if let Some(over) = this.over.borrow().as_ref().filter(|over| over.notices == number) {
                over.pane.set_notice_title(Default::default());
            }
        });
        true
    }
}

impl Over {
    fn lay(&self) -> bool {
        let area = self.game.map(|game| game.area);
        // O escuro primeiro, para os quadros ficarem por cima dele.
        game::lay(self.veil.window(), area.filter(|_| self.open), 184, false) & game::lay(self.pane.window(), area, 238, !self.open)
    }
}
