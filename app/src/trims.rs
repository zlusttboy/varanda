//! Enfeites que cada um escolhe para o próprio perfil: moldura do cartão, anel da foto e placa na lista. Tudo desenhado aqui.

use slint::{Color, Image, Rgba8Pixel};

use crate::art::{self, cut, drawn, mix, outside};

pub const TRIMS: [&str; 7] = ["Nenhum", "Néon", "Espinhos", "Derretendo", "Chamas", "Cristais", "Nuvens"];
/// Letras que todo Windows 10 e 11 já tem.
pub const FONTS: [(&str, &str); 8] = [
    ("Normal", ""),
    ("Cursiva", "Segoe Script"),
    ("Caneta", "Ink Free"),
    ("Quadrinhos", "Comic Sans MS"),
    ("Cartaz", "Impact"),
    ("Livro", "Georgia"),
    ("Máquina", "Consolas"),
    ("Convite", "Gabriola"),
];
/// Cores para o cartão e o nome.
pub const TONES: [&str; 15] = [
    "#0b0b0c", "#f5f5f7", "#5b2bff", "#b7a2ff", "#ff2d95", "#ff9ffc", "#d6336c", "#7a0026", "#f23f43", "#ff7a1a", "#f5c04e", "#23a55a", "#7cff67", "#0ea5e9", "#1e3a8a",
];

fn chance(seed: i32) -> f32 {
    let mixed = (seed as u32).wrapping_mul(0x9e37_79b1);
    let mixed = (mixed ^ (mixed >> 15)).wrapping_mul(0x85eb_ca6b);
    ((mixed ^ (mixed >> 13)) & 0xffff) as f32 / 65535.0
}

/// Onde o ponto está em relação à borda enfeitada.
struct Spot {
    /// Caminho andado ao longo da borda, e a volta inteira.
    along: f32,
    round: f32,
    /// Distância até a borda: positiva por fora.
    out: f32,
    /// Para onde a borda olha: 1 é para baixo e -1 para cima.
    down: f32,
    /// Quanto o enfeite pode sair.
    room: f32,
}

/// Cor e cobertura do enfeite no ponto, ou nada.
fn ornament(kind: i32, spot: &Spot, ink: [f32; 3]) -> Option<([f32; 3], f32)> {
    let Spot { along, round, out, down, room } = *spot;
    // Pedaços iguais que fecham a volta certinho.
    let cells = |size: f32| {
        let size = round / (round / size).round().max(3.0);
        let place = along / size;
        (place.floor() as i32, place.fract(), size)
    };
    let edge = |far: f32| (0.5 - far).clamp(0.0, 1.0);
    let light = mix(ink, [255.0; 3], 0.55);
    let dark = ink.map(|part| part * 0.38);
    match kind {
        1 => {
            let glow = (-out.abs() / (room * 0.2)).exp() * 0.75;
            let core = edge(out.abs() - room * 0.07);
            Some((mix(ink, [255.0; 3], core * 0.85), glow.max(core)))
        }
        2 => {
            let (cell, at, _) = cells(room * 0.85);
            let tall = room * (0.45 + 0.5 * chance(cell * 7 + 3));
            let lean = 0.35 + 0.3 * chance(cell * 3 + 1);
            let slope = if at < lean { at / lean } else { (1.0 - at) / (1.0 - lean) };
            let far = out - tall * slope.powf(1.5);
            (out > -room * 0.14 && far < 0.5).then(|| (mix(if at < lean { light } else { dark }, ink, (-out / room).clamp(0.0, 1.0) + 0.25), edge(far)))
        }
        3 => {
            let (cell, at, size) = cells(room * 1.25);
            let bump = (1.0 - ((at - 0.5) * 2.0).powi(2)).max(0.0).sqrt();
            let long = room * (0.25 + 0.7 * chance(cell * 11 + 5));
            // Escorre para baixo: por dentro em cima, por fora embaixo.
            let (reach, depth) = if down < 0.0 { (long * bump * -down, -out) } else { (long * bump * down, out) };
            let far = depth - reach.max(room * 0.1);
            let shine = (-((at - 0.32) * size / 3.0).powi(2)).exp() * 0.7 * down.abs();
            (depth > -room * 0.16 && far < 0.5).then(|| (mix(mix(ink, dark, (depth / room).clamp(0.0, 0.5)), [255.0; 3], shine), edge(far)))
        }
        4 => {
            let turn = along / round * std::f32::consts::TAU;
            let waves = (round / room * 0.9).round();
            let tongue = 0.5 + 0.28 * (turn * waves).sin() + 0.22 * (turn * (waves * 1.7).round() + 1.3).sin() + 0.16 * (turn * (waves * 3.1).round() + 0.4).sin();
            // O fogo sobe: em cima é mais alto.
            let tall = room * tongue.clamp(0.12, 1.0) * (0.72 - 0.28 * down);
            let heat = 1.0 - (out.max(0.0) / tall).clamp(0.0, 1.0);
            (out > -room * 0.2 && heat > 0.0).then(|| (mix(ink, [255.0, 240.0, 190.0], heat * heat * 0.9), (heat * 1.6).min(1.0) * edge(-out - room * 0.2 + 0.5)))
        }
        5 => {
            let (cell, at, _) = cells(room * 0.7);
            let tall = room * chance(cell * 5 + 2).powi(2);
            let tip = 0.25 + 0.5 * chance(cell * 13);
            let slope = if at < tip { at / tip } else { (1.0 - at) / (1.0 - tip) };
            let far = out - tall * (0.25 + 0.75 * slope);
            let face = if at < tip { light } else { ink };
            (out > -room * 0.12 && far < 0.5).then(|| (mix(face, [255.0; 3], if (at - tip).abs() < 0.05 { 0.7 } else { 0.0 }), edge(far) * 0.92))
        }
        6 => {
            let (cell, at, size) = cells(room * 1.1);
            // A bola do vizinho também pode alcançar o ponto.
            let near = (-1..=1).map(|step| {
                let wide = size * (0.5 + 0.28 * chance((cell + step) * 17 + 9));
                ((at - 0.5 - step as f32) * size).hypot(out) - wide
            });
            let far = near.fold(f32::MAX, f32::min);
            (out > -room * 0.35 && far < 0.5).then(|| (mix(ink, [255.0; 3], 0.3 - 0.3 * down * (out / room).clamp(0.0, 1.0)), edge(far)))
        }
        _ => None,
    }
}

fn parts(color: Color) -> [f32; 3] {
    [color.red(), color.green(), color.blue()].map(f32::from)
}

/// Moldura em volta de um cartão. A imagem sobra `room` para cada lado dele.
pub fn frame(kind: i32, width: f32, height: f32, room: f32, radius: f32, ink: Color) -> Image {
    if kind <= 0 || width < room * 3.0 || height < room * 3.0 {
        return Image::default();
    }
    let ink = parts(ink);
    let (wide, tall) = (width - room * 2.0, height - room * 2.0);
    let side = |size: f32| (size.round() as u32).clamp(1, 4096);
    drawn(side(width), side(height), |_, x, y| {
        let (x, y) = (x - room, y - room);
        let out = outside(x, y, wide, tall, radius);
        if out < -room {
            return Rgba8Pixel::default();
        }
        // De que lado do cartão o ponto está, e quanto falta para dar a volta até ele.
        let (left, right, above, below) = (x, wide - x, y, tall - y);
        let least = left.min(right).min(above).min(below);
        let (along, down) = if least == above {
            (x.clamp(0.0, wide), -1.0)
        } else if least == right {
            (wide + y.clamp(0.0, tall), 0.0)
        } else if least == below {
            (wide * 2.0 + tall - x.clamp(0.0, wide), 1.0)
        } else {
            (wide * 2.0 + tall * 2.0 - y.clamp(0.0, tall), 0.0)
        };
        let spot = Spot { along, round: (wide + tall) * 2.0, out, down, room };
        ornament(kind, &spot, ink).map_or(Rgba8Pixel::default(), |(color, cover)| cut(color, cover))
    })
}

/// Anel em volta de uma foto redonda de lado `size`. A imagem sobra `room` para cada lado.
pub fn ring(kind: i32, size: f32, room: f32, ink: Color) -> Image {
    if kind <= 0 {
        return Image::default();
    }
    let ink = parts(ink);
    let whole = size + room * 2.0;
    let side = (whole.round() as u32).clamp(1, 2048);
    let radius = size / 2.0;
    drawn(side, side, |_, x, y| {
        let (x, y) = (x - whole / 2.0, y - whole / 2.0);
        let far = x.hypot(y);
        let out = far - radius;
        if out < -room {
            return Rgba8Pixel::default();
        }
        let round = std::f32::consts::TAU * radius;
        let along = (y.atan2(x) / std::f32::consts::TAU + 0.5) * round;
        let spot = Spot { along, round, out, down: y / far.max(1.0), room };
        ornament(kind, &spot, ink).map_or(Rgba8Pixel::default(), |(color, cover)| cut(color, cover))
    })
}

/// Placa atrás do nome na lista: um dos fundos, que aparece da esquerda para a direita.
pub fn plate(kind: i32, seed: i32, width: f32, height: f32, radius: f32) -> Image {
    if kind <= 0 {
        return Image::default();
    }
    let side = |size: f32| (size.round() as u32).clamp(2, 2048);
    let (wide, tall) = (side(width), side(height));
    let picture = art::still(kind as usize - 1, wide, tall, 3.0 + (seed % 40) as f32 * 1.7);
    drawn(wide, tall, |at, x, y| {
        let pixel = picture.as_slice()[at];
        let share = ((x / width - 0.12) / 0.88).clamp(0.0, 1.0);
        let shade = share * share * (3.0 - 2.0 * share) * 0.8;
        cut([pixel.r, pixel.g, pixel.b].map(f32::from), shade * (0.5 - outside(x, y, width, height, radius)).clamp(0.0, 1.0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_trim_draws_around_and_leaves_the_middle_free() {
        let ink = Color::from_rgb_u8(255, 45, 149);
        for (kind, name) in TRIMS.iter().enumerate().skip(1) {
            let whole = frame(kind as i32, 348.0, 448.0, 24.0, 16.0, ink).to_rgba8_premultiplied().unwrap();
            let painted = whole.as_slice().iter().filter(|pixel| pixel.a > 100).count();
            assert!(painted > 900, "{name} quase não aparece: {painted}");
            assert_eq!(whole.as_slice()[224 * 348 + 174].a, 0, "{name} cobre o cartão");
            let around = ring(kind as i32, 80.0, 14.0, ink).to_rgba8_premultiplied().unwrap();
            assert_eq!((around.width(), around.as_slice()[54 * 108 + 54].a), (108, 0), "{name}");
            assert!(around.as_slice().iter().any(|pixel| pixel.a > 200), "{name}");
        }
        assert_eq!(frame(0, 348.0, 448.0, 24.0, 16.0, ink).size().width, 0);
    }

    #[test]
    fn a_plate_fades_in_from_the_name() {
        let plate = plate(7, 3, 240.0, 46.0, 8.0).to_rgba8_premultiplied().unwrap();
        let at = |x: usize| plate.as_slice()[23 * 240 + x].a;
        assert!(at(4) == 0 && at(120) > 40 && at(230) > at(120));
    }
}
