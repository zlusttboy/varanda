//! Os GIFs que estão à vista andam; os outros esperam parados, sem gastar processador.

use std::sync::Arc;

use tokio::sync::mpsc::channel;

use super::*;
use super::faces::Kind;
use crate::{art, moving};

/// Quantos andam ao mesmo tempo.
const MOST: usize = 6;
/// O que fica na memória para não baixar de novo.
const KEPT: usize = 48 * 1024 * 1024;
/// A chave de quem anda é o que ele mostra, a mensagem e se está no tópico: `arquivo|12|0` ou `figurinha:3|12|1`.
/// A da foto aberta na tela inteira é só `aberta:arquivo`.
const OPENED: &str = "aberta:";
const STICKER: &str = "figurinha:";
/// Foto e capa de alguém: `rosto:5:84@lugar` e `capa:5:300x108@lugar`, com o tamanho em pontos da tela.
/// O lugar é `cartao`, ou `mouse` enquanto ele está em cima.
const FACE: &str = "rosto:";
const BANNER: &str = "capa:";
const HOVER: &str = "@mouse";

#[derive(Default)]
pub(super) struct Motion {
    /// À vista na tela.
    wanted: HashSet<String>,
    /// Andando: a vez de cada um e o último quadro.
    playing: HashMap<String, (u64, Option<Image>)>,
    turn: u64,
    data: HashMap<String, Arc<Vec<u8>>>,
}

impl Motion {
    fn keep(&mut self, path: &str, data: Arc<Vec<u8>>) {
        if self.data.values().map(|data| data.len()).sum::<usize>() + data.len() > KEPT {
            self.data.clear();
        }
        self.data.insert(path.to_owned(), data);
    }
}

fn file_path(file: &str) -> String {
    format!("/api/files/{file}")
}

/// Corte de uma foto que se mexe: redondo, ou de capa com o tamanho dela.
#[derive(Clone, Copy)]
enum Cut {
    Round(u32),
    Banner(u32, u32),
}

fn cut(key: &str) -> Option<Cut> {
    let size = |rest: &str| rest.split(':').nth(1)?.split('@').next().map(str::to_owned);
    if let Some(rest) = key.strip_prefix(FACE) {
        return Some(Cut::Round(size(rest)?.parse().ok()?));
    }
    let size = size(key.strip_prefix(BANNER)?)?;
    let (width, height) = size.split_once('x')?;
    Some(Cut::Banner(width.parse().ok()?, height.parse().ok()?))
}

impl Cut {
    fn shape(self, frame: moving::Frame) -> Image {
        let Some(picture) = image::RgbaImage::from_raw(frame.width(), frame.height(), frame.as_bytes().to_vec()) else { return Image::default() };
        match self {
            Cut::Round(size) => art::photo(&picture, size.clamp(1, 512), size.clamp(1, 512), size as f32 / 2.0),
            Cut::Banner(width, height) => art::photo_banner(&picture, width.clamp(1, 2048), height.clamp(1, 1024), 16.0),
        }
    }
}

impl State {
    /// Se a mensagem dele ainda está na tela. Quem some junto com a conversa não avisa.
    fn still_shown(&self, key: &str, cards: bool) -> bool {
        let mut parts = key.split('|');
        match (parts.next().unwrap_or_default(), parts.next(), parts.next()) {
            (_, Some(message), side) => message.parse().is_ok_and(|message| self.talk(side == Some("1")).place(message).is_ok()),
            (key, ..) if key.starts_with(FACE) || key.starts_with(BANNER) => key.ends_with(HOVER) || cards,
            (opened, ..) => opened.strip_prefix(OPENED) == Some(self.shown.0.as_str()),
        }
    }
}

impl Mesinha {
    pub(super) fn bind_motion(&self, home: &Home) {
        let motion = self.motion.clone();
        home.on_frame(move |key, _| motion.borrow().playing.get(key.as_str()).and_then(|(_, frame)| frame.clone()).unwrap_or_default());
        let this = self.clone();
        home.on_play(move |key, on| {
            {
                let mut motion = this.motion.borrow_mut();
                if on && key.ends_with(HOVER) {
                    // Uma linha que sumiu debaixo do mouse não avisa que ele saiu.
                    motion.wanted.retain(|other| !other.ends_with(HOVER));
                }
                if on { motion.wanted.insert(key.into()) } else { motion.wanted.remove(key.as_str()) };
            }
            // A tela pede no meio do desenho; o trabalho fica para depois dele.
            let this = this.clone();
            Timer::single_shot(Duration::ZERO, move || this.drive());
        });
    }

    /// Começa os que apareceram e para os que saíram da vista. Com a janela atrás de outra, param todos.
    pub(super) fn drive(&self) {
        let mut still = false;
        let mut cards = false;
        self.home(|home| {
            still = home.get_still();
            cards = matches!(home.get_panel(), Panel::Person | Panel::Me | Panel::Outfit) || home.get_with_peer();
        });
        let (starting, stopped) = {
            let mut motion = self.motion.borrow_mut();
            if motion.wanted.is_empty() && motion.playing.is_empty() {
                return;
            }
            let Motion { wanted, playing, turn, .. } = &mut *motion;
            wanted.retain(|key| self.state.borrow().still_shown(key, cards));
            let on = self.awake.get() && !still && !self.has("no-gifs");
            let before = playing.len();
            playing.retain(|key, _| on && wanted.contains(key));
            let stopped = playing.len() < before;
            let room = if on { MOST.saturating_sub(playing.len()) } else { 0 };
            let starting: Vec<(String, u64)> = wanted.iter().filter(|key| !playing.contains_key(*key)).take(room).map(|key| {
                *turn += 1;
                (key.clone(), *turn)
            }).collect();
            starting.iter().for_each(|(key, turn)| drop(playing.insert(key.clone(), (*turn, None))));
            (starting, stopped)
        };
        if stopped {
            self.next_frame();
        }
        starting.into_iter().for_each(|(key, turn)| self.start(key, turn));
    }

    fn next_frame(&self) {
        self.home(|home| home.set_tick(home.get_tick().wrapping_add(1)));
    }

    fn mover_path(&self, key: &str) -> Option<String> {
        let shown = key.split('|').next().unwrap_or_default();
        if let Some(emoji) = shown.strip_prefix(STICKER) {
            let state = self.state.borrow();
            return Some(format!("/api/images/{}", text(find(list(&state.detail, "emojis"), emoji.parse().ok()?)?, "image")));
        }
        for (start, kind) in [(FACE, Kind::Person), (BANNER, Kind::Banner)] {
            if let Some(rest) = shown.strip_prefix(start) {
                let person = rest.split(':').next()?.parse().ok()?;
                return self.faces.borrow().moving(kind, person).map(|address| format!("/api/images/{address}"));
            }
        }
        Some(file_path(shown.strip_prefix(OPENED).unwrap_or(shown)))
    }

    fn start(&self, key: String, turn: u64) {
        let Some(path) = self.mover_path(&key) else { return };
        let this = self.clone();
        self.spawn(async move {
            let ready = this.motion.borrow().data.get(&path).cloned();
            let data = match ready {
                Some(data) => data,
                None => {
                    let (api, from) = (this.api.clone(), path.clone());
                    // Sem o arquivo, fica a foto parada. Sair e voltar à conversa tenta de novo.
                    let Ok(data) = this.run(async move { api.download(&from).await }).await else { return };
                    let data = Arc::new(data);
                    this.motion.borrow_mut().keep(&path, data.clone());
                    data
                }
            };
            let opened = key.starts_with(OPENED);
            let (out, mut frames) = channel(1);
            let cut = cut(&key);
            moving::play(data, if opened { files::LARGE } else { files::SMALL }, out);
            while let Some(frame) = frames.recv().await {
                let frame = match cut {
                    Some(cut) => cut.shape(frame),
                    None => Image::from_rgba8(frame),
                };
                {
                    let mut motion = this.motion.borrow_mut();
                    let Some((now, place)) = motion.playing.get_mut(&key) else { return };
                    if *now != turn {
                        return;
                    }
                    *place = Some(frame.clone());
                }
                if opened {
                    this.home(|home| home.set_picture(frame));
                } else {
                    this.next_frame();
                }
            }
        });
    }

    /// A foto aberta na tela inteira também anda.
    pub(super) fn play_opened(&self, file: &str, data: Vec<u8>) {
        {
            let mut motion = self.motion.borrow_mut();
            motion.keep(&file_path(file), Arc::new(data));
            motion.wanted.insert(format!("{OPENED}{file}"));
        }
        self.drive();
    }
}
