//! O que acontece por cima do cartão e na placa.

use std::f32::consts::{PI, TAU};

use crate::bordas::flames;
use crate::pincel::{Brush, Edge, Ink, Place, Tones, WHITE, arc, chance, drift, mix, trail};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scene {
    Fall,
    Rise,
    Aurora,
    Portal,
    Fireworks,
    Warp,
    Storm,
    Night,
    Garland,
    Blaze,
    Sea,
    Glow,
    Grid,
    Swarm,
    Peek,
    Lava,
}

/// Onde a cena acontece. O foco é onde fica o que ela tem de maior, de 0 a 1.
pub struct Stage<'a> {
    pub wide: f32,
    pub tall: f32,
    pub unit: f32,
    pub focus: (f32, f32),
    pub bits: &'a [&'static str],
    /// O desenho principal do tema.
    pub star: &'static str,
    pub tones: Tones,
    pub time: f32,
}

/// Quem bate asas abre e fecha; o resto vira de leve, como papel no ar.
pub fn flap(name: &str, time: f32, seed: i32) -> f32 {
    let phase = chance(seed) * TAU;
    match name {
        "borboleta" => 0.45 + 0.55 * (time * 7.0 + phase).sin().abs(),
        "morcego" => 0.62 + 0.38 * (time * 9.0 + phase).sin(),
        "petala" | "folha" | "bordo" | "pluma" | "flor" => (time * 1.5 + phase).cos().abs().max(0.45),
        "moeda" => (time * 3.0 + phase).cos(),
        _ => 1.0,
    }
}

impl Stage<'_> {
    fn bit(&self, at: i32) -> &'static str {
        self.bits[at as usize % self.bits.len()]
    }

    fn count(&self, room: f32) -> i32 {
        ((self.wide * self.tall / (self.unit * self.unit * room)) as i32).clamp(5, 34)
    }

    fn center(&self) -> (f32, f32) {
        (self.wide * self.focus.0, self.tall * self.focus.1)
    }

    fn falling(&self, brush: &mut Brush, count: i32, up: bool, cover: f32) {
        let Stage { wide, tall, unit, time, .. } = *self;
        for bit in 0..count {
            let speed = 0.07 + 0.09 * chance(bit * 5 + 1);
            let way = (chance(bit * 11) + time * speed).fract();
            let y = if up { tall + unit * 2.0 - way * (tall + unit * 4.0) } else { way * (tall + unit * 4.0) - unit * 2.0 };
            let x = chance(bit * 7 + 3) * wide + (time * (0.6 + chance(bit)) + bit as f32).sin() * unit * 1.3;
            let size = unit * (0.45 + 0.65 * chance(bit * 13 + 5));
            let name = self.bit(bit);
            // O que tem lado certo só balança; o resto gira.
            let whole = matches!(name, "petala" | "folha" | "bordo" | "flor" | "floco" | "pluma" | "shuriken" | "estrela" | "trevo" | "margarida" | "engrenagem");
            let turn = if whole { time * (chance(bit + 9) - 0.5) * 2.4 + bit as f32 } else { (time * 1.4 + bit as f32).sin() * 0.3 };
            let fade = if up { (1.0 - way) * 2.5 } else { 1.0 };
            brush.piece(name, &self.tones, Place::at(x, y, size).turn(turn).wide(flap(name, time, bit)).cover(cover * fade.min(1.0)));
        }
    }

    fn stars(&self, brush: &mut Brush, count: i32, low: f32) {
        for star in 0..count {
            let (x, y) = (chance(star * 3 + 41) * self.wide, chance(star * 5 + 77) * self.tall * low);
            let shine = (0.5 + 0.5 * (self.time * (1.0 + chance(star)) + star as f32).sin()).powi(2);
            let size = self.unit * (0.1 + 0.34 * chance(star * 9)) * (0.5 + shine * 0.7);
            brush.piece("brilho", &self.tones, Place::at(x, y, size).cover(0.35 + 0.65 * shine));
        }
    }

    /// Véu de luz que ondula e some nas pontas.
    fn curtain(&self, brush: &mut Brush, ink: Ink, seed: i32, high: f32) {
        let Stage { wide, tall, time, .. } = *self;
        for fold in 0..20 {
            let at = fold as f32 / 19.0;
            let wave = (at * 5.0 + time * 0.5 + seed as f32).sin() * 0.09 + (at * 11.0 - time * 0.35).sin() * 0.04;
            let long = tall * (0.16 + 0.24 * drift(seed, at * 6.0 + time * 0.4));
            let shine = 0.1 + 0.3 * drift(seed + 9, at * 8.0 - time * 0.6);
            brush.column(at * wide + (time * 0.4 + at * 7.0).sin() * wide * 0.03, tall * (high + wave), (wide * 0.1, long), ink, shine);
        }
    }

    pub fn play(&self, brush: &mut Brush, scene: Scene) {
        let Stage { wide, tall, unit, tones, time, .. } = *self;
        let (x, y) = self.center();
        let large = wide.min(tall);
        match scene {
            Scene::Fall => {
                brush.mist(wide * 0.5, 0.0, wide * 0.6, tones.main, 0.28);
                self.falling(brush, self.count(15.0), false, 1.0);
            }
            Scene::Rise => {
                brush.mist(wide * 0.5, tall, wide * 0.65, tones.main, 0.4);
                self.falling(brush, self.count(15.0), true, 0.95);
            }
            Scene::Aurora => {
                brush.mist(wide * 0.5, 0.0, wide * 0.8, tones.dark, 0.7);
                for (layer, ink) in [tones.main, tones.other, tones.main].into_iter().enumerate() {
                    self.curtain(brush, ink, layer as i32 * 17, 0.16 + 0.17 * layer as f32);
                }
                self.stars(brush, self.count(40.0), 1.0);
            }
            Scene::Portal => {
                let size = large * 0.52;
                brush.glow(x, y, size * 1.5, tones.main, 0.5);
                brush.mist(x, y, size * 1.15, tones.dark, 0.9);
                // Braços que giram para dentro, finos na ponta e cheios no meio.
                for arm in 0..7 {
                    let ink = [tones.main, tones.other, tones.light, tones.main][arm % 4];
                    let start = arm as f32 / 7.0 * TAU + time * (1.1 + 0.12 * (arm % 3) as f32);
                    let spot = |way: f32, side: f32| {
                        let radius = size * (1.06 - 0.84 * way) + side * size * 0.1 * (way * PI).sin() * (1.15 - way * 0.6);
                        let (sin, cos) = (start + way * 3.6).sin_cos();
                        (x + cos * radius, y + sin * radius)
                    };
                    let there = (0..=30).map(|step| spot(step as f32 / 30.0, 1.0));
                    if let Some(path) = trail(there.chain((0..=30).rev().map(|step| spot(step as f32 / 30.0, -1.0))), true) {
                        brush.fill(&path, ink, 0.8);
                    }
                }
                brush.glow(x, y, size * 0.5, tones.light, 0.85);
                if let Some(path) = arc(x, y, size * (1.1 + 0.02 * (time * 2.0).sin()), 0.0, TAU) {
                    brush.neon(&path, tones.main, 0.9, (unit * 0.16).max(0.8));
                }
                for bit in 0..self.count(70.0) {
                    // Tudo é puxado para o meio.
                    let way = 1.0 - (time * 0.22 + chance(bit)).fract();
                    let (sin, cos) = (chance(bit * 3) * TAU + (1.0 - way) * 4.0).sin_cos();
                    brush.piece(self.bit(bit), &tones, Place::at(x + cos * way * size * 1.9, y + sin * way * size * 1.9, unit * 0.7 * way).turn(time + bit as f32).cover((way * 3.0).min(1.0)));
                }
            }
            Scene::Fireworks => {
                for shell in 0..4 {
                    let clock = time * 0.55 + shell as f32 * 0.27;
                    let (round, age) = (clock.floor() as i32 * 4 + shell, clock.fract());
                    let (cx, cy) = (wide * (0.15 + 0.7 * chance(round * 3)), tall * (0.12 + 0.5 * chance(round * 7)));
                    if age < 0.22 {
                        let lift = age / 0.22;
                        brush.glow(cx, tall + (cy - tall) * lift, unit * 0.8, tones.light, 0.9);
                        continue;
                    }
                    let grow = ((age - 0.22) / 0.78).powf(0.45);
                    let fade = (1.0 - (age - 0.22) / 0.78).powf(1.3);
                    let ink = [tones.main, tones.other, tones.light][round as usize % 3];
                    brush.glow(cx, cy, large * 0.3 * (1.0 - grow) + unit, ink, fade);
                    for spark in 0..22 {
                        let (sin, cos) = (spark as f32 / 22.0 * TAU).sin_cos();
                        let far = large * 0.36 * grow * if spark % 2 == 0 { 1.0 } else { 0.66 };
                        let drop = grow * grow * unit * 1.6;
                        if let Some(path) = trail([(cx + cos * far * 0.72, cy + sin * far * 0.72 + drop * 0.6), (cx + cos * far, cy + sin * far + drop)], false) {
                            brush.neon(&path, ink, fade, (unit * 0.1).max(0.7));
                        }
                    }
                }
                self.falling(brush, self.count(60.0), false, 0.9);
            }
            Scene::Warp => {
                brush.glow(x, y, large * 0.5, tones.main, 0.7);
                for line in 0..64 {
                    let (sin, cos) = (chance(line * 3) * TAU).sin_cos();
                    let way = (time * (0.5 + 0.5 * chance(line)) + chance(line * 7)).fract();
                    let (near, far) = (way * way * (wide + tall) * 0.7, (way * way + way * 0.12) * (wide + tall) * 0.7);
                    let ink = [tones.light, tones.main, tones.other][line as usize % 3];
                    if let Some(path) = trail([(x + cos * near, y + sin * near), (x + cos * far, y + sin * far)], false) {
                        brush.line(&path, ink, way * 1.4, unit * 0.16 * (0.3 + way));
                    }
                }
            }
            Scene::Storm => {
                for cloud in 0..7 {
                    let at = (cloud as f32 / 7.0 + time * 0.015).fract();
                    brush.mist(at * wide * 1.3 - wide * 0.15, tall * 0.04, wide * 0.3, if cloud % 2 == 0 { tones.dark } else { tones.main }, 0.75);
                }
                for drop in 0..self.count(14.0) * 2 {
                    let way = (time * (1.1 + 0.5 * chance(drop)) + chance(drop * 5)).fract();
                    let (px, py) = (chance(drop * 9) * wide * 1.2 - way * unit * 2.0, way * tall * 1.1);
                    if let Some(path) = trail([(px, py), (px - unit * 0.35, py + unit * 1.5)], false) {
                        brush.line(&path, tones.light, 0.45, (unit * 0.07).max(0.7));
                    }
                }
                // Um raio de vez em quando, que pisca duas vezes.
                let (round, age) = ((time * 0.6).floor() as i32, (time * 0.6).fract());
                if age < 0.1 || (0.15..0.3).contains(&age) {
                    let start = wide * (0.2 + 0.6 * chance(round * 3));
                    let bolt = (0..=9).map(|step| (start + (chance(round * 31 + step) - 0.5) * unit * 5.0, tall * 0.85 * step as f32 / 9.0));
                    brush.glow(start, 0.0, wide * 0.8, tones.light, 0.5);
                    if let Some(path) = trail(bolt, false) {
                        brush.neon(&path, tones.other, 1.0, unit * 0.2);
                    }
                }
            }
            Scene::Night => {
                brush.mist(wide * 0.5, 0.0, wide * 0.8, tones.dark, 0.75);
                self.stars(brush, self.count(20.0), 0.8);
                let fly = (time * 0.35).fract();
                if fly < 0.35 {
                    let (way, round) = (fly / 0.35, (time * 0.35).floor() as i32);
                    let (px, py) = (wide * (0.9 - way * 0.8), tall * (0.1 + 0.3 * chance(round) + way * 0.25));
                    if let Some(path) = trail([(px, py), (px + unit * 4.0, py - unit * 1.3)], false) {
                        brush.neon(&path, tones.light, 1.0 - way, unit * 0.12);
                    }
                }
                let (mx, my) = if tall > wide { (wide * 0.8, tall * 0.15) } else { (x, y) };
                brush.glow(mx, my, large * 0.42, tones.main, 0.6);
                brush.piece(self.star, &tones, Place::at(mx, my, large * if tall > wide { 0.15 } else { 0.34 }).turn((time * 0.5).sin() * 0.08));
                let big = if tall > wide { 1.0 } else { 0.62 };
                for cloud in 0..8 {
                    let at = (cloud as f32 / 8.0 + time * 0.016).fract() * 1.5 - 0.25;
                    let low = tall - unit * big * (1.1 * chance(cloud * 3) - 0.2);
                    brush.piece("nuvem", &tones, Place::at(at * wide, low, unit * big * (1.9 + 1.5 * chance(cloud * 7))).cover(0.9));
                }
            }
            Scene::Garland => {
                let count = if tall > wide { 17 } else { 9 };
                for bit in 0..count {
                    let at = bit as f32 / (count - 1) as f32;
                    let edge = (at * 2.0 - 1.0).abs();
                    let sway = (time * 1.1 + bit as f32 * 0.8).sin() * 0.16;
                    let (px, py) = (at * wide, unit * (0.4 + 2.2 * edge.powi(3) + 0.8 * chance(bit)));
                    brush.piece("folha", &Tones { main: tones.dark, light: tones.main, ..tones }, Place::at(px, py, unit * 1.3).turn(PI + sway * 2.0 + (at - 0.5) * 2.0));
                    brush.piece(self.bit(bit), &tones, Place::at(px, py, unit * (0.85 + 0.6 * edge + 0.25 * chance(bit * 5))).turn(sway + bit as f32 * 0.9));
                }
                if tall > wide {
                    for bit in 0..8 {
                        let side = if bit % 2 == 0 { 0.0 } else { wide };
                        let py = tall - unit * (0.5 + 1.5 * (bit / 2) as f32);
                        let size = unit * (1.5 - 0.27 * (bit / 2) as f32);
                        brush.piece("folha", &Tones { main: tones.dark, light: tones.main, ..tones }, Place::at(side, py, size).turn(if bit % 2 == 0 { 1.1 } else { -1.1 }));
                        brush.piece(self.bit(bit), &tones, Place::at(side, py, size * 0.9).turn((time + bit as f32).sin() * 0.14));
                    }
                }
                self.falling(brush, self.count(60.0), false, 0.9);
            }
            Scene::Blaze => {
                brush.mist(wide * 0.5, tall, wide * 0.7, tones.main, 0.6);
                flames(brush, &Edge::floor(wide, tall, unit), &tones, time, (tall / unit * 0.34).min(5.0));
                for ember in 0..self.count(22.0) {
                    let way = (time * (0.16 + 0.2 * chance(ember)) + chance(ember * 3)).fract();
                    let px = chance(ember * 7) * wide + (time * 2.0 + ember as f32).sin() * unit;
                    brush.glow(px, tall * (1.0 - way), unit * 0.4, tones.other, (1.0 - way) * 1.2);
                }
            }
            Scene::Sea => {
                let level = if tall > wide { 0.8 } else { 0.52 };
                for (layer, (ink, cover)) in [(tones.dark, 0.85), (tones.main, 0.8), (tones.light, 0.5)].into_iter().enumerate() {
                    let layer = layer as f32;
                    let crest = |at: f32| tall * (level + 0.07 * layer) + (at * TAU * (1.5 + 0.5 * layer) + time * (1.1 + 0.3 * layer) + layer * 2.0).sin() * unit * 0.7;
                    let points = [(wide, tall), (0.0, tall)].into_iter().chain((0..=40).map(|step| step as f32 / 40.0).map(|at| (at * wide, crest(at))));
                    if let Some(path) = trail(points, true) {
                        brush.fill(&path, ink, cover);
                    }
                    if layer == 0.0 {
                        for bit in 0..3 {
                            let way = (time * 0.07 + bit as f32 / 3.0).fract();
                            let leap = (time * 1.2 + bit as f32 * 2.0).sin();
                            let size = unit * 1.9;
                            brush.piece(self.bit(bit), &tones, Place::at(way * (wide + size * 2.0) - size, tall * level + leap * unit, size).turn(-(time * 1.2 + bit as f32 * 2.0).cos() * 0.25));
                        }
                    }
                }
                for drop in 0..self.count(40.0) {
                    let way = (time * (0.1 + 0.1 * chance(drop)) + chance(drop * 3)).fract();
                    brush.piece("bolha", &tones, Place::at(chance(drop * 7) * wide, tall * (1.0 - way), unit * (0.25 + 0.5 * chance(drop))).cover((1.0 - way) * 2.0));
                }
            }
            Scene::Glow => {
                for spot in 0..10 {
                    let at = spot as f32 / 10.0 + time * 0.05;
                    let (sin, cos) = (at * TAU).sin_cos();
                    let ink = [tones.main, tones.other, tones.light][spot % 3];
                    brush.glow(wide * (0.5 + 0.58 * cos), tall * (0.5 + 0.55 * sin), wide.max(tall) * 0.28, ink, 0.42 + 0.14 * (time * 1.3 + spot as f32).sin());
                }
                self.falling(brush, self.count(60.0), true, 0.8);
            }
            Scene::Grid => {
                let horizon = tall * if tall > wide { 0.66 } else { 0.35 };
                brush.glow(wide * 0.5, horizon, wide * 0.6, tones.other, 0.5);
                let width = (unit * 0.08).max(0.7);
                for line in -9..=9 {
                    let line = line as f32;
                    if let Some(path) = trail([(wide * 0.5 + line * wide * 0.05, horizon), (wide * 0.5 + line * wide * 0.3, tall)], false) {
                        brush.neon(&path, tones.main, 0.75, width);
                    }
                }
                for line in 0..7 {
                    let way = ((line as f32 + (time * 0.9).fract()) / 7.0).powi(2);
                    let low = horizon + (tall - horizon) * way;
                    if let Some(path) = trail([(0.0, low), (wide, low)], false) {
                        brush.neon(&path, tones.main, 0.25 + way, width);
                    }
                }
                self.falling(brush, self.count(55.0), true, 0.95);
            }
            Scene::Swarm => {
                brush.mist(wide * 0.5, tall * 0.1, wide * 0.6, tones.dark, 0.5);
                for bit in 0..self.count(24.0) {
                    let name = self.bit(bit);
                    let right = bit % 2 == 0;
                    let way = (time * (0.05 + 0.06 * chance(bit)) + chance(bit * 3)).fract();
                    let way = if right { way } else { 1.0 - way };
                    let size = unit * (0.6 + 1.1 * chance(bit * 7));
                    let (px, py) = (way * (wide + size * 2.0) - size, chance(bit * 11) * tall + (time * 1.8 + bit as f32).sin() * unit * 1.2);
                    let open = flap(name, time, bit);
                    let lean = (time * 1.8 + bit as f32).cos() * 0.25;
                    brush.piece(name, &tones, Place::at(px, py, size).turn(if right { lean } else { -lean }).wide(if right { open } else { -open }));
                }
            }
            Scene::Peek => {
                brush.glow(x, tall, large * 0.8, tones.main, 0.5);
                self.falling(brush, self.count(50.0), true, 0.9);
                let size = large * if tall > wide { 0.3 } else { 0.56 };
                let hop = (time * 1.5).sin();
                let low = if tall > wide { tall - size * 0.42 } else { y + size * 0.25 };
                let squash = 1.0 + 0.04 * (time * 3.0).sin();
                brush.piece(self.star, &tones, Place::at(x, low + hop * size * 0.08, size).turn((time * 0.9).sin() * 0.09).wide(squash));
            }
            Scene::Lava => {
                for blob in 0..11 {
                    let up = 0.5 + 0.55 * (time * (0.18 + 0.16 * chance(blob)) + chance(blob * 3) * TAU).sin();
                    let (px, size) = (wide * (0.06 + 0.88 * chance(blob * 7)), unit * (0.9 + 1.9 * chance(blob * 5)));
                    let squeeze = 1.0 + 0.12 * (time * 1.3 + blob as f32).sin();
                    let ink = if blob % 3 == 0 { tones.other } else { tones.main };
                    brush.glow(px, tall * up, size * 1.9, ink, 0.4);
                    let tones = Tones { main: ink, light: mix(ink, WHITE, 0.35), dark: mix(ink, tones.dark, 0.6), ..tones };
                    brush.piece("perola", &tones, Place::at(px, tall * up, size).wide(squeeze).cover(0.92));
                }
            }
        }
    }
}
