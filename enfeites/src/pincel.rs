//! O pincel: pinta peças, brilhos, faixas e fios em uma imagem transparente.

use std::f32::consts::{PI, TAU};

use tiny_skia::{BlendMode, Color, FillRule, GradientStop, LineCap, LineJoin, Paint, Path, PathBuilder, PixmapMut, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke, Transform};

use crate::pecas::piece;

pub type Ink = [u8; 3];

/// Principal, clara, escura e a segunda cor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tones {
    pub main: Ink,
    pub light: Ink,
    pub dark: Ink,
    pub other: Ink,
}

pub const WHITE: Ink = [255; 3];
const BLACK: Ink = [23, 18, 31];

pub fn mix(from: Ink, to: Ink, share: f32) -> Ink {
    std::array::from_fn(|part| (f32::from(from[part]) + (f32::from(to[part]) - f32::from(from[part])) * share) as u8)
}

/// Sorteio que dá sempre o mesmo para o mesmo número, de 0 a 1.
pub fn chance(seed: i32) -> f32 {
    let mixed = (seed as u32).wrapping_add(0x51ed).wrapping_mul(0x9e37_79b1);
    let mixed = (mixed ^ (mixed >> 15)).wrapping_mul(0x85eb_ca6b);
    ((mixed ^ (mixed >> 13)) & 0xffff) as f32 / 65535.0
}

/// Sorteio que passa macio de um número para o outro.
pub fn drift(seed: i32, at: f32) -> f32 {
    let (cell, part) = (at.floor(), at - at.floor());
    let part = part * part * (3.0 - 2.0 * part);
    let value = |step: i32| chance(seed.wrapping_mul(7919).wrapping_add(cell as i32 + step));
    value(0) + (value(1) - value(0)) * part
}

fn color(ink: Ink, cover: f32) -> Color {
    Color::from_rgba(f32::from(ink[0]) / 255.0, f32::from(ink[1]) / 255.0, f32::from(ink[2]) / 255.0, cover.clamp(0.0, 1.0)).unwrap_or(Color::TRANSPARENT)
}

/// Onde e como uma peça fica. `size` é a metade do lado, em pontos.
#[derive(Clone, Copy)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub size: f32,
    /// Em radianos.
    pub turn: f32,
    /// Estica de lado: menor que 1 fecha as asas, e negativo espelha.
    pub wide: f32,
    pub cover: f32,
}

impl Place {
    pub fn at(x: f32, y: f32, size: f32) -> Place {
        Place { x, y, size, turn: 0.0, wide: 1.0, cover: 1.0 }
    }

    pub fn turn(self, turn: f32) -> Place {
        Place { turn, ..self }
    }

    pub fn wide(self, wide: f32) -> Place {
        Place { wide, ..self }
    }

    pub fn cover(self, cover: f32) -> Place {
        Place { cover, ..self }
    }
}

pub struct Brush<'a> {
    pub map: PixmapMut<'a>,
    /// Folhas e cipós têm cor própria: a planta não é da cor da flor.
    pub leaf: Tones,
}

impl Brush<'_> {
    fn paint(ink: Ink, cover: f32) -> Paint<'static> {
        Paint { shader: Shader::SolidColor(color(ink, cover)), anti_alias: true, ..Paint::default() }
    }

    pub fn fill(&mut self, path: &Path, ink: Ink, cover: f32) {
        self.map.fill_path(path, &Self::paint(ink, cover), FillRule::EvenOdd, Transform::identity(), None);
    }

    pub fn line(&mut self, path: &Path, ink: Ink, cover: f32, width: f32) {
        let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
        self.map.stroke_path(path, &Self::paint(ink, cover), &stroke, Transform::identity(), None);
    }

    /// Fio aceso: claro no meio, com o brilho caindo em volta.
    pub fn neon(&mut self, path: &Path, ink: Ink, cover: f32, width: f32) {
        for (wide, share) in [(6.0, 0.07), (4.0, 0.12), (2.4, 0.25)] {
            self.line(path, ink, cover * share, width * wide);
        }
        self.line(path, mix(ink, WHITE, 0.2), cover, width * 1.3);
        self.line(path, mix(ink, WHITE, 0.8), cover, width * 0.55);
    }

    pub fn piece(&mut self, name: &str, tones: &Tones, place: Place) {
        let Place { x, y, size, turn, wide, cover } = place;
        if size < 0.6 || cover <= 0.01 {
            return;
        }
        let tones = &match name {
            "folha" => self.leaf,
            "morango" | "cereja" => Tones { other: self.leaf.main, ..*tones },
            _ => *tones,
        };
        let scale = size / 100.0;
        let (sin, cos) = turn.sin_cos();
        let to = Transform::from_row(cos * scale * wide, sin * scale * wide, -sin * scale, cos * scale, x, y);
        for layer in piece(name).unwrap_or_default() {
            let ink = match layer.ink {
                b'm' => tones.main,
                b'l' => tones.light,
                b'd' => tones.dark,
                b'a' => tones.other,
                b'w' => WHITE,
                _ => BLACK,
            };
            let paint = Self::paint(ink, layer.cover * cover);
            match layer.line {
                Some(width) => {
                    let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
                    self.map.stroke_path(&layer.path, &paint, &stroke, to, None);
                }
                None => self.map.fill_path(&layer.path, &paint, FillRule::Winding, to, None),
            }
        }
    }

    /// Luz redonda que some nas bordas e clareia o que está embaixo.
    pub fn glow(&mut self, x: f32, y: f32, radius: f32, ink: Ink, cover: f32) {
        self.blob(x, y, (radius, radius), ink, cover, BlendMode::Plus);
    }

    /// Mancha macia, por cima do que está embaixo.
    pub fn mist(&mut self, x: f32, y: f32, radius: f32, ink: Ink, cover: f32) {
        self.blob(x, y, (radius, radius), ink, cover, BlendMode::SourceOver);
    }

    /// Mancha comprida, em pé.
    pub fn column(&mut self, x: f32, y: f32, (wide, tall): (f32, f32), ink: Ink, cover: f32) {
        self.blob(x, y, (wide, tall), ink, cover, BlendMode::Plus);
    }

    fn blob(&mut self, x: f32, y: f32, (radius, tall): (f32, f32), ink: Ink, cover: f32, blend_mode: BlendMode) {
        if radius < 0.5 || tall < 0.5 || cover <= 0.004 {
            return;
        }
        let stops = vec![GradientStop::new(0.0, color(ink, cover)), GradientStop::new(0.45, color(ink, cover * 0.38)), GradientStop::new(1.0, color(ink, 0.0))];
        let center = Point::from_xy(0.0, 0.0);
        let Some(shader) = RadialGradient::new(center, 0.0, center, radius, stops, SpreadMode::Pad, Transform::from_row(1.0, 0.0, 0.0, tall / radius, x, y)) else { return };
        let Some(area) = Rect::from_ltrb(x - radius, y - tall, x + radius, y + tall) else { return };
        self.map.fill_rect(area, &Paint { shader, blend_mode, anti_alias: false, ..Paint::default() }, Transform::identity(), None);
    }

    /// Deixa só o que cabe no retângulo de cantos redondos, vezes `keep(x, y)`.
    pub fn trim(&mut self, radius: f32, keep: impl Fn(f32, f32) -> f32) {
        let (wide, tall) = (self.map.width() as f32, self.map.height() as f32);
        let across = self.map.width() as usize * 4;
        for (row, line) in self.map.data_mut().chunks_exact_mut(across).enumerate() {
            let y = row as f32 + 0.5;
            for (at, pixel) in line.chunks_exact_mut(4).enumerate() {
                if pixel[3] == 0 {
                    continue;
                }
                let x = at as f32 + 0.5;
                let (right, down) = ((radius - x).max(x - wide + radius).max(0.0), (radius - y).max(y - tall + radius).max(0.0));
                let corner = if right > 0.0 && down > 0.0 { (radius - right.hypot(down) + 0.5).clamp(0.0, 1.0) } else { 1.0 };
                let share = (corner * keep(x / wide, y / tall).clamp(0.0, 1.0) * 256.0) as u32;
                pixel.iter_mut().for_each(|part| *part = (u32::from(*part) * share >> 8) as u8);
            }
        }
    }
}

/// Caminho por vários pontos.
pub fn trail(points: impl IntoIterator<Item = (f32, f32)>, closed: bool) -> Option<Path> {
    let mut pen = PathBuilder::new();
    for (step, (x, y)) in points.into_iter().enumerate() {
        if step == 0 { pen.move_to(x, y) } else { pen.line_to(x, y) }
    }
    if closed {
        pen.close();
    }
    pen.finish()
}

/// Arco de `from` a `to`, em radianos.
pub fn arc(x: f32, y: f32, radius: f32, from: f32, to: f32) -> Option<Path> {
    let steps = (((to - from).abs() / TAU * 72.0) as usize).max(4);
    trail((0..=steps).map(|step| {
        let (sin, cos) = (from + (to - from) * step as f32 / steps as f32).sin_cos();
        (x + cos * radius, y + sin * radius)
    }), false)
}

/// A borda que se enfeita: o círculo da foto ou o contorno do cartão, a partir do meio de cima, no sentido do relógio.
pub struct Edge {
    points: Vec<[f32; 4]>,
    /// Não dá a volta: o que passa da ponta fica nela.
    open: bool,
    /// O tamanho dos enfeites, em pontos.
    pub unit: f32,
    /// A volta inteira, em pontos.
    pub round: f32,
    /// No cartão, o peso fica em cima e some para baixo.
    pub card: Option<(f32, f32)>,
}

const STEPS: usize = 360;

impl Edge {
    pub fn circle(x: f32, y: f32, radius: f32, unit: f32) -> Edge {
        let points = (0..STEPS).map(|step| {
            let (sin, cos) = (step as f32 / STEPS as f32 * TAU - PI / 2.0).sin_cos();
            [x + cos * radius, y + sin * radius, cos, sin]
        });
        Edge { points: points.collect(), open: false, unit, round: radius * TAU, card: None }
    }

    pub fn card(left: f32, top: f32, wide: f32, tall: f32, corner: f32, unit: f32) -> Edge {
        let bend = corner * PI / 2.0;
        let (flat, side) = (wide - corner * 2.0, tall - corner * 2.0);
        let round = flat * 2.0 + side * 2.0 + bend * 4.0;
        let (right, bottom) = (left + wide, top + tall);
        let points = (0..STEPS).map(|step| {
            let mut way = step as f32 / STEPS as f32 * round + flat / 2.0;
            way %= round;
            let parts = [
                (flat, [left + corner, top, 1.0, 0.0, 0.0, -1.0]), (side, [right, top + corner, 0.0, 1.0, 1.0, 0.0]),
                (flat, [right - corner, bottom, -1.0, 0.0, 0.0, 1.0]), (side, [left, bottom - corner, 0.0, -1.0, -1.0, 0.0]),
            ];
            let middles = [(right - corner, top + corner), (right - corner, bottom - corner), (left + corner, bottom - corner), (left + corner, top + corner)];
            for (turn, ((length, [x, y, dx, dy, nx, ny]), (cx, cy))) in parts.into_iter().zip(middles).enumerate() {
                if way <= length {
                    return [x + dx * way, y + dy * way, nx, ny];
                }
                way -= length;
                if way <= bend {
                    let (sin, cos) = (way / bend * PI / 2.0 + (turn as f32 - 1.0) * PI / 2.0).sin_cos();
                    return [cx + cos * corner, cy + sin * corner, cos, sin];
                }
                way -= bend;
            }
            [left + wide / 2.0, top, 0.0, -1.0]
        });
        Edge { points: points.collect(), open: false, unit, round, card: Some((top, tall)) }
    }

    /// O chão de uma cena, de um lado ao outro, com os enfeites para cima.
    pub fn floor(wide: f32, tall: f32, unit: f32) -> Edge {
        let points = (0..STEPS).map(|step| [(step as f32 / (STEPS - 1) as f32) * (wide + unit * 6.0) - unit * 3.0, tall, 0.0, -1.0]);
        Edge { points: points.collect(), open: true, unit, round: wide + unit * 6.0, card: None }
    }

    /// Ponto e para onde a borda olha em `at`, de 0 a 1.
    pub fn at(&self, at: f32) -> [f32; 4] {
        let place = if self.open { at.clamp(0.0, 1.0) * (STEPS - 1) as f32 - 0.001 } else { at.rem_euclid(1.0) * STEPS as f32 }.max(0.0);
        let (first, share) = (place as usize % STEPS, place.fract());
        let (from, to) = (self.points[first], self.points[(first + 1) % STEPS]);
        std::array::from_fn(|part| from[part] + (to[part] - from[part]) * share)
    }

    /// Ponto a `out` da borda.
    pub fn off(&self, at: f32, out: f32) -> (f32, f32) {
        let [x, y, nx, ny] = self.at(at);
        (x + nx * out, y + ny * out)
    }

    /// Quanto enfeite cabe ali: tudo na foto; no cartão, menos conforme desce.
    pub fn weight(&self, at: f32) -> f32 {
        let Some((top, tall)) = self.card else { return 1.0 };
        let down = (self.at(at)[1] - top) / tall;
        (1.0 - down * 0.55).min((0.94 - down) * 5.0).clamp(0.0, 1.0) * if down < 0.03 { 1.0 } else { 0.72 }
    }

    /// Fio fechado a uma distância que muda ao longo da volta.
    pub fn thread(&self, out: impl Fn(f32) -> f32) -> Option<Path> {
        trail((0..STEPS).map(|step| step as f32 / STEPS as f32).map(|at| self.off(at, out(at))), true)
    }

    /// Faixa entre duas distâncias.
    pub fn band(&self, inner: impl Fn(f32) -> f32, outer: impl Fn(f32) -> f32) -> Option<Path> {
        let mut pen = PathBuilder::new();
        pen.push_path(&self.thread(inner)?);
        pen.push_path(&self.thread(outer)?);
        pen.finish()
    }
}
