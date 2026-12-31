//! Levar uma mensagem para outro canal ou conversa.

use super::*;

/// Linhas de uma vez; o resto se acha pelo nome.
const MOST: usize = 12;

#[derive(Default)]
pub(super) struct Forwarding {
    words: String,
    /// Canais dos servidores em que a pessoa pode escrever.
    channels: Vec<Value>,
    /// Para onde esta mensagem já foi.
    sent: HashSet<i64>,
    /// Canal de cada linha.
    rows: Vec<i64>,
}

impl Mesinha {
    pub(super) fn load_places(&self) {
        self.state.borrow_mut().forwarding = Forwarding::default();
        self.act(Method::GET, "/api/channels".into(), Value::Null, |this, reply| {
            this.state.borrow_mut().forwarding.channels = list(&reply, "channels").to_vec();
        });
    }

    pub(super) fn seek_place(&self, words: &str) {
        self.state.borrow_mut().forwarding.words = words.trim().to_lowercase();
        self.paint();
    }

    pub(super) fn paint_forward(&self, home: &Home, state: &mut State) {
        let words = &state.forwarding.words;
        let open = state.directs.iter().filter(|direct| int(direct, "perms") & SEND != 0);
        let talks = open.map(|direct| (int(direct, "channel_id"), view::direct_name(direct, state.me), "Conversa"));
        let channels = state.forwarding.channels.iter().map(|row| (id(row), text(row, "name").to_owned(), text(row, "space")));
        // O nome do servidor também serve para achar.
        let fits = |(_, name, place): &(i64, String, &str)| [name.as_str(), place].iter().any(|text| text.to_lowercase().contains(words));
        let found: Vec<_> = talks.chain(channels).filter(fits).take(MOST).collect();
        let items = found.iter().map(|(channel, name, place)| FindItem {
            label: name.as_str().into(),
            note: (*place).into(),
            done: state.forwarding.sent.contains(channel),
        });
        view::sync(&self.lists.finds, items.collect());
        let message = state.message(state.target).map(|message| view::summary(message, &view::named(&state.detail))).unwrap_or_default();
        home.set_target_detail(message.into());
        let rows = found.into_iter().map(|(channel, ..)| channel).collect();
        state.forwarding.rows = rows;
    }

    pub(super) fn forward(&self, index: usize) {
        let (message, channel) = {
            let state = self.state.borrow();
            let Some(channel) = state.forwarding.rows.get(index).copied().filter(|channel| !state.forwarding.sent.contains(channel)) else { return };
            (state.target, channel)
        };
        let body = json!({ "channelId": channel, "nonce": new_nonce() });
        self.act(Method::POST, format!("/api/messages/{message}/forward"), body, move |this, _| {
            this.state.borrow_mut().forwarding.sent.insert(channel);
        });
    }
}
