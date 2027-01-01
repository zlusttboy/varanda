//! Os enfeites do perfil em movimento. Só se desenha o que está à vista: quem a tela para de pedir sai sozinho.

use enfeites::{COLORS, Kind, OWN, THEMES, code, find};
use rayon::prelude::*;
use slint::{Color, Rgba8Pixel, SharedPixelBuffer};

use super::*;
use crate::CharmItem;

/// Tempo entre quadros: o cartão aberto anda mais liso que as fotos pequenas das listas.
const SMALL: Duration = Duration::from_millis(33);
const LARGE: Duration = Duration::from_millis(16);
/// Quadros sem ninguém pedir até o enfeite sair.
const IDLE: i32 = 4;
/// Parados não saem sozinhos; passando disto, recomeça.
const MOST: usize = 160;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Look {
    kind: Kind,
    code: i32,
    size: (u32, u32),
    room: u32,
    ink: [u8; 3],
}

impl Look {
    fn draw(&self, time: f32) -> SharedPixelBuffer<Rgba8Pixel> {
        let mut frame = SharedPixelBuffer::new(self.size.0, self.size.1);
        enfeites::draw(self.kind, self.code, self.ink, self.size, self.room as f32, time, frame.make_mut_bytes());
        frame
    }
}

#[derive(Default)]
pub(super) struct Outfit {
    /// Em que quadro a tela pediu pela última vez, e o desenho de agora.
    shown: HashMap<Look, (i32, Image)>,
    beat: i32,
    running: bool,
}

/// Para a busca: minúsculas, sem acento.
fn bare(words: &str) -> String {
    words.trim().to_lowercase().chars().map(|letter| match letter {
        'á' | 'à' | 'â' | 'ã' => 'a',
        'é' | 'ê' => 'e',
        'í' => 'i',
        'ó' | 'ô' | 'õ' => 'o',
        'ú' => 'u',
        'ç' => 'c',
        other => other,
    }).collect()
}

/// Os temas de uma coleção, ou de todas (0), que combinam com a busca.
fn charms(group: i32, words: &str) -> Vec<CharmItem> {
    let words = bare(words);
    THEMES.iter().enumerate()
        .filter(|(_, theme)| (group == 0 || theme.group as i32 == group - 1) && (bare(theme.name).contains(&words) || bare(enfeites::GROUPS[theme.group]).contains(&words)))
        .map(|(at, theme)| CharmItem { code: code(at, 0), name: theme.name.into() })
        .collect()
}

impl Mesinha {
    pub(super) fn bind_outfit(&self, home: &Home) {
        let this = self.clone();
        home.on_worn(move |kind, code, width, height, room, ink, _| {
            let Some(kind) = Kind::ALL.get(kind as usize).copied() else { return Image::default() };
            let side = |size: f32| (size.round().max(0.0) as u32).min(1600);
            let look = Look { kind, code, size: (side(width), side(height)), room: side(room), ink: [ink.red(), ink.green(), ink.blue()] };
            if look.size.0 < 8 || look.size.1 < 8 || find(kind, code).is_none() {
                return Image::default();
            }
            this.worn(look)
        });
        home.on_charms(|group, words| ModelRc::new(VecModel::from(charms(group, &words))));
        home.on_charm_tones(|code| {
            let tones = find(Kind::Photo, code).map_or(&[][..], |(theme, _)| THEMES[theme].tones);
            ModelRc::new(tones.iter().map(|tones| Color::from_rgb_u8(tones.main[0], tones.main[1], tones.main[2])).collect::<VecModel<_>>())
        });
        home.set_charm_groups(names_after("Todas as coleções", enfeites::GROUPS.into_iter()));
        home.set_charm_colors(COLORS);
        debug_assert_eq!(OWN, COLORS - 1);
        let this = self.clone();
        home.on_wear_set(move |code| {
            let code = code.max(0);
            this.wear_parts(&["frame", "ring", "plate", "effect"].map(|part| (part, code.into())));
        });
    }

    /// O desenho de agora. O primeiro sai na hora; os outros, fora da janela.
    fn worn(&self, look: Look) -> Image {
        let mut outfit = self.outfit.borrow_mut();
        let beat = outfit.beat;
        if !outfit.running {
            outfit.running = true;
            let this = self.clone();
            Timer::single_shot(SMALL, move || this.animate());
        }
        if let Some((seen, image)) = outfit.shown.get_mut(&look) {
            *seen = beat;
            return image.clone();
        }
        if outfit.shown.len() >= MOST {
            outfit.shown.clear();
        }
        let image = Image::from_rgba8_premultiplied(look.draw(self.opened.elapsed().as_secs_f32()));
        outfit.shown.insert(look, (beat, image.clone()));
        image
    }

    /// Quantos enfeites estão sendo desenhados.
    #[cfg(test)]
    pub fn wearing(&self) -> usize {
        self.outfit.borrow().shown.len()
    }

    /// A janela voltou para a frente: quem estava parado anda de novo.
    pub(super) fn dress_up(&self) {
        let mut outfit = self.outfit.borrow_mut();
        if !outfit.running && !outfit.shown.is_empty() {
            outfit.running = true;
            drop(outfit);
            self.animate();
        }
    }

    fn animate(&self) {
        let start = Instant::now();
        let mut still = false;
        self.home(|home| still = home.get_still());
        let looks: Vec<Look> = {
            let mut outfit = self.outfit.borrow_mut();
            let moving = self.awake.get() && !still && !self.has("no-gifs");
            let beat = outfit.beat;
            if moving {
                outfit.shown.retain(|_, (seen, _)| beat.wrapping_sub(*seen) < IDLE);
            }
            if !moving || outfit.shown.is_empty() {
                outfit.running = false;
                return;
            }
            outfit.shown.keys().copied().collect()
        };
        let (this, time) = (self.clone(), self.opened.elapsed().as_secs_f32());
        self.spawn(async move {
            let large = looks.iter().any(|look| look.size.0 >= 250 && matches!(look.kind, Kind::Effect | Kind::Frame));
            let drawn = heavy(move || {
                let begin = Instant::now();
                let drawn: Vec<_> = looks.into_par_iter().map(|look| (look, look.draw(time))).collect();
                (drawn, begin.elapsed())
            });
            let (drawn, spent) = this.run(async move { drawn.await }).await.unwrap_or_default();
            {
                let mut outfit = this.outfit.borrow_mut();
                for (look, frame) in drawn {
                    if let Some((_, image)) = outfit.shown.get_mut(&look) {
                        *image = Image::from_rgba8_premultiplied(frame);
                    }
                }
                outfit.beat = outfit.beat.wrapping_add(1);
            }
            let beat = this.outfit.borrow().beat;
            this.home(|home| home.set_beat(beat));
            // Em um computador fraco, sobra sempre um terço do tempo para o resto. Só o desenho conta: a espera pela janela não é trabalho.
            let pace = if large { LARGE } else { SMALL }.max(spent * 3 / 2);
            let next = this.clone();
            Timer::single_shot(pace.saturating_sub(start.elapsed()), move || next.animate());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charms_are_found_by_name_collection_and_without_accents() {
        assert_eq!(charms(0, "").len(), THEMES.len());
        assert_eq!(charms(0, " NEON ").first().map(|charm| charm.name.to_string()), Some("Néon".into()));
        assert!(charms(0, "ceu").len() > 3 && charms(3, "gatinho").len() == 1 && charms(1, "gatinho").is_empty());
        assert!((1..=enfeites::GROUPS.len() as i32).all(|group| !charms(group, "").is_empty()));
    }
}
