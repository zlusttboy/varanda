//! A tela de configurações: conta, aparelhos, privacidade, opções de ligar e desligar e atalhos.

use slint::winit_030::winit::keyboard::KeyCode;

use super::*;
use crate::call::{Order, Quality};

/// Cada ação com atalho, na ordem dos ajustes, e a combinação de fábrica.
pub const SHORTCUTS: [(&str, &str); 6] = [
    ("Ir para canal ou pessoa", "Ctrl+KeyK"),
    ("Canal anterior", "Alt+ArrowUp"),
    ("Próximo canal", "Alt+ArrowDown"),
    ("Ligar ou desligar o microfone", "Ctrl+Shift+KeyM"),
    ("Parar ou voltar a ouvir", "Ctrl+Shift+KeyD"),
    ("Abrir as configurações", "Ctrl+Comma"),
];
/// Combinações de escrever, que não podem virar atalho.
const WRITING: [&str; 7] = ["Ctrl+KeyC", "Ctrl+KeyV", "Ctrl+KeyX", "Ctrl+KeyA", "Ctrl+KeyZ", "Ctrl+KeyY", "Alt+F4"];
const TALK_FROM: [&str; 2] = ["all", "friends"];
const ASK_FROM: [&str; 3] = ["all", "shared", "none"];

/// Combinação como fica guardada, ou nada se só há Ctrl, Shift ou Alt.
fn combination(key: KeyCode, (control, shift, alt): (bool, bool, bool)) -> Option<String> {
    let key = format!("{key:?}");
    if ["Control", "Shift", "Alt", "Super"].iter().any(|start| key.starts_with(start)) {
        return None;
    }
    let held = [(control, "Ctrl+"), (shift, "Shift+"), (alt, "Alt+")];
    Some(held.into_iter().filter(|(on, _)| *on).map(|(_, name)| name).collect::<String>() + &key)
}

/// O motivo de uma combinação não servir.
fn refusal(wanted: &str) -> Option<&'static str> {
    let key = wanted.rsplit('+').next().unwrap_or_default();
    let special = key.strip_prefix('F').is_some_and(|number| number.parse::<u8>().is_ok());
    if WRITING.contains(&wanted) {
        return Some("Essa combinação já tem uso no Windows. Escolha outra.");
    }
    (!special && !wanted.contains("Ctrl+") && !wanted.contains("Alt+")).then_some("Use junto com Ctrl ou Alt, ou escolha uma tecla de F1 a F12.")
}

fn shown(combination: &str) -> String {
    let name = |key: &str| -> String {
        match key {
            "ArrowUp" => "Seta para cima".into(),
            "ArrowDown" => "Seta para baixo".into(),
            "ArrowLeft" => "Seta para a esquerda".into(),
            "ArrowRight" => "Seta para a direita".into(),
            "Comma" => "vírgula".into(),
            "Period" => "ponto".into(),
            "Space" => "Espaço".into(),
            key => key.strip_prefix("Key").or(key.strip_prefix("Digit")).unwrap_or(key).into(),
        }
    };
    if combination.is_empty() { "Nenhum".into() } else { combination.split('+').map(name).collect::<Vec<_>>().join(" + ") }
}

impl Mesinha {
    pub(super) fn bind_options(&self, home: &Home) {
        home.set_sessions(self.lists.sessions.clone().into());
        home.set_shortcuts(self.lists.shortcuts.clone().into());
        /// Liga um pedido da tela a um método daqui.
        macro_rules! on {
            ($event:ident, |$this:ident $(, $arg:ident)*| $body:expr) => {
                let $this = self.clone();
                home.$event(move |$($arg),*| $body);
            };
        }
        on!(on_flip, |this, what| this.flip(&what));
        on!(on_pick_quality, |this, what, index| this.pick_quality(what, index));
        on!(on_choose_shortcut, |this, index| this.home(|home| home.set_choosing_shortcut(if home.get_choosing_shortcut() == index { -1 } else { index })));
        on!(on_reset_shortcuts, |this| {
            this.settings.borrow_mut().shortcuts = Settings::default().shortcuts;
            this.settings.borrow().save();
            this.show_options();
        });
        on!(on_change_password, |this| this.change_password());
        on!(on_end_session, |this, index| this.end_sessions(Some(index as usize)));
        on!(on_end_others, |this| this.end_sessions(None));
        on!(on_pick_talk_from, |this, index| this.change_me(json!({ "talkFrom": TALK_FROM.get(index as usize) }), false));
        on!(on_pick_ask_from, |this, index| this.change_me(json!({ "askFrom": ASK_FROM.get(index as usize) }), false));
        self.show_options();
    }

    /// `what`: compact, no-photos, no-gifs, calm, contrast, no-glass, soft-wall, streamer, only-video ou no-own-screen.
    pub(super) fn flip(&self, what: &str) {
        {
            let mut settings = self.settings.borrow_mut();
            let before = settings.options.len();
            settings.options.retain(|option| option != what);
            if settings.options.len() == before {
                settings.options.push(what.to_owned());
            }
            settings.save();
        }
        self.show_options();
        self.paint();
    }

    pub(super) fn has(&self, option: &str) -> bool {
        self.settings.borrow().has(option)
    }

    /// `what`: 0 a câmera, 1 o tamanho da tela e 2 os quadros dela.
    fn pick_quality(&self, what: i32, index: i32) {
        let quality = {
            let mut settings = self.settings.borrow_mut();
            let Quality { camera, screen, pace } = &mut settings.quality;
            *[camera, screen, pace][what.clamp(0, 2) as usize] = index;
            settings.save();
            settings.quality
        };
        if let Some(call) = &self.state.borrow().call {
            call.order(Order::Quality(quality));
        }
        self.show_options();
    }

    pub(super) fn show_options(&self) {
        let Some(app) = self.window.upgrade() else { return };
        let settings = self.settings.borrow();
        let home = app.global::<Home>();
        home.set_compact(settings.has("compact"));
        home.set_photos(!settings.has("no-photos"));
        home.set_gifs_move(!settings.has("no-gifs"));
        home.set_calm(settings.has("calm"));
        home.set_still(settings.has("calm") || looks::still());
        home.set_stays(!settings.closes);
        let glassy = !settings.has("no-glass") && !settings.has("contrast");
        home.set_glass(glassy);
        home.set_no_glass(settings.has("no-glass"));
        crate::glass::turn(glassy);
        home.set_streamer(settings.has("streamer"));
        home.set_own_screen(!settings.has("no-own-screen"));
        app.global::<crate::Theme>().set_contrast(settings.has("contrast"));
        self.show_wall();
        home.set_camera_quality(settings.quality.camera);
        home.set_screen_quality(settings.quality.screen);
        home.set_screen_pace(settings.quality.pace);
        home.set_screen_cost(settings.quality.shared().2.div_ceil(1_000_000) as i32);
        let rows = SHORTCUTS.iter().zip(&settings.shortcuts);
        view::sync(&self.lists.shortcuts, rows.map(|((label, _), keys)| FindItem { label: (*label).into(), note: shown(keys).into(), done: false }).collect());
    }

    // Atalhos

    /// Devolve se a combinação é um atalho daqui, ou o que a pessoa está escolhendo para ser um.
    pub fn shortcut(&self, key: KeyCode, held: (bool, bool, bool)) -> bool {
        if self.state.borrow().me == 0 {
            return false;
        }
        let Some(pressed) = combination(key, held) else { return false };
        let mut choosing = -1;
        self.home(|home| choosing = if home.get_panel() == Panel::Keys { home.get_choosing_shortcut() } else { -1 });
        if let Ok(index) = usize::try_from(choosing) {
            self.set_shortcut(index, pressed);
            return true;
        }
        let found = self.settings.borrow().shortcuts.iter().position(|keys| *keys == pressed);
        match found {
            Some(0) => {
                self.open_panel(Panel::Find, 0);
                self.find("");
            }
            Some(1) => self.step_channel(-1),
            Some(2) => self.step_channel(1),
            Some(3) => self.toggle_microphone(),
            Some(4) => self.toggle_deaf(),
            Some(5) => self.open_panel(Panel::Looks, 0),
            _ => return false,
        }
        true
    }

    fn set_shortcut(&self, index: usize, pressed: String) {
        if pressed != "Escape" {
            if let Some(problem) = refusal(&pressed) {
                return self.tell(problem);
            }
            let mut settings = self.settings.borrow_mut();
            // A combinação passa para a ação nova, e a antiga fica sem nenhuma.
            settings.shortcuts.iter_mut().filter(|keys| **keys == pressed).for_each(String::clear);
            if let Some(keys) = settings.shortcuts.get_mut(index) {
                *keys = pressed;
            }
            settings.save();
        }
        self.home(|home| home.set_choosing_shortcut(-1));
        self.show_options();
    }

    // Conta

    fn change_password(&self) {
        let mut body = Value::Null;
        self.home(|home| body = json!({ "current": home.get_old_password().as_str(), "password": home.get_new_password().as_str() }));
        self.act(Method::POST, "/api/me/password".into(), body, |this, _| {
            this.forget_passwords();
            this.tell("Senha trocada. Os outros aparelhos saíram da conta.");
            this.load_sessions();
        });
    }

    pub(super) fn forget_passwords(&self) {
        self.home(|home| {
            home.set_old_password(Default::default());
            home.set_new_password(Default::default());
        });
    }

    pub(super) fn load_sessions(&self) {
        self.act(Method::GET, "/api/me/sessions".into(), Value::Null, |this, reply| {
            let items = list(&reply, "sessions").iter().map(|row| SessionItem {
                id: id(row) as i32,
                label: if text(row, "device").is_empty() { "Aparelho sem nome" } else { text(row, "device") }.into(),
                note: match (int(row, "current"), int(row, "seen_at")) {
                    (1, _) => "Este computador".into(),
                    (_, 0) => String::new(),
                    (_, at) => format!("Usado em {}", view::when(at).format("%d/%m/%Y às %H:%M")),
                }
                .into(),
                current: int(row, "current") == 1,
            });
            view::sync(&this.lists.sessions, items.collect());
        });
    }

    /// Sem posição, desconecta todos os outros.
    fn end_sessions(&self, index: Option<usize>) {
        let path = match index {
            None => "/api/me/sessions".into(),
            Some(index) => {
                let Some(session) = slint::Model::row_data(&*self.lists.sessions, index) else { return };
                format!("/api/me/sessions/{}", session.id)
            }
        };
        self.act(Method::DELETE, path, Value::Null, |this, _| this.load_sessions());
    }

    pub(super) fn show_privacy(&self, home: &Home, mine: &Value) {
        let at = |choices: &[&str], field: &str| choices.iter().position(|choice| *choice == text(mine, field)).unwrap_or(0) as i32;
        home.set_username(text(mine, "username").into());
        home.set_talk_from(at(&TALK_FROM, "talk_from"));
        home.set_ask_from(at(&ASK_FROM, "ask_from"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_needs_a_companion_and_never_steals_from_writing() {
        assert_eq!(combination(KeyCode::KeyM, (true, true, false)).as_deref(), Some(SHORTCUTS[3].1));
        assert_eq!(combination(KeyCode::ControlLeft, (true, false, false)), None);
        assert!(refusal("KeyM").is_some() && refusal("Shift+KeyM").is_some() && refusal("Ctrl+KeyC").is_some());
        assert!(refusal("F9").is_none() && refusal("Ctrl+Shift+KeyC").is_none() && refusal("Fn").is_some());
        assert_eq!((shown("Ctrl+Shift+KeyM"), shown("Alt+ArrowUp"), shown("")), ("Ctrl + Shift + M".into(), "Alt + Seta para cima".into(), "Nenhum".into()));
    }
}
