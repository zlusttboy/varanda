//! Moderação, convites, robôs e webhooks vistos pela janela.

use super::*;
use crate::view::{BAN, KICK, MUTE};

/// Tempos de silêncio em minutos, na ordem da lista da tela.
const TIMES: [i64; 5] = [10, 60, 1440, 10_080, 40_320];

/// Endereço da lista do painel e o nome dela na resposta.
fn ledger(panel: Panel) -> Option<(&'static str, &'static str)> {
    match panel {
        Panel::Bans => Some(("/bans", "bans")),
        Panel::Invites => Some(("/invites", "invites")),
        Panel::Audit => Some(("/audit", "entries")),
        Panel::Bots => Some(("/bots", "bots")),
        _ => None,
    }
}

impl State {
    /// Posição do cargo mais alto, como o servidor conta.
    fn rank(&self, person: i64) -> i64 {
        if int(&self.detail["space"], "owner_id") == person {
            return i64::MAX;
        }
        let held = list(&self.detail, "memberRoles");
        let has = |role: &&Value| held.iter().any(|row| int(row, "role_id") == id(role) && int(row, "user_id") == person);
        list(&self.detail, "roles").iter().filter(has).map(|role| int(role, "position")).max().unwrap_or(0)
    }

    pub(super) fn holds_role(&self, role: i64, person: i64) -> bool {
        list(&self.detail, "memberRoles").iter().any(|row| int(row, "role_id") == role && int(row, "user_id") == person)
    }

    /// O que dá para fazer com a pessoa, entre expulsar, banir e silenciar. O servidor confere de novo.
    pub(super) fn powers(&self, person: i64) -> i64 {
        let here = !self.direct && find(list(&self.detail, "members"), person).is_some();
        if here && self.rank(person) < self.rank(self.me) { int(&self.detail, "perms") & (KICK | BAN | MUTE) } else { 0 }
    }

    /// Quem pode receber o servidor.
    pub(super) fn heirs(&self) -> impl Iterator<Item = &Value> {
        list(&self.detail, "members").iter().filter(|member| id(member) != self.me && int(member, "bot") == 0)
    }
}

impl Mesinha {
    fn panel(&self) -> Panel {
        let mut panel = Panel::None;
        self.home(|home| panel = home.get_panel());
        panel
    }

    /// Lista de um painel de moderação: do começo, ou o que vem depois do que já está na tela.
    pub(super) fn load_ledger(&self, more: bool) {
        let panel = self.panel();
        let Some((path, field)) = ledger(panel) else { return };
        let last = self.state.borrow().ledger.last().map_or(0, id);
        let path = if more { format!("{path}?before={last}") } else { path.to_owned() };
        self.act(Method::GET, self.space_path(&path), Value::Null, move |this, reply| {
            if this.panel() != panel {
                return;
            }
            let mut state = this.state.borrow_mut();
            if !more {
                state.ledger.clear();
            }
            state.ledger.extend_from_slice(list(&reply, field));
            state.ledger_more = reply["more"] == true;
            state.ledger_loaded = true;
        });
    }

    /// Esvazia a lista ao abrir um painel.
    pub(super) fn open_ledger(&self, panel: Panel) {
        self.home(|home| {
            home.set_secret(Default::default());
            home.set_bot_name(Default::default());
        });
        if ledger(panel).is_some() {
            self.load_ledger(false);
        }
    }

    /// O botão da linha: tirar o banimento, cancelar o convite ou apagar o robô.
    pub(super) fn strike(&self, index: usize) {
        let panel = self.panel();
        let Some(row) = self.state.borrow().ledger.get(index).cloned() else { return };
        let path = match panel {
            Panel::Bans => self.space_path(&format!("/bans/{}", id(&row))),
            Panel::Invites => format!("/api/invites/{}", text(&row, "code")),
            Panel::Bots => return self.ask("bot", id(&row)),
            _ => return,
        };
        self.act(Method::DELETE, path, Value::Null, |this, _| this.load_ledger(false));
    }

    /// `job` 0 é um robô; os outros são webhooks, na ordem dos canais de texto.
    pub(super) fn create_bot(&self, name: &str, job: i32) {
        let channel = (job as usize).checked_sub(1).and_then(|index| self.state.borrow().written().nth(index).map(id));
        let body = json!({ "name": name, "channelId": channel });
        self.act(Method::POST, self.space_path("/bots"), body, move |this, reply| {
            let token = text(&reply, "token");
            let secret = if channel.is_some() { this.api.url(&format!("/api/webhooks/{token}")) } else { token.to_owned() };
            this.home(|home| {
                home.set_secret(secret.into());
                home.set_secret_hook(channel.is_some());
                home.set_bot_name(Default::default());
            });
            this.load_ledger(false);
        });
    }

    /// Fora da lista de tempos, encerra o silêncio.
    pub(super) fn hush(&self, index: i32) {
        let minutes = usize::try_from(index).ok().and_then(|index| TIMES.get(index)).copied().unwrap_or(0);
        let path = self.space_path(&format!("/mutes/{}", self.state.borrow().target));
        self.act(Method::PUT, path, json!({ "minutes": minutes }), |_, _| {});
    }

    /// Quando o silêncio da própria pessoa acaba, ela volta a poder escrever sem reabrir nada.
    pub(super) fn await_voice(&self) {
        let until = {
            let state = self.state.borrow();
            find(list(&state.detail, "members"), state.me).map_or(0, |member| int(member, "muted_until"))
        };
        if let Ok(left) = u64::try_from(until - Local::now().timestamp_millis()) {
            let this = self.clone();
            Timer::single_shot(Duration::from_millis(left + 1000), move || this.refresh_space());
        }
    }

    pub(super) fn paint_moderation(&self, home: &Home, panel: Panel, state: &State) {
        match panel {
            Panel::Person => {
                let powers = state.powers(state.target);
                let person = state.person(state.target).unwrap_or(&Value::Null);
                let until = int(person, "muted_until");
                let muted = powers & MUTE != 0 && until > Local::now().timestamp_millis();
                home.set_may_mute(powers & MUTE != 0);
                home.set_may_kick(powers & KICK != 0);
                home.set_may_ban(powers & BAN != 0);
                home.set_target_bot(int(person, "bot") == 1);
                home.set_target_muted(if muted { view::when(until).format("%d/%m às %H:%M").to_string() } else { String::new() }.into());
            }
            Panel::Bots => {
                let places = state.written().map(|channel| format!("Webhook que só escreve em {}", text(channel, "name")));
                let jobs = std::iter::once("Robô que lê e escreve nos canais".to_owned()).chain(places);
                home.set_jobs(ModelRc::new(jobs.map(SharedString::from).collect::<VecModel<_>>()));
            }
            _ => {}
        }
        if ledger(panel).is_some() {
            view::sync(&self.lists.ledger, state.ledger.iter().map(|row| {
                let item = view::ledger(panel, row, &state.detail);
                if panel == Panel::Invites && self.has("streamer") { LedgerItem { title: "Código escondido".into(), ..item } } else { item }
            }).collect());
            home.set_ledger_loaded(state.ledger_loaded);
            home.set_ledger_more(state.ledger_more);
        }
    }
}
