//! Ajustes finos: som, sons de aviso, teste do microfone, achar rápido e o próprio perfil.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use slint::Model;

use super::*;
use crate::call::Order;
use crate::sound::{self, CUES, Echo, Gate, Mixer, Tuning, locked};
use crate::{FindItem, autostart, keys};

const METER: Duration = Duration::from_millis(60);
const KEY_BEAT: Duration = Duration::from_millis(30);
const MOST: usize = 8;
const MODES: [&str; 4] = ["online", "away", "dnd", "invisible"];

/// O microfone aberto só para a pessoa se ouvir.
pub(super) struct Tester {
    _streams: (cpal::Stream, cpal::Stream),
    level: Arc<AtomicI32>,
    tuning: Arc<Mutex<Tuning>>,
    echo: Echo,
    mixer: Arc<Mutex<Mixer>>,
}

impl Tester {
    /// O que muda nos ajustes vale na hora, com o teste aberto.
    fn retune(&self, tuning: &Tuning) {
        let old = std::mem::replace(&mut *locked(&self.tuning), tuning.clone());
        locked(&self.mixer).master = Some(tuning.speaker as f32 / 100.0);
        if old.noise != tuning.noise {
            *locked(&self.echo) = sound::processor(&plain(tuning));
        }
    }
}

/// Sem corte de eco: no teste a pessoa quer mesmo se ouvir.
fn plain(tuning: &Tuning) -> Tuning {
    Tuning { echo: false, ..tuning.clone() }
}

/// Para onde um resultado de "achar" leva.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Goal {
    /// Conversa direta ou não, servidor e canal.
    Place(bool, i64, i64),
    Person(i64),
}

fn open_test(wanted: (String, String), tuning: Arc<Mutex<Tuning>>) -> Result<Tester, String> {
    let level = Arc::new(AtomicI32::new(0));
    let tuned = locked(&tuning).clone();
    let mixer = Arc::new(Mutex::new(Mixer::default()));
    locked(&mixer).master = Some(tuned.speaker as f32 / 100.0);
    let echo = sound::echo(&plain(&tuned));
    let (heard, gate, shown, tuned) = (mixer.clone(), Mutex::new(Gate::default()), level.clone(), tuning.clone());
    let hear = move |mut block: Vec<i16>| {
        let loud = locked(&gate).pass(&mut block, &locked(&tuned));
        shown.store(loud, Ordering::Relaxed);
        locked(&heard).voice("teste", 0, &block);
    };
    let microphone = sound::open_microphone(&wanted.0, echo.clone(), Arc::new(true.into()), hear, || {})?;
    let speaker = sound::open_speaker(&wanted.1, mixer.clone(), None, || {})?;
    Ok(Tester { _streams: (microphone, speaker), level, tuning, echo, mixer })
}

impl Mesinha {
    /// Toca um som de aviso, se a pessoa não o desligou.
    pub(super) fn cue(&self, name: &'static str) {
        let settings = self.settings.borrow();
        if !settings.tuning.silent.iter().any(|silent| silent == name) {
            sound::play(name, settings.gadgets.speaker.clone());
        }
    }

    fn retune(&self, change: impl FnOnce(&mut Tuning)) {
        let tuning = {
            let mut settings = self.settings.borrow_mut();
            change(&mut settings.tuning);
            settings.save();
            settings.tuning.clone()
        };
        if let Some(tester) = &*self.tester.borrow() {
            tester.retune(&tuning);
        }
        if let Some(call) = &self.state.borrow().call {
            call.order(Order::Tune(tuning));
        }
        self.show_tuning();
    }

    /// `what`: microphone, speaker, board, gate, noise ou echo. No último, o valor só inverte.
    pub(super) fn tune(&self, what: &str, value: i32) {
        self.retune(|tuning| match what {
            "microphone" => tuning.microphone = value.clamp(0, 200),
            "speaker" => tuning.speaker = value.clamp(0, 200),
            "board" => tuning.board = value.clamp(0, 200),
            "gate" => tuning.gate = value.clamp(0, 100),
            "noise" => tuning.noise = value.clamp(0, 2),
            _ => tuning.echo = !tuning.echo,
        });
    }

    pub(super) fn toggle_cue(&self, index: usize) {
        let Some((name, _)) = CUES.get(index) else { return };
        let mut on = false;
        self.retune(|tuning| {
            let before = tuning.silent.len();
            tuning.silent.retain(|silent| silent != name);
            on = tuning.silent.len() < before;
            if !on {
                tuning.silent.push((*name).to_owned());
            }
        });
        if on {
            self.cue(name);
        }
    }

    pub(super) fn toggle_test(&self) {
        if self.tester.borrow_mut().take().is_some() {
            self.tests.set(self.tests.get() + 1);
            return self.home(|home| home.set_testing(false));
        }
        self.start_test();
    }

    /// Trocou o microfone ou a saída: o teste aberto passa para os novos. Sem ele, um toque mostra por onde o som sai.
    pub(super) fn follow_gadget(&self, speaker: bool) {
        if self.tester.borrow_mut().take().is_some() {
            return self.start_test();
        }
        if speaker {
            sound::play("aberto", self.settings.borrow().gadgets.speaker.clone());
        }
    }

    fn start_test(&self) {
        let turn = self.tests.get() + 1;
        self.tests.set(turn);
        self.home(|home| home.set_error(Default::default()));
        let (wanted, tuning) = {
            let settings = self.settings.borrow();
            ((settings.gadgets.microphone.clone(), settings.gadgets.speaker.clone()), Arc::new(Mutex::new(settings.tuning.clone())))
        };
        let this = self.clone();
        self.spawn(async move {
            let opened = this.run(async move { heavy(move || open_test(wanted, tuning)).await? }).await;
            // Só vale o último pedido: os aparelhos podem ter mudado enquanto estes abriam.
            if this.tests.get() != turn {
                return;
            }
            let mut open = false;
            this.home(|home| open = home.get_panel() == Panel::Voice);
            match opened {
                Ok(tester) if open => {
                    *this.tester.borrow_mut() = Some(tester);
                    this.home(|home| home.set_testing(true));
                    this.meter(turn);
                }
                Ok(_) => this.home(|home| home.set_testing(false)),
                Err(message) => this.home(|home| {
                    home.set_testing(false);
                    home.set_error(message.into());
                }),
            }
        });
    }

    fn meter(&self, turn: u64) {
        if self.tests.get() != turn {
            return;
        }
        let Some(level) = self.tester.borrow().as_ref().map(|tester| tester.level.load(Ordering::Relaxed)) else { return };
        let mut open = false;
        self.home(|home| {
            home.set_level(level);
            open = home.get_panel() == Panel::Voice;
        });
        if !open {
            self.tester.borrow_mut().take();
            return self.home(|home| home.set_testing(false));
        }
        let this = self.clone();
        Timer::single_shot(METER, move || this.meter(turn));
    }

    /// Enquanto a chamada `turn` durar, a tecla escolhida liga e desliga o microfone, até com um jogo na frente.
    pub(super) fn await_mute(&self, turn: u64, was: bool) {
        let this = self.clone();
        Timer::single_shot(KEY_BEAT, move || {
            if this.state.borrow().call.as_ref().is_none_or(|call| call.turn != turn) {
                return;
            }
            let key = this.settings.borrow().mute_key;
            let mut choosing = false;
            this.home(|home| choosing = home.get_choosing_key());
            let now = key != 0 && keys::held(key);
            if now && !was && !choosing {
                this.toggle_microphone();
            }
            this.await_mute(turn, now);
        });
    }

    pub(super) fn set_mute_key(&self, key: i32) {
        {
            let mut settings = self.settings.borrow_mut();
            settings.mute_key = key;
            settings.save();
        }
        self.show_tuning();
    }

    pub(super) fn pick_letter(&self, index: i32) {
        self.settings.borrow_mut().letter = (index - 1).clamp(-1, 2);
        self.settings.borrow().save();
        self.show_tuning();
    }

    pub(super) fn toggle_autostart(&self) {
        let program = update::own_file();
        if !autostart::set((!autostart::is_on()).then_some(program.as_path())) {
            self.home(|home| home.set_error("O Windows não deixou mudar isso.".into()));
        }
        self.show_tuning();
    }

    pub(super) fn show_tuning(&self) {
        let settings = self.settings.borrow();
        let tuning = &settings.tuning;
        self.home(|home| {
            home.set_letter(settings.letter);
            home.set_autostart(autostart::is_on());
            home.set_microphone_volume(tuning.microphone);
            home.set_speaker_volume(tuning.speaker);
            home.set_board_volume(tuning.board);
            home.set_gate(tuning.gate);
            home.set_echo(tuning.echo);
            home.set_noise(tuning.noise);
            home.set_mute_key(if settings.mute_key == 0 { String::new() } else { keys::name(settings.mute_key) }.into());
        });
        let cues = CUES.iter().map(|(name, label)| CheckItem { id: 0, label: (*label).into(), on: !tuning.silent.iter().any(|silent| silent == name) });
        view::sync(&self.lists.cues, cues.collect());
    }

    /// Anda entre os canais ou as conversas.
    pub(super) fn step_channel(&self, step: isize) {
        let covered = {
            let mut covered = false;
            self.home(|home| covered = home.get_covered());
            covered
        };
        if covered {
            return;
        }
        let state = self.state.borrow();
        if state.direct {
            let at = state.directs.iter().position(|direct| id(direct) == state.space);
            let next = at.and_then(|at| at.checked_add_signed(step)).and_then(|at| state.directs.get(at)).map(id);
            drop(state);
            return next.into_iter().for_each(|next| self.open_direct(next));
        }
        let rows: Vec<i64> = self.lists.channels.iter().filter(|row| ["text", "news"].contains(&row.kind.as_str())).map(|row| row.id.into()).collect();
        let at = rows.iter().position(|row| *row == state.channel);
        let next = at.and_then(|at| at.checked_add_signed(step)).and_then(|at| rows.get(at)).copied();
        drop(state);
        next.into_iter().for_each(|next| self.open_channel(next));
    }

    // Achar canal, conversa, pessoa ou servidor

    pub(super) fn find(&self, words: &str) {
        let words = words.trim().to_lowercase();
        let mut found: Vec<(FindItem, Goal)> = Vec::new();
        {
            let state = self.state.borrow();
            let mut add = |label: &str, note: &str, goal: Goal| {
                if label.to_lowercase().contains(&words) && !found.iter().any(|(_, other)| *other == goal) {
                    found.push((FindItem { label: label.into(), note: note.into(), done: false }, goal));
                }
            };
            if !state.direct {
                let space = text(&state.detail["space"], "name");
                list(&state.detail, "channels").iter().for_each(|row| add(text(row, "name"), space, Goal::Place(false, state.space, id(row))));
            }
            for direct in &state.directs {
                add(&view::direct_name(direct, state.me), "Conversa", Goal::Place(true, id(direct), int(direct, "channel_id")));
            }
            for space in &state.spaces {
                add(text(space, "name"), "Servidor", Goal::Place(false, id(space), state.visited.get(&id(space)).copied().unwrap_or(0)));
            }
            for person in list(&state.people, "friends").iter().chain(list(&state.detail, "members")).filter(|person| id(person) != state.me && int(person, "bot") == 0) {
                add(text(person, "display_name"), "Pessoa", Goal::Person(id(person)));
            }
        }
        found.sort_by_key(|(item, _)| !item.label.to_lowercase().starts_with(&words));
        found.truncate(MOST);
        let (items, goals) = found.into_iter().unzip();
        view::sync(&self.lists.finds, items);
        self.state.borrow_mut().goals = goals;
    }

    pub(super) fn pick_find(&self, index: usize) {
        let goal = self.state.borrow().goals.get(index).copied();
        match goal {
            Some(Goal::Place(direct, space, channel)) => {
                self.close_panel();
                self.go_to(direct, space, channel);
            }
            Some(Goal::Person(person)) => self.with_person("talk", person),
            None => {}
        }
    }

    // O próprio perfil

    pub(super) fn change_me(&self, body: Value, close: bool) {
        self.act(Method::PATCH, "/api/me".into(), body, move |this, reply| {
            {
                let mut state = this.state.borrow_mut();
                let me = state.me;
                state.wear(me, &reply["user"]);
            }
            this.show_me();
            if close {
                this.close_panel();
            }
        });
    }

    pub(super) fn save_me(&self, name: &str, status: &str, bio: &str) {
        self.change_me(json!({ "displayName": name, "status": status, "bio": bio }), true);
    }

    pub(super) fn pick_mode(&self, index: usize) {
        if let Some(mode) = MODES.get(index) {
            self.change_me(json!({ "mode": mode }), false);
        }
    }

    /// 0 é nenhum. Quem escolhe já ouve como fica.
    pub(super) fn pick_entrance(&self, index: usize) {
        let sound = index.checked_sub(1).and_then(|index| sound::SOUNDS.get(index)).map_or("", |(name, _)| *name);
        if !sound.is_empty() {
            sound::play(sound, self.settings.borrow().gadgets.speaker.clone());
        }
        self.change_me(json!({ "entrance": sound }), false);
    }

    pub(super) fn show_me(&self) {
        let mine = self.state.borrow().mine.clone();
        let Some(app) = self.window.upgrade() else { return };
        app.set_person(text(&mine, "display_name").into());
        let home = app.global::<Home>();
        home.set_my_name(text(&mine, "display_name").into());
        home.set_my_status(text(&mine, "status_text").into());
        home.set_my_bio(text(&mine, "bio").into());
        home.set_entrance(sound::SOUNDS.iter().position(|(name, _)| *name == text(&mine, "entrance")).map_or(0, |at| at as i32 + 1));
        self.show_privacy(&home, &mine);
        self.show_look(&home, &mine);
        home.set_my_mode(MODES.iter().position(|mode| *mode == text(&mine, "mode")).unwrap_or(0) as i32);
    }
}
