//! O quadro de emojis, figurinhas e GIFs guardados.

use super::*;

const NAMES: &str = include_str!("../nomes-emojis.txt");
/// Medidas do quadro: emojis por linha, lado de cada um e vão entre as partes.
const ACROSS: usize = 10;
const SIDE: i32 = 36;
const GAP: i32 = 9;

/// Sem acento e minúsculo, como os nomes estão escritos.
fn fold(text: &str) -> String {
    let plain = |letter: char| match letter {
        'á' | 'à' | 'â' | 'ã' => 'a',
        'é' | 'ê' => 'e',
        'í' => 'i',
        'ó' | 'ô' | 'õ' => 'o',
        'ú' => 'u',
        'ç' => 'c',
        letter => letter,
    };
    text.to_lowercase().chars().map(plain).collect()
}

/// Emojis comuns em que alguma palavra do nome começa com o que foi digitado, e o nome.
pub(super) fn common(words: &str) -> impl Iterator<Item = (&'static str, &'static str)> {
    let words: Vec<String> = fold(words).split_whitespace().map(str::to_owned).collect();
    let known = NAMES.lines().filter_map(|line| line.split_once(' '));
    known.filter(move |(_, names)| words.iter().all(|word| names.split(' ').any(|name| name.starts_with(word.as_str()))))
}

/// Põe cada parte no quadro. Devolve também a altura dele.
fn lay(parts: Vec<Vec<PickItem>>) -> (Vec<PickItem>, i32) {
    let (mut items, mut top) = (Vec::new(), 0);
    for part in parts.into_iter().filter(|part| !part.is_empty()) {
        if top > 0 {
            top += GAP;
        }
        let rows = part.len().div_ceil(ACROSS) as i32;
        items.extend(part.into_iter().enumerate().map(|(index, item)| PickItem {
            column: (index % ACROSS) as i32,
            top: top + (index / ACROSS) as i32 * SIDE,
            ..item
        }));
        top += rows * SIDE;
    }
    (items, top)
}

pub(super) fn is_gif(file: &Value) -> bool {
    text(file, "type") == "image/gif" && file["preview"] == true
}

impl State {
    /// Emojis do servidor aberto ou, com `stickers`, as figurinhas.
    pub(super) fn own(&self, stickers: bool) -> impl Iterator<Item = &Value> {
        list(&self.detail, "emojis").iter().filter(move |emoji| (int(emoji, "sticker") == 1) == stickers)
    }
}

impl Mesinha {
    pub(super) fn bind_picker(&self, home: &Home) {
        home.set_palette(self.lists.palette.clone().into());
        home.set_stickers(self.lists.stickers.clone().into());
        home.set_gifs(self.lists.gifs.clone().into());
        let this = self.clone();
        home.on_look_for_emoji(move |words| this.look_for_emoji(&words));
        let this = self.clone();
        home.on_send_sticker(move |side, name| this.send_sticker(side, &name));
        let this = self.clone();
        home.on_send_gif(move |side, file| this.send_gif(side, &file));
    }

    /// Sem palavras: os mais usados, os do servidor e todos os outros.
    fn look_for_emoji(&self, words: &str) {
        let (items, height) = {
            let (state, settings) = (self.state.borrow(), self.settings.borrow());
            let plain = |(emoji, names): (&str, &str)| PickItem { text: emoji.into(), label: names.into(), ..Default::default() };
            let mine = |emoji: &Value| PickItem {
                text: format!(":{}:", text(emoji, "name")).into(),
                label: text(emoji, "name").into(),
                own: id(emoji) as i32,
                ..Default::default()
            };
            let every = || state.own(false).map(mine).chain(common("").map(plain));
            let wanted = fold(words.trim());
            lay(if wanted.is_empty() {
                let mut used: Vec<(&String, &i32)> = settings.emojis.iter().collect();
                used.sort_by_key(|(emoji, count)| (-**count, *emoji));
                // Um emoji de outro servidor não aparece aqui.
                let used = used.into_iter().filter_map(|(emoji, _)| every().find(|item| item.text == emoji.as_str()));
                vec![used.take(ACROSS).collect(), state.own(false).map(mine).collect(), common("").map(plain).collect()]
            } else {
                let own = state.own(false).filter(|emoji| text(emoji, "name").contains(&wanted)).map(mine);
                vec![own.chain(common(&wanted).map(plain)).collect()]
            })
        };
        view::sync(&self.lists.palette, items);
        self.home(|home| home.set_palette_height(height));
    }

    /// Conta o uso, para os preferidos virem primeiro.
    pub(super) fn used(&self, emoji: &str) {
        let mut settings = self.settings.borrow_mut();
        let count = settings.emojis.entry(emoji.to_owned()).or_default();
        *count = count.saturating_add(1);
        settings.save();
    }

    fn send_sticker(&self, side: bool, name: &str) {
        // Mandar uma figurinha não pode trocar o texto da mensagem em edição.
        self.stop_editing();
        self.send(side, &format!(":{name}:"));
    }

    fn send_gif(&self, side: bool, file: &str) {
        let (channel, body) = {
            let mut state = self.state.borrow_mut();
            let (channel, thread) = state.key(side);
            let reply = take(&mut state.draft(side).reply);
            let thread = Some(thread).filter(|thread| *thread != 0);
            (channel, json!({ "copies": [file], "nonce": new_nonce(), "replyTo": reply["id"], "thread": thread }))
        };
        self.paint();
        let this = self.clone();
        self.spawn(async move {
            match this.call(Method::POST, format!("/api/channels/{channel}/messages"), body).await {
                Ok(reply) => this.state.borrow_mut().upsert(&reply["message"]),
                Err(message) => this.tell(&message),
            }
            this.paint();
        });
    }

    pub(super) fn load_gifs(&self) {
        let this = self.clone();
        self.spawn(async move {
            // Se falhar, a próxima conexão tenta de novo.
            let Ok(reply) = this.call(Method::GET, "/api/gifs".into(), Value::Null).await else { return };
            this.state.borrow_mut().gifs = list(&reply, "gifs").to_vec();
            this.paint();
        });
    }

    pub(super) fn keep_gif(&self, file: &str, keep: bool) {
        let (this, path) = (self.clone(), format!("/api/gifs/{file}"));
        self.spawn(async move {
            match this.call(if keep { Method::PUT } else { Method::DELETE }, path, Value::Null).await {
                Ok(_) => {
                    this.tell(if keep { "GIF guardado." } else { "GIF tirado dos guardados." });
                    this.load_gifs();
                }
                Err(message) => this.tell(&message),
            }
        });
    }

    pub(super) fn paint_picker(&self, state: &State) {
        let item = |emoji: &Value| EmojiItem { id: id(emoji) as i32, name: text(emoji, "name").into(), sticker: int(emoji, "sticker") == 1 };
        view::sync(&self.lists.emojis, state.own(false).chain(state.own(true)).map(item).collect());
        view::sync(&self.lists.stickers, state.own(true).map(item).collect());
        let gifs = state.gifs.iter().map(|file| FileItem {
            id: text(file, "id").into(),
            name: text(file, "name").into(),
            photo: file["preview"] == true,
            picture: state.pictures.get(text(file, "id")).cloned().flatten().unwrap_or_default(),
            ..Default::default()
        });
        view::sync(&self.lists.gifs, gifs.collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_emoji_has_a_name_and_is_found_without_accents() {
        assert!(NAMES.lines().map(|line| line.split_once(' ').unwrap().0).eq(EMOJIS.split_whitespace()));
        let found = |words: &str| common(words).map(|(emoji, _)| emoji).collect::<Vec<_>>();
        assert_eq!((found("FOGO"), found("Coração roxo"), found("caçarola")), (vec!["🔥"], vec!["💜"], vec![]));
    }

    #[test]
    fn each_part_of_the_board_starts_on_a_new_line() {
        let part = |count: usize| vec![PickItem::default(); count];
        let (items, height) = lay(vec![part(2), part(0), part(11)]);
        let places: Vec<(i32, i32)> = items.iter().map(|item| (item.column, item.top)).collect();
        assert_eq!((places[1], places[2], places[12], height), ((1, 0), (0, SIDE + GAP), (0, SIDE * 2 + GAP), SIDE * 3 + GAP));
    }
}
