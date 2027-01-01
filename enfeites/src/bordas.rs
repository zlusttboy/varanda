//! O que corre em volta da foto ou do cartão.

use std::f32::consts::{PI, TAU};

use tiny_skia::Path;

use crate::pincel::{Brush, Edge, Place, Tones, WHITE, chance, drift, mix, trail};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ring {
    Nothing,
    Neon,
    Vine,
    Fire,
    Melt,
    Spikes,
    Storm,
    Pearls,
    Ribbon,
    Crescent,
    Bubble,
    Pixel,
    Shards,
    Mist,
    Gold,
    Web,
    Clouds,
    Stream,
    Brushed,
    Lights,
    Chain,
    Fur,
}

/// Pedaços iguais que fecham a volta certinho.
fn cells(edge: &Edge, size: f32) -> i32 {
    ((edge.round / (edge.unit * size)).round() as i32).max(5)
}

/// Até onde há enfeite, para cada lado do meio de cima.
pub fn reach(edge: &Edge) -> f32 {
    if edge.card.is_none() {
        return 0.5;
    }
    (1..=100).map(|step| step as f32 / 200.0).find(|at| edge.weight(*at) < 0.03).unwrap_or(0.5)
}

/// Fio que acompanha a borda só onde há enfeite.
fn strand(edge: &Edge, out: impl Fn(f32) -> f32) -> Option<Path> {
    if edge.card.is_none() {
        return edge.thread(out);
    }
    let far = reach(edge);
    trail((0..=240).map(|step| (step as f32 / 120.0 - 1.0) * far).map(|at| edge.off(at, out(at))), false)
}

/// Labaredas: línguas curvas, em camadas de cor lisa, que sobem, se inclinam e trocam de tamanho.
pub fn flames(brush: &mut Brush, edge: &Edge, tones: &Tones, time: f32, tall: f32) {
    let unit = edge.unit;
    let count = cells(edge, 0.62 * tall.sqrt());
    let hot = mix(tones.other, WHITE, 0.55);
    for (layer, (ink, share)) in [(tones.dark, 1.15), (tones.main, 1.0), (tones.other, 0.64), (hot, 0.34)].into_iter().enumerate() {
        let base = |at: f32| unit * 0.16 * (0.4 + share) * edge.weight(at);
        if let Some(path) = edge.band(|at| -base(at), base) {
            brush.fill(&path, ink, 1.0);
        }
        for cell in 0..count {
            let wide = 1.0 / count as f32;
            let middle = (cell as f32 + 0.5 + 0.3 * (chance(cell * 3) - 0.5)) * wide;
            let weight = edge.weight(middle);
            if weight < 0.04 {
                continue;
            }
            let [_, _, _, ny] = edge.at(middle);
            // O fogo sobe: em cima é mais alto.
            let live = 0.3 + 0.9 * drift(cell + 60, time * 2.3 + chance(cell) * 5.0);
            let high = unit * tall * share * weight * live * (0.82 - 0.25 * ny);
            let lean = ((time * 2.6 + cell as f32 * 1.9).sin() * 0.55 + 0.35) * wide;
            let half = wide * (0.72 + 0.2 * chance(cell * 5)) * (0.45 + 0.55 * share);
            let at = |across: f32, up: f32| edge.off(middle + across, high * up);
            let mut pen = tiny_skia::PathBuilder::new();
            let (x, y) = at(-half, 0.0);
            pen.move_to(x, y);
            let curve = |pen: &mut tiny_skia::PathBuilder, a: (f32, f32), b: (f32, f32), to: (f32, f32)| pen.cubic_to(a.0, a.1, b.0, b.1, to.0, to.1);
            curve(&mut pen, at(-half * 1.15, 0.42), at(lean - half * 0.15, 0.5), at(lean, 1.0));
            curve(&mut pen, at(lean + half * 0.32, 0.66), at(half * 1.25, 0.5), at(half, 0.0));
            curve(&mut pen, at(half * 0.4, -0.08), at(-half * 0.4, -0.08), at(-half, 0.0));
            if let Some(path) = pen.finish() {
                brush.fill(&path, ink, 1.0);
            }
            // Pedaço que se solta.
            if layer == 1 && cell % 3 == 0 {
                let fly = (time * 0.9 + chance(cell * 11)).fract();
                let (x, y) = at(lean, 0.9 + fly * 0.5);
                brush.piece("faisca", tones, Place::at(x, y, unit * 0.24 * weight * (1.0 - fly)));
            }
        }
    }
}

/// Bolinhas de luz que andam pela borda.
fn runners(brush: &mut Brush, edge: &Edge, tones: &Tones, time: f32, count: i32, floor: f32) {
    for runner in 0..count {
        let at = runner as f32 / count as f32 + time * 0.09;
        for step in 0..10 {
            let (x, y) = edge.off(at - step as f32 * 0.006, 0.0);
            let fade = 1.0 - step as f32 / 10.0;
            brush.glow(x, y, edge.unit * 0.5 * fade, tones.light, 0.4 * fade * edge.weight(at).max(floor));
        }
    }
}

pub fn ring(brush: &mut Brush, kind: Ring, edge: &Edge, tones: &Tones, time: f32) {
    let unit = edge.unit;
    let circle = edge.card.is_none();
    match kind {
        Ring::Nothing => {}
        Ring::Neon => {
            let pulse = 0.85 + 0.15 * (time * 2.1).sin();
            if let Some(path) = edge.thread(|_| unit * 0.12) {
                brush.neon(&path, tones.main, pulse, unit * 0.14);
            }
            runners(brush, edge, tones, time, if circle { 2 } else { 4 }, 1.0);
        }
        Ring::Vine => {
            let count = cells(edge, 2.0);
            for side in [0.0, PI] {
                let wave = |at: f32| (at * count as f32 * TAU + side + (time * 0.5).sin() * 0.3).sin() * unit * 0.2 * edge.weight(at);
                if let Some(path) = strand(edge, wave) {
                    brush.line(&path, brush.leaf.dark, 1.0, unit * 0.16);
                    brush.line(&path, mix(brush.leaf.dark, brush.leaf.main, 0.6), 1.0, unit * 0.08);
                }
            }
            for leaf in 0..count * 2 {
                let at = (leaf as f32 + 0.5) / (count * 2) as f32;
                let (weight, out) = (edge.weight(at), if leaf % 2 == 0 { 0.3 } else { -0.06 });
                let [_, _, nx, ny] = edge.at(at);
                let (x, y) = edge.off(at, unit * out);
                let sway = (time * 1.3 + leaf as f32).sin() * 0.18;
                let lean = if leaf % 2 == 0 { 0.7 } else { 2.3 };
                brush.piece("folha", tones, Place::at(x, y, unit * 0.34 * weight * (0.75 + 0.5 * chance(leaf))).turn(ny.atan2(nx) + PI / 2.0 + lean + sway));
            }
        }
        Ring::Fire => flames(brush, edge, tones, time, 1.0),
        Ring::Melt => {
            let count = cells(edge, 1.1) as f32;
            let drip = |at: f32| {
                let [_, _, _, ny] = edge.at(at);
                let place = at.rem_euclid(1.0) * count;
                let (cell, part) = (place.floor() as i32, place.fract());
                let bump = (1.0 - ((part - 0.5) * 2.0).powi(2)).max(0.0).sqrt();
                let long = 0.3 + 0.7 * drift(cell, time * 0.5 + chance(cell) * 9.0);
                (bump * long, ny)
            };
            // Escorre para baixo: por dentro em cima, por fora embaixo.
            let outer = |at: f32| { let (long, ny) = drip(at); unit * edge.weight(at) * (0.2 + 0.75 * long * ny.max(0.0)) };
            let inner = |at: f32| { let (long, ny) = drip(at); -unit * edge.weight(at) * (0.1 + 0.55 * long * (-ny).max(0.0)) };
            if let Some(path) = edge.band(inner, outer) {
                brush.fill(&path, tones.main, 1.0);
            }
            if let Some(path) = edge.band(|at| outer(at) * 0.35, |at| outer(at) * 0.62) {
                brush.fill(&path, tones.light, 0.75);
            }
        }
        Ring::Spikes | Ring::Fur => {
            let fur = kind == Ring::Fur;
            for (layer, (ink, share)) in [(tones.dark, 1.0), (tones.main, 0.84), (tones.light, 0.45)].into_iter().enumerate() {
                let count = cells(edge, if fur { 0.5 } else { 0.95 }) as f32;
                let path = edge.band(|at| -unit * 0.14 * share * edge.weight(at), |at| {
                    let place = at.rem_euclid(1.0) * count + layer as f32 * 0.5 * f32::from(u8::from(fur));
                    let (cell, part) = (place.floor() as i32, place.fract());
                    let lean = if fur { 0.75 } else { 0.35 + 0.3 * chance(cell * 3 + 1) };
                    let slope = if part < lean { part / lean } else { (1.0 - part) / (1.0 - lean) };
                    let live = 0.55 + 0.45 * (time * 1.6 + chance(cell + 40) * TAU).sin() * if fur { 0.35 } else { 0.5 };
                    unit * share * edge.weight(at) * (0.16 + slope.powf(1.4) * live * (0.6 + 0.5 * chance(cell * 7)) * if fur { 0.62 } else { 1.0 })
                });
                if let Some(path) = path {
                    brush.fill(&path, ink, 1.0);
                }
            }
        }
        Ring::Storm => {
            let beat = (time * 11.0) as i32;
            for strand in 0..3 {
                let count = cells(edge, 0.55);
                let path = edge.thread(|at| {
                    let place = at * count as f32;
                    let value = |cell: i32| chance((cell.rem_euclid(count)) * 13 + beat * 101 + strand * 977) - 0.5;
                    let (cell, part) = (place.floor() as i32, place.fract());
                    unit * (0.16 + (value(cell) + (value(cell + 1) - value(cell)) * part) * 0.85 * edge.weight(at).max(0.25))
                });
                if let Some(path) = path {
                    let ink = if strand == 1 { tones.other } else { tones.main };
                    brush.neon(&path, ink, if strand == 2 { 0.4 } else { 0.9 }, unit * 0.07);
                }
            }
        }
        Ring::Pearls | Ring::Chain => {
            let count = cells(edge, if kind == Ring::Chain { 0.62 } else { 0.5 });
            for bead in 0..count {
                let at = bead as f32 / count as f32 + time * 0.012;
                let weight = edge.weight(at);
                let (x, y) = edge.off(at, unit * 0.1);
                let [_, _, nx, ny] = edge.at(at);
                if kind == Ring::Chain {
                    let link = Place::at(x, y, unit * 0.5 * weight).turn(ny.atan2(nx)).wide(if bead % 2 == 0 { 0.8 } else { 0.34 });
                    brush.piece("elo", tones, link);
                    continue;
                }
                let size = unit * 0.25 * weight * if bead % 4 == 0 { 1.3 } else { 1.0 };
                brush.piece("perola", tones, Place::at(x, y, size));
                let shine = ((time * 1.8 - bead as f32 * 0.7).sin() - 0.75).max(0.0) * 4.0;
                brush.glow(x, y, size * 2.2, tones.light, shine * 0.7);
            }
        }
        Ring::Ribbon => {
            for strand in 0..3 {
                let ink = [tones.main, tones.light, tones.other][strand];
                let phase = strand as f32 * TAU / 3.0;
                let turns = if circle { 3.0 } else { 7.0 };
                let middle = move |at: f32| unit * (0.14 + 0.26 * (at * TAU * turns + phase + time * 0.9).sin());
                let thick = move |at: f32| unit * 0.1 * (0.35 + (at * TAU * (turns + 1.0) - time * 0.7 + phase).cos().abs());
                if let Some(path) = edge.band(|at| (middle(at) - thick(at)) * edge.weight(at), |at| (middle(at) + thick(at)) * edge.weight(at)) {
                    brush.fill(&path, ink, 0.85);
                }
            }
        }
        Ring::Crescent => {
            let sway = 0.12 + (time * 0.5).sin() * 0.03;
            let thick = |at: f32| if circle { ((at + sway) * TAU).cos().mul_add(-0.5, 0.5).powf(1.5) * 0.85 + 0.07 } else { edge.weight(at) * (0.46 + 0.16 * (at * TAU * 7.0 - time * 1.8).sin()) };
            for (share, cover) in [(1.9, 0.14), (1.45, 0.2)] {
                if let Some(path) = edge.band(|at| -unit * 0.2 * thick(at) * share, |at| unit * thick(at) * share * 0.62) {
                    brush.fill(&path, tones.main, cover);
                }
            }
            if let Some(path) = edge.band(|at| -unit * 0.14 * thick(at), |at| unit * thick(at) * 0.72) {
                brush.fill(&path, tones.main, 1.0);
            }
            if let Some(path) = edge.band(|at| unit * thick(at) * 0.05, |at| unit * thick(at) * 0.5) {
                brush.fill(&path, tones.light, 0.85);
            }
            runners(brush, edge, tones, time, 2, 0.0);
        }
        Ring::Bubble => {
            let wave = |at: f32| unit * (0.14 + 0.06 * (at * TAU * 3.0 + time * 1.4).sin() + 0.04 * (at * TAU * 5.0 - time).sin());
            if let Some(path) = edge.band(|at| wave(at) - unit * 0.3, wave) {
                brush.fill(&path, tones.main, 0.3);
            }
            if let Some(path) = edge.thread(wave) {
                brush.line(&path, tones.light, 0.9, unit * 0.07);
            }
            for (from, long, ink) in [(-0.17, 0.11, WHITE), (0.33, 0.13, tones.other), (0.52, 0.05, WHITE)] {
                let path = trail((0..=16).map(|step| from + (time * 0.4).sin() * 0.015 + long * step as f32 / 16.0).map(|at| edge.off(at, wave(at) - unit * 0.17)), false);
                if let Some(path) = path {
                    brush.line(&path, ink, 0.85, unit * 0.11);
                }
            }
        }
        Ring::Pixel => {
            let count = cells(edge, 0.3);
            let grid = (unit * 0.27).max(1.0);
            let step = (time * 9.0) as i32;
            for bit in 0..count {
                let at = bit as f32 / count as f32;
                let (x, y) = edge.off(at, unit * 0.12);
                let (x, y) = ((x / grid).round() * grid, (y / grid).round() * grid);
                let lit = (bit + step).rem_euclid(24);
                let ink = if lit < 3 { tones.light } else if lit < 6 { tones.other } else { tones.main };
                let half = grid * 0.5;
                if let Some(square) = tiny_skia::Rect::from_ltrb(x - half, y - half, x + half, y + half) {
                    brush.fill(&tiny_skia::PathBuilder::from_rect(square), ink, 1.0);
                }
            }
        }
        Ring::Shards => {
            let count = cells(edge, 0.55);
            for shard in 0..count {
                let at = (shard as f32 + 0.3 * chance(shard)) / count as f32;
                let weight = edge.weight(at);
                let [_, _, nx, ny] = edge.at(at);
                let size = unit * (0.24 + 0.42 * chance(shard * 3 + 2)) * weight;
                let (x, y) = edge.off(at, size * 0.55);
                brush.piece("cristal", tones, Place::at(x, y, size).turn(ny.atan2(nx) + PI / 2.0 + (chance(shard * 5) - 0.5) * 0.9).wide(0.95));
                let shine = ((time * 1.5 + chance(shard + 70) * TAU).sin() - 0.6).max(0.0) * 2.4;
                brush.piece("brilho", tones, Place::at(x + size * 0.2, y - size * 0.3, size * 0.6 * shine).cover(shine));
            }
        }
        Ring::Mist => {
            let count = cells(edge, 0.55);
            for puff in 0..count * 2 {
                let at = puff as f32 / (count * 2) as f32 + time * 0.01 * if puff % 2 == 0 { 1.0 } else { -1.0 };
                let weight = edge.weight(at);
                let (x, y) = edge.off(at, unit * (drift(puff, time * 0.4) * 0.62 - 0.12));
                let ink = [tones.main, tones.other, tones.dark, tones.light][puff as usize % 4];
                brush.mist(x, y, unit * weight * (0.5 + 0.4 * chance(puff * 3)), ink, 0.75);
            }
            runners(brush, edge, tones, time * 0.5, 2, 0.0);
        }
        Ring::Gold => {
            for (out, wide, ink) in [(0.12, 0.36, tones.dark), (0.12, 0.24, tones.main), (0.17, 0.08, tones.light)] {
                if let Some(path) = edge.thread(|_| unit * out) {
                    brush.line(&path, ink, 1.0, unit * wide);
                }
            }
            runners(brush, edge, tones, time, 2, 1.0);
        }
        Ring::Web => {
            let count = cells(edge, 1.1);
            for (out, dip) in [(0.0, 0.0), (0.34, 0.16), (0.7, 0.26)] {
                let path = strand(edge, |at| {
                    let part = (at.rem_euclid(1.0) * count as f32).fract();
                    unit * edge.weight(at) * (out - dip * (part * PI).sin() * (1.0 + 0.15 * (time * 2.0).sin()))
                });
                if let Some(path) = path {
                    brush.line(&path, tones.light, 0.9, (unit * 0.05).max(0.8));
                }
            }
            for spoke in 0..count {
                let at = spoke as f32 / count as f32;
                if edge.weight(at) < 0.05 {
                    continue;
                }
                if let Some(path) = trail([edge.off(at, 0.0), edge.off(at, unit * 0.85 * edge.weight(at))], false) {
                    brush.line(&path, tones.light, 0.9, (unit * 0.05).max(0.8));
                }
            }
        }
        Ring::Clouds => {
            let count = cells(edge, 0.62);
            for (lift, ink) in [(0.0, tones.dark), (0.07, tones.main), (0.15, tones.light)] {
                for puff in 0..count {
                    let at = puff as f32 / count as f32;
                    let weight = edge.weight(at);
                    let size = unit * weight * (0.34 + 0.16 * chance(puff * 17 + 9) + 0.05 * (time * 1.1 + puff as f32).sin()) * (1.0 - lift * 1.5);
                    let (x, y) = edge.off(at, unit * 0.16);
                    if let Some(path) = tiny_skia::PathBuilder::from_circle(x - unit * lift * 0.6, y - unit * lift, size.max(0.1)) {
                        brush.fill(&path, ink, if lift > 0.1 { 0.8 } else { 1.0 });
                    }
                }
            }
        }
        Ring::Stream => {
            let count = if circle { 4.0 } else { 11.0 };
            for (layer, (ink, cover)) in [(tones.dark, 0.7), (tones.main, 0.9), (tones.light, 0.9)].into_iter().enumerate() {
                let phase = layer as f32 * 1.9;
                let share = 1.0 - layer as f32 * 0.3;
                let crest = move |at: f32| (at * TAU * count - time * (1.6 + 0.4 * layer as f32) + phase).sin() * 0.5 + 0.5;
                let path = edge.band(|at| -unit * 0.12 * share * edge.weight(at), |at| unit * edge.weight(at) * share * (0.18 + 0.62 * crest(at).powi(2)));
                if let Some(path) = path {
                    brush.fill(&path, ink, cover);
                }
            }
            for drop in 0..8 {
                let (at, fly) = (drop as f32 / 8.0 + time * 0.06, (time * 0.8 + chance(drop) * 3.0).fract());
                let (x, y) = edge.off(at, unit * (0.4 + fly * 0.5));
                brush.piece("perola", tones, Place::at(x, y, unit * 0.1 * edge.weight(at)).cover((1.0 - fly) * 1.5));
            }
        }
        Ring::Brushed => {
            let start = time * 0.05;
            for (layer, (ink, cover)) in [(tones.dark, 0.95), (tones.main, 1.0)].into_iter().enumerate() {
                for hair in 0..3 {
                    let seed = layer as i32 * 50 + hair * 7;
                    let long = if circle { 0.86 } else { 1.0 };
                    let thick = move |at: f32| {
                        let way = (at - start).rem_euclid(1.0) / long;
                        if way > 1.0 { 0.0 } else { (way * PI).sin().max(0.0).sqrt() * (0.15 + 1.1 * drift(seed, way * 30.0)) }
                    };
                    let out = unit * (0.34 - 0.2 * hair as f32 - 0.1 * layer as f32);
                    let path = edge.band(|at| out - unit * 0.1 * thick(at) * edge.weight(at), |at| out + unit * 0.13 * thick(at) * edge.weight(at));
                    if let Some(path) = path {
                        brush.fill(&path, ink, cover);
                    }
                }
            }
        }
        Ring::Lights => {
            let count = cells(edge, 1.05);
            if let Some(path) = strand(edge, |at| unit * 0.1 * (at * count as f32 * TAU).cos()) {
                brush.line(&path, [38, 54, 44], 1.0, (unit * 0.08).max(1.0));
            }
            for lamp in 0..count {
                let at = (lamp as f32 + 0.5) / count as f32;
                let weight = edge.weight(at);
                let ink = [tones.main, tones.other, tones.light, tones.dark][lamp as usize % 4];
                let on = 0.35 + 0.65 * ((time * 1.6).floor() as i32 + lamp).rem_euclid(2) as f32;
                let [_, _, nx, ny] = edge.at(at);
                let (x, y) = edge.off(at, unit * 0.24);
                brush.glow(x, y, unit * 0.7 * weight, ink, 0.6 * on);
                let bulb = Tones { main: mix(mix(ink, [20; 3], 0.45), ink, on), light: mix(ink, WHITE, 0.7 * on), ..*tones };
                brush.piece("lampada", &bulb, Place::at(x, y, unit * 0.34 * weight).turn(ny.atan2(nx) - PI / 2.0 + (time * 1.4 + lamp as f32).sin() * 0.15));
            }
        }
    }
}
