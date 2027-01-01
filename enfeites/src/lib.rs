//! Enfeites do perfil da Mesinha, desenhados na hora e sempre em movimento: foto, placa, efeito e moldura.

mod bordas;
mod cenas;
mod pecas;
mod pincel;
mod temas;

use std::f32::consts::PI;

use tiny_skia::PixmapMut;

use bordas::{reach, ring};
use cenas::{Scene, Stage, flap};
pub use pincel::{Ink, Tones};
use pincel::{Brush, Edge, Place, WHITE, chance, mix};
pub use temas::{GROUPS, THEMES, Theme};
use temas::{Deck, Top};

/// Cores por tema que cabem no número; a última é a da própria pessoa.
pub const COLORS: i32 = 8;
pub const OWN: i32 = COLORS - 1;
/// Os números abaixo deste são os enfeites de antes.
const FIRST: i32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Em volta da foto. Sobra [`Kind::room`] para cada lado.
    Photo,
    /// Atrás do nome, na lista.
    Plate,
    /// Por cima do cartão, atrás das letras.
    Effect,
    /// Em volta do cartão. Sobra espaço em cima e dos lados.
    Frame,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Photo, Kind::Plate, Kind::Effect, Kind::Frame];
}

/// O número guardado no perfil.
pub fn code(theme: usize, color: i32) -> i32 {
    FIRST + theme as i32 * COLORS + color
}

/// O tema e a cor de um número. Os de antes viram o tema parecido, na cor da pessoa.
pub fn find(kind: Kind, code: i32) -> Option<(usize, i32)> {
    if code >= FIRST {
        let (theme, color) = (((code - FIRST) / COLORS) as usize, (code - FIRST) % COLORS);
        let known = THEMES.get(theme)?;
        return Some((theme, if color == OWN { OWN } else { color.min(known.tones.len() as i32 - 1) }));
    }
    let named = |name: &str| THEMES.iter().position(|theme| theme.name == name);
    match kind {
        Kind::Plate => {
            let (name, color) = [("Fitas de luz", 1), ("Chamas", 0), ("Aurora boreal", 0), ("Nanquim", 0), ("Pixel", 2), ("Música", 0), ("Nebulosa", 0), ("Ouro puro", 1)].get(usize::try_from(code).ok()?.checked_sub(1)?)?;
            Some((named(name)?, *color))
        }
        _ => (1..=6).contains(&code).then(|| (code as usize - 1, OWN)),
    }
}

fn tones(theme: &Theme, color: i32, own: Ink) -> Tones {
    if color != OWN {
        return theme.tones[color as usize];
    }
    let [r, g, b] = own;
    Tones { main: own, light: mix(own, WHITE, 0.68), dark: mix(own, [12, 8, 20], 0.6), other: mix([b, r, g], WHITE, 0.35) }
}

fn leaf(theme: &Theme, tones: &Tones) -> Tones {
    if theme.bits[0] == "bordo" {
        return Tones { dark: [74, 44, 24], ..*tones };
    }
    let shade = |ink: Ink| mix(ink, tones.main, 0.14);
    Tones { main: shade([70, 168, 92]), light: shade([176, 230, 172]), dark: shade([26, 84, 48]), other: tones.other }
}

/// Um quadro. `pixels` é RGBA com a cor já multiplicada pela transparência, e `room` é a sobra de cada lado, na foto e na moldura.
pub fn draw(kind: Kind, code: i32, own: Ink, size: (u32, u32), room: f32, time: f32, pixels: &mut [u8]) {
    pixels.fill(0);
    let Some((theme, color)) = find(kind, code) else { return };
    let theme = &THEMES[theme];
    let Some(map) = PixmapMut::from_bytes(pixels, size.0, size.1) else { return };
    let tones = tones(theme, color, own);
    let mut brush = Brush { map, leaf: leaf(theme, &tones) };
    // Longe do começo, para nada nascer junto.
    let time = time + 40.0;
    let (wide, tall) = (size.0 as f32, size.1 as f32);
    match kind {
        Kind::Photo => photo(&mut brush, theme, &tones, wide, room, time),
        Kind::Frame => frame(&mut brush, theme, &tones, wide, tall, room, time),
        Kind::Plate => plate(&mut brush, theme, tones, wide, tall, room, time),
        Kind::Effect => {
            let unit = wide * 0.058;
            Stage { wide, tall, unit, focus: (0.5, 0.52), bits: theme.bits, star: theme.bits[0], tones, time }.play(&mut brush, theme.scene);
            brush.trim(room, |_, _| 1.0);
        }
    }
}

/// Peças pequenas ao longo da borda.
fn deck(brush: &mut Brush, theme: &Theme, tones: &Tones, edge: &Edge, time: f32) {
    let unit = edge.unit;
    let bit = |at: i32| theme.bits[at.rem_euclid(theme.bits.len() as i32) as usize];
    let far = reach(edge);
    let sway = |at: i32| (time * 1.3 + at as f32 * 1.7).sin();
    let out = |at: f32| { let [_, _, nx, ny] = edge.at(at); ny.atan2(nx) + PI / 2.0 };
    match theme.deck {
        Deck::Plain => {}
        Deck::Wreath => {
            let count = ((edge.round * far * 2.0 / (unit * 1.15)) as i32).max(8);
            for at in 0..count {
                let place = (at as f32 / count as f32 - 0.5) * 2.0 * far + if edge.card.is_none() { time * 0.006 } else { 0.0 };
                let (x, y) = edge.off(place, unit * (0.24 + 0.05 * sway(at)));
                let size = unit * edge.weight(place) * if at % 2 == 0 { 0.66 } else { 0.42 } * (0.9 + 0.2 * chance(at));
                let name = bit(at);
                brush.piece(name, tones, Place::at(x, y, size).turn(out(place) + sway(at) * 0.2).wide(if name == "petala" { 1.0 } else { flap(name, time * 0.4, at).max(0.8) }));
            }
        }
        Deck::Crown | Deck::Bunch => {
            let crown = theme.deck == Deck::Crown || edge.card.is_some();
            let (middle, span, count) = if edge.card.is_some() { (0.0, far * 0.62, 19) } else if crown { (0.0, 0.2, 9) } else { (0.62, 0.17, 7) };
            for at in 0..count {
                // As do meio por último: ficam na frente.
                let order = (count - at) / 2 * if at % 2 == 0 { 1 } else { -1 };
                let share = order as f32 / (count / 2) as f32;
                let place = middle + share * span;
                let size = unit * (1.0 - 0.52 * share.abs()) * 0.86 * edge.weight(place).max(0.4);
                let (x, y) = edge.off(place, unit * (0.22 + 0.04 * sway(at)));
                // Quem tem pé e cabeça fica quase em pé.
                let upright = matches!(bit(0), "vela" | "cogumelo" | "abobora" | "presente" | "lanterna" | "morango" | "sino" | "coelho");
                let turn = if upright { share * 0.5 + sway(at) * 0.07 } else { out(place) + order as f32 * 0.6 + sway(at) * 0.14 };
                brush.piece(bit(order.abs()), tones, Place::at(x, y, size).turn(turn));
            }
        }
        Deck::Orbit => {
            let count = if edge.card.is_some() { 12 } else { 5 };
            for at in 0..count {
                let place = at as f32 / count as f32 + time * 0.045;
                let weight = if edge.card.is_some() { edge.weight(place) } else { 1.0 };
                let (x, y) = edge.off(place, unit * (0.3 + 0.1 * sway(at)));
                let name = bit(at);
                let lean = match name {
                    "peixe" => out(place),
                    "foguete" => out(place) + PI / 2.0,
                    "shuriken" => time * 5.0,
                    "dado" => time * 0.8 + at as f32,
                    _ => sway(at) * 0.25,
                };
                brush.piece(name, tones, Place::at(x, y, unit * weight * if at % 2 == 0 { 0.66 } else { 0.5 }).turn(lean).wide(flap(name, time, at)));
            }
        }
        Deck::Loose => {
            let count = if edge.card.is_some() { 16 } else { 7 };
            for at in 0..count {
                let way = (time * (0.12 + 0.1 * chance(at)) + chance(at * 3)).fract();
                let round = (time * (0.12 + 0.1 * chance(at)) + chance(at * 3)).floor() as i32;
                let place = chance(at * 31 + round * 7) * 2.0 * far - far;
                let (x, y) = edge.off(place, unit * (0.05 + 0.75 * way));
                let show = (way * PI).sin();
                let name = bit(at);
                let size = unit * edge.weight(place).max(0.25) * (0.24 + 0.3 * chance(at * 5)) * (0.6 + 0.4 * show);
                brush.piece(name, tones, Place::at(x, y, size).turn(sway(at) * 0.5).wide(flap(name, time, at)).cover(show * 1.6));
            }
        }
    }
}

/// A peça grande de cima ou dos lados. `half` é a metade da largura do que se enfeita, e `x` e `y`, o meio dele em cima.
fn top(brush: &mut Brush, top: Top, tones: &Tones, edge: &Edge, half: f32, (x, y): (f32, f32), time: f32) {
    let unit = edge.unit;
    let card = edge.card.is_some();
    let twitch = ((time * 0.7).fract() * 12.0).min(1.0);
    let twitch = (twitch * PI).sin() * 0.16;
    let pair = |brush: &mut Brush, name: &str, far: f32, low: f32, size: f32, lean: f32, move_by: f32| {
        for side in [-1.0f32, 1.0] {
            brush.piece(name, tones, Place::at(x + side * far, low, size).turn(side * (lean + move_by)).wide(side));
        }
    };
    match top {
        Top::Bare => {}
        Top::Ears(name) => {
            let size = if card { unit * 0.9 } else { half * if name == "galhada" { 0.44 } else { 0.38 } };
            let far = if card { half * 0.62 } else { half * 0.66 };
            let low = if card { y - size * 0.5 } else { y + half * 0.17 };
            // A ponta da orelha direita olha para fora: o desenho é o da esquerda.
            for side in [-1.0f32, 1.0] {
                let lean = side * (if card { 0.14 } else { 0.5 } + if side > 0.0 { twitch } else { (time * 1.1).sin() * 0.03 });
                let flip = if matches!(name, "chifre" | "galhada") { side } else { -side };
                brush.piece(name, tones, Place::at(x + side * far, low, size).turn(lean).wide(flip));
            }
        }
        Top::Wings(name) => {
            let beat = (time * if name == "morcego" { 4.0 } else { 1.6 }).sin() * 0.14;
            let size = if card { unit * 1.25 } else { half * 0.5 };
            let (far, low) = if card { (half * 0.94, y + size * 0.1) } else { (half * 1.02, y + half * 0.95) };
            pair(brush, name, far, low, size, if name == "katana" { 0.3 } else { -0.15 }, beat);
        }
        Top::Hat(name) => {
            let size = if card { unit * 0.84 } else { half * 0.52 };
            let lift = (time * 1.4).sin() * size * 0.05;
            let (at, lean) = if card { (x, 0.0) } else { (x + half * 0.3, 0.3) };
            brush.piece(name, tones, Place::at(at, y - size * if card { 0.62 } else { 0.1 } + lift, size).turn(lean + (time * 1.1).sin() * 0.05));
        }
        Top::Crest(name) => {
            let wide = name == "fone" && !card;
            let size = if card { unit * 0.9 } else if wide { half * 1.24 } else { half * 0.4 };
            let low = if wide { y + half * 1.05 } else { y - size * if card { 0.5 } else { 0.02 } };
            let bounce = (time * 2.2).sin().abs() * size * 0.05;
            brush.piece(name, tones, Place::at(x, low - bounce, size).turn((time * 1.3).sin() * 0.04));
        }
        Top::Pet(name) => {
            let size = if card { unit * 0.84 } else { half * 0.42 };
            let (at, low) = if card { (x + half * 0.55, y - size * 0.62) } else { (x - half * 0.72, y + half * 1.68) };
            let hop = (time * 2.0).sin().max(0.0) * size * 0.14;
            brush.piece(name, tones, Place::at(at, low - hop, size).turn((time * 1.5).sin() * 0.1));
        }
    }
}

fn photo(brush: &mut Brush, theme: &Theme, tones: &Tones, whole: f32, room: f32, time: f32) {
    let (middle, half) = (whole / 2.0, whole / 2.0 - room);
    let edge = Edge::circle(middle, middle, half, room * 0.92);
    ring(brush, theme.ring, &edge, tones, time);
    deck(brush, theme, tones, &edge, time);
    top(brush, theme.top, tones, &edge, half, (middle, room), time);
}

fn frame(brush: &mut Brush, theme: &Theme, tones: &Tones, wide: f32, tall: f32, room: f32, time: f32) {
    let edge = Edge::card(room, room, wide - room * 2.0, tall - room * 2.0, room * 0.4, room * 0.72);
    ring(brush, theme.ring, &edge, tones, time);
    if theme.ring == bordas::Ring::Nothing {
        ring(brush, bordas::Ring::Gold, &Edge::card(room, room, wide - room * 2.0, tall - room * 2.0, room * 0.4, room * 0.3), tones, time);
    }
    deck(brush, theme, tones, &edge, time);
    top(brush, theme.top, tones, &edge, wide / 2.0 - room, (wide / 2.0, room), time);
}

fn plate(brush: &mut Brush, theme: &Theme, tones: Tones, wide: f32, tall: f32, corner: f32, time: f32) {
    brush.mist(wide, tall * 0.5, wide * 0.72, tones.dark, 1.0);
    brush.mist(wide, tall * 0.5, wide * 0.4, tones.main, 0.34);
    let bits = theme.bits;
    Stage { wide, tall, unit: tall * 0.2, focus: (0.87, 0.5), bits, star: bits[0], tones, time }.play(brush, theme.scene);
    if !matches!(theme.scene, Scene::Peek | Scene::Night | Scene::Portal) {
        let bob = (time * 1.6).sin() * 0.05;
        brush.glow(wide * 0.88, tall * 0.5, tall * 0.8, tones.main, 0.22);
        brush.piece(bits[0], &tones, Place::at(wide * 0.88, tall * (0.52 + bob), tall * 0.42).turn((time * 1.1).sin() * 0.14).wide(flap(bits[0], time * 0.4, 3).max(0.55)));
    }
    // Some em direção ao nome, que precisa continuar legível.
    brush.trim(corner, |x, _| { let share = ((x - 0.22) / 0.62).clamp(0.0, 1.0); share * share * (3.0 - 2.0 * share) });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(kind: Kind, code: i32, time: f32) -> (Vec<u8>, u32) {
        let (size, room) = match kind {
            Kind::Photo => ((120, 120), 20.0),
            Kind::Plate => ((240, 46), 8.0),
            Kind::Effect => ((300, 420), 14.0),
            Kind::Frame => ((380, 500), 40.0),
        };
        let mut pixels = vec![0; (size.0 * size.1 * 4) as usize];
        draw(kind, code, [255, 45, 149], size, room, time, &mut pixels);
        (pixels, size.0)
    }

    #[test]
    fn every_piece_named_by_a_theme_exists() {
        for theme in THEMES {
            let big = match theme.top {
                Top::Bare => None,
                Top::Ears(name) | Top::Wings(name) | Top::Hat(name) | Top::Crest(name) | Top::Pet(name) => Some(name),
            };
            for name in theme.bits.iter().copied().chain(big) {
                assert!(pecas::piece(name).is_some(), "{}: {name}", theme.name);
            }
            assert!(theme.group < GROUPS.len() && !theme.tones.is_empty() && theme.tones.len() <= OWN as usize, "{}", theme.name);
        }
        for name in ["folha", "perola", "elo", "cristal", "brilho", "lampada", "nuvem", "bolha"] {
            assert!(pecas::piece(name).is_some(), "{name}");
        }
    }

    #[test]
    fn every_cosmetic_shows_moves_and_leaves_the_photo_and_the_name_free() {
        for (at, theme) in THEMES.iter().enumerate() {
            for kind in Kind::ALL {
                let (one, wide) = shot(kind, code(at, 0), 1.0);
                let painted = one.chunks_exact(4).filter(|pixel| pixel[3] > 90).count();
                assert!(painted > 250, "{} {kind:?} quase não aparece: {painted}", theme.name);
                // Ninguém fica parado.
                let changed = [1.4, 2.3, 3.7].into_iter().map(|time| shot(kind, code(at, 0), time).0.chunks_exact(4).zip(one.chunks_exact(4)).filter(|(a, b)| a != b).count()).max().unwrap();
                assert!(changed > 120, "{} {kind:?} está parado: {changed}", theme.name);
                let alpha = |x: u32, y: u32| one[((y * wide + x) * 4 + 3) as usize];
                match kind {
                    Kind::Photo => assert!(alpha(60, 60) < 40, "{} cobre a foto", theme.name),
                    Kind::Frame => assert!(alpha(190, 250) < 10, "{} cobre o cartão", theme.name),
                    Kind::Plate => assert_eq!(alpha(20, 23), 0, "{} cobre o nome", theme.name),
                    Kind::Effect => {}
                }
                // A cor nunca passa da transparência, ou a tela mostraria lixo.
                assert!(one.chunks_exact(4).all(|pixel| pixel[..3].iter().all(|part| *part <= pixel[3])), "{} {kind:?}", theme.name);
            }
        }
    }

    #[test]
    fn old_choices_become_the_moving_ones_and_unknown_ones_are_empty() {
        assert_eq!(find(Kind::Photo, 4).map(|(theme, color)| (THEMES[theme].name, color)), Some(("Chamas", OWN)));
        assert_eq!(find(Kind::Plate, 3).map(|(theme, _)| THEMES[theme].name), Some("Aurora boreal"));
        assert!((1..=8).all(|code| find(Kind::Plate, code).is_some()));
        assert!([0, -3, 7, 99, code(THEMES.len(), 0), 4095].into_iter().all(|code| find(Kind::Frame, code).is_none()));
        assert_eq!(find(Kind::Frame, code(3, 2)), Some((3, 2)));
        assert!(shot(Kind::Frame, 99, 0.0).0.iter().all(|part| *part == 0));
        assert_ne!(shot(Kind::Photo, code(3, OWN), 0.0).0, shot(Kind::Photo, code(3, 0), 0.0).0);
    }
}
