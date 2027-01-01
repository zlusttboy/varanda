//! O que fica para depois: favoritas, lembretes, mensagens agendadas e a caixa de entrada.

use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};

use super::*;
use crate::{InboxItem, ResultItem};

/// Listas da caixa de entrada, na ordem das abas.
const TABS: [&str; 4] = ["unread", "mentions", "saved", "scheduled"];
const UNREAD: usize = 0;
const MENTIONS: usize = 1;
const SAVED: usize = 2;
const UNCLEAR: &str = "Escreva um dia como 24/12 e uma hora como 20:30, que ainda não tenham passado.";

fn local(moment: NaiveDateTime) -> Option<DateTime<Local>> {
    Local.from_local_datetime(&moment).earliest()
}

/// Horários prontos, na ordem do menu.
pub(super) fn presets(now: DateTime<Local>) -> Vec<(&'static str, DateTime<Local>)> {
    let soon = [("Em 20 minutos", 20), ("Em 1 hora", 60), ("Em 3 horas", 180)].map(|(label, minutes)| (label, now + chrono::Duration::minutes(minutes)));
    let today = now.date_naive();
    let monday = 7 - u64::from(today.weekday().num_days_from_monday());
    // No domingo, amanhã já é segunda.
    let days = [("Amanhã às 9h", 1), ("Segunda às 9h", monday)].into_iter().take(if monday == 1 { 1 } else { 2 });
    let mornings = days.filter_map(|(label, days)| Some((label, local((today + Days::new(days)).and_hms_opt(9, 0, 0)?)?)));
    soon.into_iter().chain(mornings).collect()
}

/// Dia como "24/12", "24/12/2027", "hoje" ou "amanhã", e hora como "20:30", "20h30" ou "20h".
/// Sem o ano, vale a próxima vez que o dia chega.
pub(super) fn moment(day: &str, hour: &str, now: DateTime<Local>) -> Option<DateTime<Local>> {
    let numbers = |text: &str| -> Option<Vec<u32>> { text.split(|c: char| !c.is_ascii_digit()).filter(|part| !part.is_empty()).map(|part| part.parse().ok()).collect() };
    let time = match numbers(hour)?[..] {
        [hour] => NaiveTime::from_hms_opt(hour, 0, 0)?,
        [hour, minute] => NaiveTime::from_hms_opt(hour, minute, 0)?,
        _ => return None,
    };
    let today = now.date_naive();
    let parts = numbers(day)?;
    let date = match (parts.as_slice(), day.trim().to_lowercase().as_str()) {
        ([], "" | "hoje") => today,
        ([], "amanhã" | "amanha") => today + Days::new(1),
        ([day, month], _) => {
            let this = NaiveDate::from_ymd_opt(today.year(), *month, *day).filter(|date| *date >= today);
            this.or_else(|| NaiveDate::from_ymd_opt(today.year() + 1, *month, *day))?
        }
        ([day, month, year], _) => NaiveDate::from_ymd_opt(if *year < 100 { 2000 + *year } else { *year } as i32, *month, *day)?,
        _ => return None,
    };
    local(date.and_time(time)).filter(|at| *at > now)
}

fn said(at: i64) -> String {
    view::when(at).format("%d/%m às %H:%M").to_string()
}

impl State {
    pub(super) fn is_saved(&self, message: i64) -> bool {
        find(list(&self.inbox, TABS[SAVED]), message).is_some()
    }

    /// Linhas de uma aba, sem quem a pessoa ignora.
    fn letters(&self, tab: usize, ignored: &HashSet<i64>) -> Vec<&Value> {
        let rows = list(&self.inbox, TABS.get(tab).copied().unwrap_or_default());
        rows.iter().filter(|row| tab > MENTIONS || !ignored.contains(&int(row, "author_id"))).collect()
    }
}

impl Mesinha {
    fn ignored(&self) -> HashSet<i64> {
        self.settings.borrow().marks.get("ignored").cloned().unwrap_or_default()
    }

    pub(super) fn load_inbox(&self) {
        let this = self.clone();
        self.spawn(async move {
            // Se falhar, abrir a caixa ou a próxima conexão tenta de novo.
            let Ok(reply) = this.call(Method::GET, "/api/inbox".into(), Value::Null).await else { return };
            {
                let mut state = this.state.borrow_mut();
                if state.me == 0 {
                    return;
                }
                state.inbox = reply;
            }
            this.paint();
        });
    }

    pub(super) fn paint_inbox(&self, home: &Home, state: &State) {
        let ignored = self.ignored();
        let names = ["Não lidas", "Menções", "Favoritas", "Agendadas"];
        let tabs = names.iter().enumerate().map(|(tab, name)| match state.letters(tab, &ignored).len() {
            0 => (*name).into(),
            many => format!("{name} ({many})").into(),
        });
        home.set_inbox_tabs(ModelRc::new(tabs.collect::<VecModel<SharedString>>()));
        home.set_inbox_ready(!state.inbox.is_null());
        let tab = home.get_inbox_tab().max(0) as usize;
        let items = state.letters(tab, &ignored).into_iter().map(|row| {
            let place = &row["place"];
            let space = int(place, "spaceId");
            let detail = if space == state.space { &state.detail } else { &Value::Null };
            let result = view::result(row, detail);
            let direct = find(&state.directs, space).filter(|_| place["direct"] == true);
            let place = match direct {
                Some(direct) => view::direct_name(direct, state.me),
                None if place["direct"] == true => "Conversa direta".into(),
                None => format!("{} em {}", text(place, "channel"), text(place, "space")),
            };
            let (author, time, action) = match tab {
                UNREAD => (result.author, result.time, "Marcar como lido"),
                MENTIONS => (result.author, result.time, ""),
                SAVED if row["remind_at"].is_i64() => (result.author, format!("lembrete em {}", said(int(row, "remind_at"))).into(), "Tirar das favoritas"),
                SAVED => (result.author, result.time, "Tirar das favoritas"),
                _ if int(row, "refused") == 1 => ("Não foi enviada".into(), "você não pode mais escrever lá".into(), "Apagar"),
                _ => (format!("Sai em {}", said(int(row, "send_at"))).into(), "".into(), "Apagar"),
            };
            let place = if time.is_empty() || place.is_empty() { place } else { format!("{place}, {time}") };
            InboxItem { result: ResultItem { author, place: "".into(), time: place.into(), ..result }, action: action.into() }
        });
        view::sync(&self.lists.letters, items.collect());
    }

    fn letter(&self, index: usize) -> Option<(usize, Value)> {
        let mut tab = 0;
        self.home(|home| tab = home.get_inbox_tab().max(0) as usize);
        let state = self.state.borrow();
        state.letters(tab, &self.ignored()).get(index).map(|row| (tab, (*row).clone()))
    }

    pub(super) fn open_letter(&self, index: usize) {
        let Some((tab, row)) = self.letter(index) else { return };
        self.close_panel();
        let place = (row["place"]["direct"] == true, int(&row["place"], "spaceId"), int(&row, "channel_id"));
        // A agendada ainda não está na conversa.
        let message = if tab > SAVED { 0 } else { id(&row) };
        self.go_to_message(place, int(&row, "thread_id"), message);
    }

    /// O botão da linha: marcar o canal como lido, tirar das favoritas ou apagar a agendada.
    pub(super) fn strike_letter(&self, index: usize) {
        let Some((tab, row)) = self.letter(index) else { return };
        match tab {
            UNREAD => self.clear_unread(&[int(&row, "channel_id")]),
            SAVED => self.keep_message(id(&row), false),
            MENTIONS => {}
            _ => self.act(Method::DELETE, format!("/api/scheduled/{}", id(&row)), Value::Null, |this, _| this.load_inbox()),
        }
    }

    pub(super) fn read_everything(&self) {
        let channels: HashSet<i64> = self.state.borrow().letters(UNREAD, &self.ignored()).iter().map(|row| int(row, "channel_id")).collect();
        self.clear_unread(&channels.into_iter().collect::<Vec<_>>());
    }

    fn clear_unread(&self, channels: &[i64]) {
        if let Some(rows) = self.state.borrow_mut().inbox[TABS[UNREAD]].as_array_mut() {
            rows.retain(|row| !channels.contains(&int(row, "channel_id")));
        }
        channels.iter().for_each(|channel| self.state.borrow_mut().seen(*channel));
        self.paint();
        let (this, channels) = (self.clone(), channels.to_vec());
        self.spawn(async move {
            for channel in channels {
                // Se falhar, ela volta como não lida.
                let _ = this.call(Method::POST, format!("/api/channels/{channel}/read"), json!({ "messageId": menus::ALL_READ })).await;
            }
            this.refresh_spaces();
            this.refresh_circle();
            this.load_inbox();
        });
    }

    pub(super) fn keep_message(&self, message: i64, keep: bool) {
        let method = if keep { Method::PUT } else { Method::DELETE };
        self.act(method, format!("/api/saved/{message}"), json!({}), move |this, _| {
            this.tell(if keep { "Favoritada. Veja na caixa de entrada." } else { "Saiu das favoritas." });
            this.load_inbox();
        });
    }

    pub(super) fn remind(&self, message: i64, at: DateTime<Local>) {
        let at = at.timestamp_millis();
        self.act(Method::PUT, format!("/api/saved/{message}"), json!({ "remindAt": at }), move |this, _| {
            this.close_panel();
            this.tell(&format!("Lembrete marcado para {}.", said(at)));
            this.load_inbox();
        });
    }

    /// Preenche o dia e a hora com um dos horários prontos.
    pub(super) fn pick_preset(&self, index: usize) {
        let Some((_, at)) = presets(Local::now()).get(index).copied() else { return };
        self.home(|home| {
            home.set_error(Default::default());
            home.set_later_day(at.format("%d/%m").to_string().into());
            home.set_later_hour(at.format("%H:%M").to_string().into());
        });
    }

    /// Agenda o que está escrito ou, com uma mensagem como alvo, marca o lembrete dela.
    pub(super) fn set_later(&self, day: &str, hour: &str) {
        let Some(at) = moment(day, hour, Local::now()) else { return self.home(|home| home.set_error(UNCLEAR.into())) };
        let (message, channel) = (self.state.borrow().target, self.state.borrow().channel);
        if message != 0 {
            return self.remind(message, at);
        }
        let mut body = SharedString::default();
        self.home(|home| body = home.get_draft());
        let at = at.timestamp_millis();
        self.act(Method::POST, format!("/api/channels/{channel}/scheduled"), json!({ "body": body.as_str(), "at": at }), move |this, _| {
            this.close_panel();
            // A pessoa pode ter mudado de canal enquanto a resposta vinha.
            if this.state.borrow().channel == channel {
                this.show_text(false, "");
            }
            this.tell(&format!("Mensagem agendada para {}.", said(at)));
            this.load_inbox();
        });
    }

    pub fn heard_reminder(&self, event: &Value) {
        self.load_inbox();
        self.cue("mensagem");
        if self.has("streamer") {
            return self.tell("Um lembrete seu chegou. A mensagem está nas favoritas.");
        }
        let title = format!("Lembrete da mensagem de {}", text(event, "author"));
        let body = markup::plain(text(event, "body"), &[]);
        let body = if body.is_empty() { "Arquivo" } else { body.as_str() };
        if self.awake.get() {
            return self.tell(&format!("{title}: {}", body.chars().take(120).collect::<String>()));
        }
        self.state.borrow_mut().alerted = Alerted {
            direct: event["direct"] == true,
            space: int(event, "spaceId"),
            channel: int(event, "channelId"),
            thread: int(event, "threadId"),
            message: int(event, "messageId"),
        };
        self.alert(&title, body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_and_an_hour_become_a_moment_that_has_not_passed() {
        let at = |text: &str| local(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()).unwrap();
        // Uma quinta-feira.
        let now = at("2026-12-31 15:00");
        for (day, hour, wanted) in [
            ("31/12", "20:30", "2026-12-31 20:30"),
            ("", "18h", "2026-12-31 18:00"),
            ("Amanhã", "9h05", "2027-01-01 09:05"),
            ("24/12", "20:30", "2027-12-24 20:30"),
            ("5/1/27", "8", "2027-01-05 08:00"),
        ] {
            assert_eq!(moment(day, hour, now), Some(at(wanted)), "{day} {hour}");
        }
        for (day, hour) in [("31/12", "14:00"), ("31/02", "10:00"), ("ontem", "10:00"), ("1/1/2020", "10:00"), ("hoje", "25:00"), ("hoje", ""), ("1/2/3/4", "10:00")] {
            assert_eq!(moment(day, hour, now), None, "{day} {hour}");
        }
        let times = |now| presets(now).into_iter().map(|(_, at)| at).collect::<Vec<_>>();
        assert_eq!(times(now)[3..], [at("2027-01-01 09:00"), at("2027-01-04 09:00")]);
        assert_eq!(times(at("2027-01-03 10:00"))[3..], [at("2027-01-04 09:00")]);
    }
}
