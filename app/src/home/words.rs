//! O que acontece dentro do texto: sugestões depois do `@` e cliques em links, nomes e spoilers.

use super::*;
use crate::markup::Named;
use crate::mentions::{EVERYONE, is_word};

const MOST: usize = 6;

/// Sugestões abertas: onde começa e termina o que elas trocam, e o que cada uma escreve.
#[derive(Default)]
pub(super) struct Offer {
    from: usize,
    to: usize,
    words: Vec<String>,
}

/// O que está escrito entre a marca, `@` ou `:`, e o cursor.
fn typed(text: &str, cursor: usize, mark: char) -> Option<(usize, &str)> {
    let written = text.get(..cursor)?;
    let at = written.rfind(mark)?;
    let word = &written[at + 1..];
    let glued = written[..at].chars().next_back().is_some_and(is_word);
    (!glued && !word.contains(char::is_whitespace)).then_some((at, word))
}

/// Alguma palavra do nome começa com o que foi digitado.
fn matches(name: &str, typed: &str) -> bool {
    let (name, typed) = (name.to_lowercase(), typed.to_lowercase());
    name.starts_with(&typed) || name.split_whitespace().any(|word| word.starts_with(&typed))
}

impl Mesinha {
    pub(super) fn offer(&self, side: bool, body: &str, cursor: usize) {
        let mut items = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            state.offer = Offer::default();
            if let Some((from, word)) = typed(body, cursor, '@') {
                let everyone = state.channel_perms() & MANAGE_MESSAGES != 0;
                let named = view::named(&state.detail);
                let wanted = |who: &&Named| {
                    who.person != state.me && (who.key != EVERYONE || who.person != 0 || everyone) && (matches(&who.key, word) || matches(&who.shown, word))
                };
                let found: Vec<&Named> = named.iter().filter(wanted).take(MOST).collect();
                items = found.iter().map(|who| HintItem {
                    person: who.person as i32,
                    name: who.shown.as_str().into(),
                    detail: if who.person != 0 { who.key.as_str() } else if who.key == EVERYONE { "Chama quem vê este canal" } else { "Cargo" }.into(),
                    color: view::color(&who.color),
                    ..Default::default()
                }).collect();
                state.offer = Offer { from, to: cursor, words: found.iter().map(|who| format!("@{} ", who.key)).collect() };
            } else if let Some((from, word)) = typed(body, cursor, ':').filter(|(_, word)| word.len() > 1) {
                let own = state.own(false).filter(|emoji| text(emoji, "name").contains(&word.to_lowercase()));
                let own = own.map(|emoji| HintItem { own: id(emoji) as i32, name: format!(":{}:", text(emoji, "name")).into(), ..Default::default() });
                let common = picker::common(word).map(|(emoji, names)| HintItem {
                    glyph: emoji.into(),
                    name: names.split(' ').next().unwrap_or_default().into(),
                    ..Default::default()
                });
                items = own.chain(common).take(MOST).collect();
                let words = items.iter().map(|item| format!("{} ", if item.own != 0 { &item.name } else { &item.glyph })).collect();
                state.offer = Offer { from, to: cursor, words };
            }
        }
        view::sync(&self.lists.hints, items);
        self.home(|home| home.set_hint_side(side));
    }

    pub(super) fn close_offer(&self) {
        self.state.borrow_mut().offer = Offer::default();
        self.lists.hints.set_vec(Vec::new());
    }

    /// Troca o que foi digitado pela sugestão e diz à tela onde fica o cursor.
    pub(super) fn complete(&self, index: usize, body: &str) -> String {
        let offer = take(&mut self.state.borrow_mut().offer);
        self.lists.hints.set_vec(Vec::new());
        let (Some(word), Some(start), Some(end)) = (offer.words.get(index), body.get(..offer.from), body.get(offer.to..)) else { return body.into() };
        self.home(|home| home.set_hint_cursor((start.len() + word.len()) as i32));
        format!("{start}{word}{}", end.strip_prefix(' ').unwrap_or(end))
    }

    /// Põe um emoji onde está o cursor.
    pub(super) fn insert(&self, body: &str, cursor: usize, word: &str) -> String {
        self.used(word);
        let (start, end) = body.split_at_checked(cursor).unwrap_or((body, ""));
        self.home(|home| home.set_hint_cursor((start.len() + word.len()) as i32));
        format!("{start}{word}{end}")
    }

    /// Clique dentro de uma mensagem. Só endereços da web saem do programa.
    pub(super) fn follow(&self, link: &str) {
        if let Some(person) = link.strip_prefix("pessoa:").and_then(|person| person.parse().ok()) {
            let known = {
                let state = self.state.borrow();
                person != state.me && state.person(person).is_some()
            };
            if known {
                self.open_panel(Panel::Person, person);
            }
        } else if let Some(message) = link.strip_prefix("segredo:").and_then(|message| message.parse().ok()) {
            self.state.borrow_mut().revealed.insert(message);
            self.paint();
        } else if let Some(code) = link.strip_prefix(self.invite_link("").as_str()) {
            self.open_panel(Panel::Join, 0);
            self.home(|home| home.set_join_code(code.into()));
        } else if link.starts_with("https://") || link.starts_with("http://") {
            if !crate::tray::browse(link) {
                self.tell("Não foi possível abrir o navegador.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_start_at_the_last_loose_at_sign() {
        assert_eq!(typed("oi @an", 6, '@'), Some((3, "an")));
        assert_eq!(typed("oi @", 4, '@'), Some((3, "")));
        assert_eq!(typed("(@an) fim", 4, '@'), Some((1, "an")));
        for (text, cursor) in [("oi @ana e", 9), ("a@b", 3), ("oi", 2), ("é@", 1)] {
            assert_eq!(typed(text, cursor, '@'), None, "{text}");
        }
        assert!(matches("Ana Clara", "cl") && matches("Érica", "ér") && !matches("Ana", "na"));
    }
}
