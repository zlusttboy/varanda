//! Fundos animados e a arte das fotos, capas e servidores. Tudo é calculado aqui, sem placa de vídeo:
//! uma imagem pequena, ampliada para o tamanho certo.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Instant;

use image::RgbaImage;
use image::imageops::{FilterType, crop_imm, resize};
use rayon::prelude::*;
use slint::{Color, Image, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer};

use crate::GlassShape;
use crate::glass::{self, Frost, Pool};
use crate::sound::locked;

pub const SCENES: [&str; 8] = ["Seda", "Brasa", "Aurora", "Tinta", "Retícula", "Fios", "Éter", "Cromo"];
const SILK: usize = 0;
const EMBER: usize = 1;
const AURORA: usize = 2;
const INK: usize = 3;
const DOTS: usize = 4;
const THREADS: usize = 5;
const ETHER: usize = 6;
const CHROME: usize = 7;

/// Cores de cada fundo, da sombra à luz.
const COLORS: [&[u32]; 8] = [
    &[0x020108, 0x1a0d5e, 0x5227ff, 0x7f5cff, 0xb7a2ff],
    &[0x120f17, 0x2a0f0a, 0x9a3412, 0xf97316, 0xfed7aa],
    &[0x5227ff, 0x2563eb, 0x10b981, 0x7cff67, 0x0ea5e9, 0x5227ff],
    &[0x162325, 0x15262b, 0x0b5f9c, 0x3d8fd0, 0x1a2628, 0xa22f2a, 0xde443b, 0xff9a90],
    &[0x0b0b0c, 0x4a4a4f, 0x8d8d94, 0xcfcfd6],
    &[0x08080a, 0xffffff],
    &[0x07040f, 0x0c0733, 0x2a1180, 0x8a2f8f, 0xa47bea, 0xcbaaff],
    &[0x040405, 0x0b0b0d, 0x1b1c1f, 0x6d7078, 0xf3f4f6, 0x9a9da5, 0x1c1d20, 0x08080a, 0xdcdee3],
];
/// Luz que cada fundo joga na moldura do cartão de entrada.
const GLOWS: [u32; 8] = [0x8b5cf6, 0xf97316, 0x4ade80, 0xef6a62, 0xd4d4d8, 0xffffff, 0xd8a5ff, 0xe4e6eb];
/// Quadros da entrada cuja memória roda: o que está na tela, o anterior, o que espera a vez e o que está sendo feito.
const KEPT: usize = 4;
/// Largura da imagem pequena.
const WIDTHS: [u32; 8] = [300, 160, 170, 200, 0, 900, 200, 260];

/// Arte das pessoas e dos servidores: fundo, instante, deslocamento e cores.
const LOOKS: [(usize, f32, f32, &[u32]); 8] = [
    (EMBER, 2.0, 0.3, &[0x120f17, 0x5a1236, 0xd6336c, 0xffb3c7]),
    (SILK, 4.0, 0.2, COLORS[SILK]),
    (EMBER, 9.0, 0.9, COLORS[EMBER]),
    (AURORA, 6.0, 0.35, COLORS[AURORA]),
    (INK, 3.0, 0.4, COLORS[INK]),
    (EMBER, 5.0, 0.1, &[0x08131a, 0x0b3b5c, 0x2f8fd8, 0xc9ecff]),
    (EMBER, 3.0, 0.6, &[0x04140c, 0x0b4a2a, 0x23a55a, 0xd9f99d]),
    (SILK, 14.0, 0.7, &[0x0a0410, 0x4a1330, 0xc2410c, 0xf59e0b, 0xfff0cf]),
];
/// Cor de fundo de cada arte na sala da chamada.
const TINTS: [u32; 8] = [0x5a1236, 0x33208a, 0x8a3a12, 0x0f5f4a, 0x7a2420, 0x124a70, 0x145c34, 0x6b2a18];

type Ramp = [[u8; 3]; 256];

fn parts(color: u32) -> [f32; 3] {
    [(color >> 16 & 255) as f32, (color >> 8 & 255) as f32, (color & 255) as f32]
}

pub fn mix(a: [f32; 3], b: [f32; 3], share: f32) -> [f32; 3] {
    std::array::from_fn(|part| a[part] + (b[part] - a[part]) * share)
}

fn ramp(colors: &[u32]) -> Ramp {
    let last = colors.len() - 1;
    std::array::from_fn(|step| {
        let place = step as f32 / 255.0 * last as f32;
        let at = (place as usize).min(last - 1);
        let share = place - at as f32;
        mix(parts(colors[at]), parts(colors[at + 1]), share * share * (3.0 - 2.0 * share)).map(|part| part as u8)
    })
}

fn shade(ramp: &Ramp, light: f32) -> [u8; 3] {
    ramp[(light.clamp(0.0, 1.0) * 255.0) as usize]
}

pub struct Sketch {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[u8; 3]>,
}

/// Linhas que um núcleo pega de uma vez: menos que isto, dividir custa mais que desenhar.
const ROWS: usize = 8;

fn each(width: usize, height: usize, paint: impl Fn(f32, f32) -> [u8; 3] + Sync) -> Vec<[u8; 3]> {
    let mut pixels = vec![[0; 3]; width * height];
    pixels.par_chunks_exact_mut(width).enumerate().with_min_len(ROWS).for_each(|(y, row)| {
        row.iter_mut().enumerate().for_each(|(x, pixel)| *pixel = paint(x as f32 / width as f32, y as f32 / height as f32));
    });
    pixels
}

/// Seno por uma parábola corrigida: erra menos de um milésimo e custa uma fração do exato. Serve até 2 bilhões de voltas.
#[inline(always)]
fn sine(x: f32) -> f32 {
    let turns = x * std::f32::consts::FRAC_1_PI * 0.5;
    let part = turns - (turns + 0.5f32.copysign(turns)) as i32 as f32;
    let wave = part * (8.0 - 16.0 * part.abs());
    wave * (0.775 + 0.225 * wave.abs())
}

#[inline(always)]
fn cosine(x: f32) -> f32 {
    sine(x + std::f32::consts::FRAC_PI_2)
}

/// Luz ao longo de uma dobra da seda, pronta: cada ponto custaria duas potências.
fn folds() -> &'static [f32] {
    static FOLDS: OnceLock<Vec<f32>> = OnceLock::new();
    FOLDS.get_or_init(|| {
        let light = |fold: f32| if fold < 0.7 { (fold / 0.7).powf(1.7) } else { ((1.0 - fold) / 0.3).powf(1.35) };
        (0..=4096).map(|step| light(step as f32 / 4096.0)).collect()
    })
}

/// Torce o plano sobre ele mesmo, volta após volta, como tinta girando na água.
fn swirl(mut x: f32, mut y: f32, t: f32, turns: u32) -> (f32, f32) {
    for turn in 1..=turns {
        let turn = turn as f32;
        x += 0.62 / turn * cosine(turn * 1.7 * y + t + turn * 1.3);
        y += 0.62 / turn * cosine(turn * 1.5 * x + t * 0.8 + turn * 0.7);
    }
    (x, y)
}

fn sketch(scene: usize, width: usize, height: usize, time: f32, seed: f32, ramp: &Ramp) -> Sketch {
    let wide = width as f32 / height as f32;
    let t = time;
    let pixels = match scene {
        SILK => {
            let folds = folds();
            each(width, height, |u, v| {
                let u = u * wide + seed;
                let (x, y) = (u * 0.87 - v * 0.5, u * 0.5 + v * 0.87 - u * 1.02);
                let place = y * 1.95 + 0.30 * sine(x * 1.6 + t * 0.22) + 0.12 * sine(x * 3.1 - t * 0.17 + y * 2.0) + t * 0.03;
                let fold = place - place.floor();
                // Cada dobra sobe devagar e desce depressa, como tecido.
                let light = folds[(fold * (folds.len() - 1) as f32) as usize];
                shade(ramp, light * (0.72 + 0.28 * sine(x * 1.7 + place * 1.3 - t * 0.15)) * 1.02)
            })
        }
        EMBER => each(width, height, |u, v| {
            let x = u * wide + seed;
            let bend = 0.17 * sine(x * 2.1 + t * 0.21 + 2.2 * v) + 0.10 * sine(v * 4.3 - t * 0.16 + x * 1.4);
            let light = u * 0.72 + (1.0 - v) * 0.42 + bend - 0.08;
            shade(ramp, light + 0.06 * sine((light + bend) * 11.0 + t * 0.1))
        }),
        AURORA => {
            let mut pixels = vec![[11, 11, 13]; width * height];
            for x in 0..width {
                let u = x as f32 / width as f32 + seed;
                let edge = 0.44 + 0.13 * sine(u * 4.2 + t * 0.28) + 0.07 * sine(u * 9.1 - t * 0.35) + 0.03 * sine(u * 23.0 + t * 0.5);
                let ray = 0.86 + 0.14 * sine(u * 47.0 + sine(u * 13.0 + t * 0.3) * 2.0);
                let color = shade(ramp, (u * 0.92 + 0.06 * sine(t * 0.12 + u * 3.0)).rem_euclid(1.0));
                for y in 0..height {
                    let v = y as f32 / height as f32;
                    let light = (1.0 - (v - edge + 0.34) / 0.42).clamp(0.0, 1.0);
                    let light = light * light * (3.0 - 2.0 * light) * ray * (0.72 + 0.28 * v / edge);
                    let pixel = &mut pixels[y * width + x];
                    *pixel = std::array::from_fn(|part| (pixel[part] as f32 + (color[part] as f32 - pixel[part] as f32) * light).clamp(0.0, 255.0) as u8);
                }
            }
            pixels
        }
        INK => each(width, height, |u, v| {
            let (x, y) = ((u - 0.5) * wide * 2.0, (v - 0.5) * 2.0);
            let far = x.hypot(y);
            let (sin, cos) = (1.9 * (1.25 - far * 0.55) + t * 0.05 + seed).sin_cos();
            let (mut x, mut y) = ((x * cos - y * sin) * 2.3, (x * sin + y * cos) * 2.3);
            let mut gloss = 0.0;
            for turn in 1..4 {
                let turn = turn as f32;
                x += 0.62 * sine(y * 1.25 + turn * 1.7 + t * 0.22);
                y += 0.62 * cosine(x * 1.12 - turn * 1.3 + t * 0.18);
                gloss += sine(x + y);
            }
            let light = 0.5 + 0.5 * sine(x * 0.85 + y * 0.5 + far * 0.7);
            shade(ramp, 0.02 + 0.98 * (light * 0.62 + (far * 0.55).min(1.0) * 0.38) + 0.10 * gloss / 3.0)
        }),
        ETHER => each(width, height, |u, v| {
            let (x, y) = swirl((u * wide + seed) * 2.1, v * 2.1, t * 0.35, 4);
            // Fitas claras com a beirada rosa, sobre um poço azul.
            let light = 0.5 + 0.5 * sine(x * 1.15 + y * 0.9);
            shade(ramp, light * light * (1.45 - 0.45 * light))
        }),
        CHROME => each(width, height, |u, v| {
            let (x, y) = swirl((u * wide + seed) * 1.7, v * 1.7, t * 0.22, 5);
            shade(ramp, 0.5 + 0.5 * sine(x + y * 0.7))
        }),
        DOTS => dots(width, height, t, seed, ramp),
        _ => threads(width, height, t, seed, ramp),
    };
    Sketch { width, height, pixels }
}

/// Ordem em que os pontos de um quadrado de 8 por 8 acendem.
fn bayer(x: usize, y: usize) -> f32 {
    let (mut value, mut x, mut y) = (0, x & 7, y & 7);
    for _ in 0..3 {
        value = value * 4 + [[0, 2], [3, 1]][y & 1][x & 1];
        x >>= 1;
        y >>= 1;
    }
    (value as f32 + 0.5) / 64.0
}

/// Calcula um ponto em cada seis e liga os do meio.
fn dots(width: usize, height: usize, t: f32, seed: f32, ramp: &Ramp) -> Vec<[u8; 3]> {
    const STEP: usize = 6;
    let wide = width as f32 / height as f32;
    let (across, down) = (width / STEP + 2, height / STEP + 2);
    let mut field = Vec::with_capacity(across * down);
    for y in 0..down {
        for x in 0..across {
            let (u, v) = ((x * STEP) as f32 / width as f32 * wide + seed, (y * STEP) as f32 / height as f32);
            let p = sine(u * 2.6 + t * 0.2 + 1.4 * sine(v * 3.1 - t * 0.13));
            let q = sine(v * 4.4 - t * 0.17 + 1.7 * sine(u * 1.9 + t * 0.1));
            let z = sine((u + v) * 5.2 + p * 1.6 + t * 0.09);
            field.push(0.36 + 0.30 * p * q + 0.26 * z * (0.6 + 0.4 * p));
        }
    }
    let order: [f32; 64] = std::array::from_fn(|at| bayer(at & 7, at >> 3));
    let mut pixels = vec![[0; 3]; width * height];
    pixels.par_chunks_exact_mut(width).enumerate().with_min_len(ROWS).for_each(|(y, line)| {
        let (row, low) = (y / STEP * across, (y % STEP) as f32 / STEP as f32);
        for (x, pixel) in line.iter_mut().enumerate() {
            let (at, right) = (row + x / STEP, (x % STEP) as f32 / STEP as f32);
            let top = field[at] + (field[at + 1] - field[at]) * right;
            let bottom = field[at + across] + (field[at + across + 1] - field[at + across]) * right;
            let light = (top + (bottom - top) * low).clamp(0.0, 1.0);
            let step = (light * 3.2 + order[(y & 7) * 8 + (x & 7)] * 0.98).min(3.0) as usize;
            *pixel = ramp[step * 85];
        }
    });
    pixels
}

fn threads(width: usize, height: usize, t: f32, seed: f32, ramp: &Ramp) -> Vec<[u8; 3]> {
    const COUNT: usize = 70;
    let mut light = vec![0f32; width * height];
    for x in 0..width {
        let u = x as f32 / width as f32;
        let loose = (u - 0.05).max(0.0).powf(1.35);
        let base = 0.86 - 0.72 * u + 0.10 * sine(u * 4.6 + t * 0.3 + seed);
        let bend = 0.17 * sine(u * 6.1 - t * 0.24 + seed * 2.0);
        for thread in 0..COUNT {
            let far = thread as f32 / COUNT as f32;
            let y = (base + loose * far * 1.05 + bend * far + 0.02 * sine(u * 9.0 + far * 5.0 + t * 0.4) * far) * height as f32;
            if y < 1.0 || y >= height as f32 - 2.0 {
                continue;
            }
            let (row, share) = (y as usize, y.fract());
            let glow = (0.62 * (1.0 - far) + 0.13) * (0.35 + 0.65 * (u * 2.4).min(1.0));
            light[row * width + x] += glow * (1.0 - share);
            light[(row + 1) * width + x] += glow * share;
        }
    }
    let mut pixels = vec![[0; 3]; width * height];
    pixels.par_iter_mut().zip(&light).with_min_len(8192).for_each(|(pixel, light)| *pixel = shade(ramp, *light));
    pixels
}

/// Amplia a imagem pequena. `smooth` mistura os pontos vizinhos e põe um grão fino por cima.
pub fn stretch(from: &Sketch, width: u32, height: u32, smooth: bool) -> SharedPixelBuffer<Rgb8Pixel> {
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    spread(from, &mut buffer, smooth);
    buffer
}

/// Grão pronto, em trincas iguais. Cada linha começa em um lugar diferente dele, e não muda de um quadro para outro.
fn grain() -> &'static [i16] {
    static GRAIN: OnceLock<Vec<i16>> = OnceLock::new();
    GRAIN.get_or_init(|| {
        let mut noise = 0x2545_f491u32;
        (0..16_384).flat_map(|_| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            [(noise >> 24) as i16 - 128; 3]
        }).collect()
    })
}

/// Primeiro cada linha pequena ganha a largura toda, uma vez; depois cada linha da tela mistura duas delas.
/// A segunda parte é a que pesa, e usa só contas de 16 bits, que o processador faz de oito em oito.
fn spread(from: &Sketch, buffer: &mut SharedPixelBuffer<Rgb8Pixel>, smooth: bool) {
    let (wide, tall) = (buffer.width() as usize, buffer.height() as usize);
    let place = |at: usize, size: usize, count: usize| {
        if !smooth {
            return ((at * count / size).min(count - 1), 0, 0);
        }
        let spot = ((at as f32 + 0.5) * count as f32 / size as f32 - 0.5).clamp(0.0, (count - 1) as f32);
        let first = spot as usize;
        (first, (first + 1).min(count - 1), (spot.fract() * 256.0) as u16)
    };
    let columns: Vec<_> = (0..wide).map(|x| place(x, wide, from.width)).collect();
    // A memória dos quadros anteriores serve de novo: pedir outra ao Windows a cada quadro custa caro.
    let mut lines = LINES.take();
    lines.resize(wide * from.height, [0; 3]);
    lines.par_chunks_exact_mut(wide).zip(from.pixels.par_chunks_exact(from.width)).with_min_len(ROWS).for_each(|(line, small)| {
        for (pixel, &(left, right, share)) in line.iter_mut().zip(&columns) {
            let (a, b) = (small[left], small[right]);
            *pixel = std::array::from_fn(|part| ((u16::from(a[part]) * (256 - share) + u16::from(b[part]) * share) >> 8) as u8);
        }
    });
    let grain = grain();
    buffer.make_mut_bytes().par_chunks_exact_mut(wide * 3).enumerate().with_min_len(ROWS).for_each(|(y, row)| {
        let (top, bottom, low) = place(y, tall, from.height);
        let line = |at: usize| lines[at * wide..][..wide].as_flattened();
        if !smooth {
            return row.copy_from_slice(line(top));
        }
        let start = ((y as u32).wrapping_mul(0x9e37_79b9) >> 20) as usize * 3;
        let high = 256 - low;
        for (((out, above), below), grain) in row.iter_mut().zip(line(top)).zip(line(bottom)).zip(&grain[start..]) {
            let value = ((u16::from(*above) * high + u16::from(*below) * low + 128) >> 8) as i16;
            *out = (value + ((grain * value.min(255 - value)) >> 10)).clamp(0, 255) as u8;
        }
    });
    LINES.set(lines);
}

/// Por onde o mouse passou e o líquido ainda não sentiu: a janela anota, e quem desenha o fundo usa.
static STIRS: Mutex<Vec<(f32, f32)>> = Mutex::new(Vec::new());

/// O mouse passou pelo fundo da entrada, de 0 a 1 nos dois sentidos.
pub fn stir(x: f32, y: f32) {
    let mut stirs = locked(&STIRS);
    // Com o fundo parado ninguém usa.
    if stirs.len() > 256 {
        stirs.clear();
    }
    stirs.push((x, y));
}

/// Escurece atrás da marca e da barra de título, que são brancas e sumiriam nas partes claras.
fn shelter(sketch: &mut Sketch) {
    let (width, height) = (sketch.width, sketch.height);
    SHADE.with_borrow_mut(|(wide, tall, shade)| {
        if (*wide, *tall) != (width, height) {
            (*wide, *tall) = (width, height);
            *shade = (0..width * height).map(|at| {
                let (u, v) = ((at % width) as f32 / width as f32, (at / width) as f32 / height as f32);
                let (across, down) = ((u - 0.5) / 0.30, (v - 0.24) / 0.15);
                let near = (-(across * across + down * down)).exp();
                let above = (1.0 - v / 0.09).clamp(0.0, 1.0);
                1.0 - (0.74 * near).max(0.45 * above)
            }).collect();
        }
        sketch.pixels.iter_mut().zip(shade.iter()).for_each(|(pixel, keep)| *pixel = pixel.map(|part| (f32::from(part) * keep) as u8));
    });
}

/// Fundo parado e escuro da sala da chamada, diferente em cada canal.
pub fn ambience(seed: i32, width: f32, height: f32) -> Image {
    let (width, height) = (width.clamp(2.0, 4096.0) as u32, height.clamp(2.0, 4096.0) as u32);
    let tall = (120 * height / width).max(2) as usize;
    let mut from = sketch(ETHER, 120, tall, 4.0 + seed as f32 * 2.7, 0.0, &ramp(COLORS[ETHER]));
    from.pixels.iter_mut().for_each(|pixel| *pixel = pixel.map(|part| (f32::from(part) * 0.3) as u8));
    Image::from_rgb8(stretch(&from, width, height, true))
}

/// Um quadro do fundo da entrada.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Order {
    pub scene: usize,
    pub width: u32,
    pub height: u32,
    /// Quantos pontos da tela cabem em um do desenho.
    pub scale: f32,
    /// Em segundos.
    pub time: f32,
    /// Refaz também o que se vê pelo vidro.
    pub frost: bool,
}

/// O quadro pronto.
pub struct Drawing {
    pub order: Order,
    pub frame: SharedPixelBuffer<Rgb8Pixel>,
    pub frost: Option<Frost>,
    /// Milésimos de segundo que ele levou.
    pub spent: f32,
}

pub fn paint(order: Order) -> Drawing {
    let start = Instant::now();
    let Order { width, height, .. } = order;
    let scene = order.scene.min(SCENES.len() - 1);
    let small = if scene == DOTS { (width as f32 / (3.0 * order.scale)).ceil() as u32 } else { WIDTHS[scene] }.max(2);
    let tall = (small as f32 * height as f32 / width as f32).round().max(2.0) as usize;
    let mut from = sketch(scene, small as usize, tall, order.time, 0.0, &ramp(COLORS[scene]));
    let stirs = std::mem::take(&mut *locked(&STIRS));
    POOL.with_borrow_mut(|pool| {
        stirs.into_iter().for_each(|(x, y)| pool.stir(x, y));
        pool.liquefy(&mut from, order.time);
    });
    if scene == ETHER || scene == CHROME {
        shelter(&mut from);
    }
    let frost = order.frost.then(|| Frost::under(&from, width));
    let frame = FRAMES.with_borrow_mut(|frames| {
        // O mais antigo já saiu da tela.
        let kept = if frames.len() >= KEPT { Some(frames.remove(0)) } else { None };
        let kept = kept.filter(|frame| (frame.width(), frame.height()) == (width, height));
        let mut frame = kept.unwrap_or_else(|| SharedPixelBuffer::new(width, height));
        spread(&from, &mut frame, scene != DOTS);
        frames.push(frame.clone());
        frame
    });
    Drawing { order, frame, frost, spent: start.elapsed().as_secs_f32() * 1000.0 }
}

/// Desenha o próximo quadro em outra linha de execução, enquanto a janela mostra o anterior.
/// Soltar termina a linha e devolve a memória dos quadros.
pub struct Painter {
    orders: Sender<Order>,
    drawings: Receiver<Drawing>,
    waiting: bool,
}

impl Painter {
    pub fn start() -> Painter {
        let (orders, asked) = channel();
        let (done, drawings) = channel();
        thread::spawn(move || {
            while let Ok(order) = asked.recv() {
                if done.send(paint(order)).is_err() {
                    return;
                }
            }
        });
        Painter { orders, drawings, waiting: false }
    }

    pub fn ask(&mut self, order: Order) {
        self.waiting = self.orders.send(order).is_ok();
    }

    /// O quadro pedido. Se ainda não ficou pronto, espera: falta pouco.
    pub fn take(&mut self) -> Option<Drawing> {
        if std::mem::take(&mut self.waiting) { self.drawings.recv().ok() } else { None }
    }
}

/// A entrada fechou: devolve a memória dos quadros.
pub fn rest() {
    FRAMES.take();
    LINES.take();
}

/// Quanto do ponto fica dentro de um retângulo de cantos redondos; negativo é dentro.
pub fn outside(x: f32, y: f32, width: f32, height: f32, radius: f32) -> f32 {
    let far = |at: f32, size: f32| (at - size / 2.0).abs() - size / 2.0 + radius;
    let (x, y) = (far(x, width), far(y, height));
    x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - radius
}

/// Já multiplicado pela transparência, como a tela espera.
pub fn cut(color: [f32; 3], cover: f32) -> Rgba8Pixel {
    let [r, g, b] = color.map(|part| (part * cover) as u8);
    Rgba8Pixel { r, g, b, a: (cover * 255.0) as u8 }
}

pub fn drawn(width: u32, height: u32, mut paint: impl FnMut(usize, f32, f32) -> Rgba8Pixel) -> Image {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    for (at, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        *pixel = paint(at, (at % width as usize) as f32 + 0.5, (at / width as usize) as f32 + 0.5);
    }
    Image::from_rgba8_premultiplied(buffer)
}

/// O mesmo que `drawn`, com as linhas divididas entre os núcleos: para o que é refeito a cada quadro.
pub fn drawn_together(width: u32, height: u32, paint: impl Fn(f32, f32) -> Rgba8Pixel + Sync) -> Image {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    buffer.make_mut_slice().par_chunks_exact_mut(width as usize).enumerate().with_min_len(ROWS).for_each(|(y, row)| {
        row.iter_mut().enumerate().for_each(|(x, pixel)| *pixel = paint(x as f32 + 0.5, y as f32 + 0.5));
    });
    Image::from_rgba8_premultiplied(buffer)
}

thread_local! {
    /// Linhas já na largura da tela, e os últimos quadros da entrada: a memória deles serve para os próximos.
    static LINES: RefCell<Vec<[u8; 3]>> = const { RefCell::new(Vec::new()) };
    static FRAMES: RefCell<Vec<SharedPixelBuffer<Rgb8Pixel>>> = const { RefCell::new(Vec::new()) };
    /// Quanto cada ponto escurece em `shelter`, para uma largura e uma altura.
    static SHADE: RefCell<(usize, usize, Vec<f32>)> = const { RefCell::new((0, 0, Vec::new())) };
    static POOL: RefCell<Pool> = RefCell::new(Pool::new());
    /// Desenhos prontos: tipo, número, largura e altura.
    static READY: RefCell<HashMap<(u8, i32, u32, u32), Image>> = RefCell::default();
}

fn ready(kind: u8, seed: i32, width: f32, height: f32, draw: impl FnOnce(u32, u32) -> Image) -> Image {
    let side = |size: f32| (size.round() as u32).clamp(1, 1024);
    let (width, height) = (side(width), side(height));
    let key = (kind, seed, width, height);
    if let Some(image) = READY.with_borrow(|ready| ready.get(&key).cloned()) {
        return image;
    }
    let image = draw(width, height);
    READY.with_borrow_mut(|ready| {
        // shortcut: esvazia tudo quando enche; rever se alguém tiver centenas de amigos na mesma tela.
        if ready.len() > 600 {
            ready.clear();
        }
        ready.insert(key, image.clone());
    });
    image
}

fn look(seed: i32, width: u32, height: u32) -> Sketch {
    let (scene, time, shift, colors) = LOOKS[seed.unsigned_abs() as usize % LOOKS.len()];
    sketch(scene, width as usize, height as usize, time + seed as f32 * 1.3, shift, &ramp(colors))
}

/// Foto de quem não pôs uma: círculo para pessoas, quadrado macio para servidores. Um pouco escura, para a letra aparecer.
pub fn portrait(seed: i32, size: f32, round: bool) -> Image {
    ready(round as u8, seed, size, size, |width, height| {
        let from = look(seed, width, height);
        let side = width as f32;
        let radius = if round { side / 2.0 } else { side * 0.3 };
        drawn(width, height, |at, x, y| cut(from.pixels[at].map(|part| f32::from(part) * 0.82), (0.5 - outside(x, y, side, side, radius)).clamp(0.0, 1.0)))
    })
}

/// Capa do servidor ou do perfil, escura em cima, onde fica o nome. `radius` arredonda os cantos de cima; `both` diz se são os dois.
pub fn cover(seed: i32, width: f32, height: f32, radius: f32, both: bool) -> Image {
    ready(2 + both as u8, seed, width, height, |width, height| {
        // A dobra da seda é larga: metade dos pontos basta.
        let from = look(seed, (width / 2).max(2), (height / 2).max(2));
        let wide = stretch(&from, width, height, true);
        let (across, down) = (width as f32, height as f32);
        drawn(width, height, |at, x, y| {
            let pixel = wide.as_slice()[at];
            let dark = if both { 1.0 } else { hood(y, down) };
            cut([pixel.r, pixel.g, pixel.b].map(|part| f32::from(part) * dark), top(x, y, across, down, radius, both))
        })
    })
}

/// Sombra no alto da capa, para o nome do servidor aparecer sobre qualquer imagem.
fn hood(y: f32, down: f32) -> f32 {
    1.0 - 0.62 * (1.0 - y / (down * 0.58)).max(0.0)
}

/// Capa só com os cantos de cima redondos, ou só o da esquerda.
fn top(x: f32, y: f32, across: f32, down: f32, radius: f32, both: bool) -> f32 {
    let beside = if both || x < across / 2.0 { outside(x, y, across, down + radius * 2.0, radius) } else { -1.0 };
    (0.5 - beside).clamp(0.0, 1.0)
}

/// Corta no meio e reduz até cobrir o espaço todo.
fn fill(from: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let share = (from.width() as f32 / width as f32).min(from.height() as f32 / height as f32);
    let (across, down) = ((width as f32 * share) as u32, (height as f32 * share) as u32);
    let (across, down) = (across.clamp(1, from.width()), down.clamp(1, from.height()));
    let middle = crop_imm(from, (from.width() - across) / 2, (from.height() - down) / 2, across, down);
    resize(&*middle, width, height, FilterType::Triangle)
}

fn framed(from: &RgbaImage, width: u32, height: u32, paint: impl Fn(f32, f32) -> (f32, f32)) -> Image {
    let picture = fill(from, width, height);
    drawn(width, height, |at, x, y| {
        let [r, g, b, alpha] = picture.as_raw()[at * 4..at * 4 + 4].try_into().unwrap_or_default();
        let (light, cover) = paint(x, y);
        cut([r, g, b].map(|part: u8| f32::from(part) * light), cover * f32::from(alpha) / 255.0)
    })
}

/// Foto escolhida, com os mesmos cantos da arte que ela substitui.
pub fn photo(from: &RgbaImage, width: u32, height: u32, radius: f32) -> Image {
    framed(from, width, height, |x, y| (1.0, (0.5 - outside(x, y, width as f32, height as f32, radius)).clamp(0.0, 1.0)))
}

/// Imagem inteira, sem cortar, no meio de um quadrado transparente.
pub fn sticker(from: &RgbaImage, side: u32) -> Image {
    let share = side as f32 / from.width().max(from.height()) as f32;
    let fit = |size: u32| ((size as f32 * share).round() as u32).clamp(1, side);
    let small = resize(from, fit(from.width()), fit(from.height()), FilterType::Triangle);
    let (left, top) = ((side - small.width()) / 2, (side - small.height()) / 2);
    drawn(side, side, |at, _, _| {
        let (x, y) = ((at as u32 % side).wrapping_sub(left), (at as u32 / side).wrapping_sub(top));
        if x >= small.width() || y >= small.height() {
            return Rgba8Pixel::default();
        }
        let [r, g, b, alpha] = small.get_pixel(x, y).0;
        cut([r, g, b].map(f32::from), f32::from(alpha) / 255.0)
    })
}

pub fn photo_cover(from: &RgbaImage, width: u32, height: u32, radius: f32) -> Image {
    let (across, down) = (width as f32, height as f32);
    framed(from, width, height, |x, y| (hood(y, down), top(x, y, across, down, radius, false)))
}

/// Bola vermelha com o número de novidades, para o ícone. Passou de nove, "9+".
pub fn badge(count: usize, side: u32) -> RgbaImage {
    // Cinco linhas de três pontos para cada sinal.
    const SIGNS: [[u8; 5]; 11] = [
        [7, 5, 5, 5, 7], [2, 6, 2, 2, 7], [7, 1, 7, 4, 7], [7, 1, 7, 1, 7], [5, 5, 7, 1, 1], [7, 4, 7, 1, 7],
        [7, 4, 7, 5, 7], [7, 1, 1, 1, 1], [7, 5, 7, 5, 7], [7, 5, 7, 1, 7], [0, 2, 7, 2, 0],
    ];
    let signs: &[usize] = if count > 9 { &[9, 10] } else { &[count] };
    let dot = if signs.len() > 1 { side / 10 } else { side / 7 }.max(1);
    let (wide, tall) = ((signs.len() as u32 * 4 - 1) * dot, 5 * dot);
    let (left, top) = ((side - wide) / 2, (side - tall) / 2);
    RgbaImage::from_fn(side, side, |x, y| {
        let far = (x as f32 + 0.5 - side as f32 / 2.0).hypot(y as f32 + 0.5 - side as f32 / 2.0);
        let cover = (side as f32 / 2.0 - far + 0.5).clamp(0.0, 1.0);
        let (column, row) = (x.wrapping_sub(left) / dot, y.wrapping_sub(top) / dot);
        let sign = signs.get(column as usize / 4).filter(|_| x >= left && y >= top && row < 5 && column % 4 < 3);
        let lit = sign.is_some_and(|sign| SIGNS[*sign][row as usize] >> (2 - column % 4) & 1 == 1);
        if lit { image::Rgba([255; 4]) } else { image::Rgba([0xd2, 0x2d, 0x39, (cover * 255.0) as u8]) }
    })
}

/// Um fundo parado, do tamanho pedido.
pub fn still(scene: usize, width: u32, height: u32, time: f32) -> SharedPixelBuffer<Rgb8Pixel> {
    let scene = scene.min(SCENES.len() - 1);
    let small = if scene == DOTS { width.div_ceil(3) } else if scene == THREADS { width } else { WIDTHS[scene].min(width) }.max(2);
    let tall = (small as f32 * height as f32 / width as f32).round().max(2.0) as usize;
    stretch(&sketch(scene, small as usize, tall, time, 0.0, &ramp(COLORS[scene])), width, height, scene != DOTS)
}

/// Capa do cartão de alguém, com os dois cantos de cima redondos.
pub fn photo_banner(from: &RgbaImage, width: u32, height: u32, radius: f32) -> Image {
    let (across, down) = (width as f32, height as f32);
    framed(from, width, height, |x, y| (1.0, top(x, y, across, down, radius, true)))
}

/// Fundo do app: a imagem cobre a janela toda, mais escura, para o texto aparecer. `dim` vai de 0 a 90.
pub fn wallpaper(from: &RgbaImage, width: u32, height: u32, dim: i32, soft: bool) -> Image {
    // Borrada, ela pode ser calculada pequena e depois esticada.
    let share = if soft { 12 } else { 1 };
    let picture = fill(from, width.div_ceil(share).max(2), height.div_ceil(share).max(2));
    let keep = 1.0 - dim.clamp(0, 90) as f32 / 100.0;
    let calm = |pixel: &image::Rgba<u8>| {
        let [r, g, b, _] = pixel.0.map(f32::from);
        let light = r * 0.3 + g * 0.59 + b * 0.11;
        // Uma foto muito clara apagaria as letras brancas.
        let keep = keep * if light > 150.0 { 150.0 / light } else { 1.0 };
        [r, g, b].map(|part| (part * keep) as u8)
    };
    let small = Sketch { width: picture.width() as usize, height: picture.height() as usize, pixels: picture.pixels().map(calm).collect() };
    if soft {
        return Image::from_rgb8(stretch(&small, width, height, true));
    }
    let bytes: Vec<u8> = small.pixels.into_iter().flatten().collect();
    Image::from_rgb8(SharedPixelBuffer::clone_from_slice(&bytes, width, height))
}

/// Miniatura de um fundo, para escolher.
pub fn thumb(scene: i32, width: f32, height: f32, radius: f32) -> Image {
    ready(4, scene, width, height, |width, height| {
        let scene = (scene.max(0) as usize).min(SCENES.len() - 1);
        let wide = if scene == THREADS { width as usize * 2 } else { width as usize };
        let from = sketch(scene, wide, wide * height as usize / width as usize, 12.0, 0.0, &ramp(COLORS[scene]));
        let picture = stretch(&from, width, height, scene != DOTS);
        drawn(width, height, |at, x, y| {
            let pixel = picture.as_slice()[at];
            cut([pixel.r, pixel.g, pixel.b].map(f32::from), (0.5 - outside(x, y, width as f32, height as f32, radius)).clamp(0.0, 1.0))
        })
    })
}

/// Cartão da entrada: a moldura acende perto do mouse. Medidas em pontos da tela.
pub fn card(scene: usize, shape: &GlassShape, mouse: (f32, f32)) -> Image {
    let GlassShape { width, height, scale, .. } = *shape;
    const FILL: [f32; 3] = [20.0, 20.0, 23.0];
    let glow = parts(GLOWS[scene.min(GLOWS.len() - 1)]);
    if let Some(card) = glass::card(shape, mouse, glow) {
        return card;
    }
    let side = |size: f32| (size.round() as u32).clamp(1, 4096);
    drawn(side(width), side(height), |_, x, y| {
        let out = outside(x, y, width, height, 24.0 * scale);
        if out < -2.5 * scale {
            return cut(FILL, 1.0);
        }
        let far = (x - mouse.0).hypot(y - mouse.1) / (260.0 * scale);
        let rest = [47.0, 47.0, 51.0];
        let edge = if far < 0.35 { mix([255.0; 3], glow, far / 0.35) } else { mix(glow, rest, ((far - 0.35) / 0.4).min(1.0)) };
        let inside = (-out - 1.5 * scale + 0.5).clamp(0.0, 1.0);
        cut(mix(edge, FILL, inside), (0.5 - out).clamp(0.0, 1.0))
    })
}

pub fn tint(person: i32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | TINTS[person.unsigned_abs() as usize % TINTS.len()])
}

/// Um fio da moldura elétrica de quem fala, em volta de um retângulo. O desenho sobra 14 pontos para cada lado.
pub fn spark(width: f32, height: f32, strand: i32, beat: i32) -> String {
    const ROOM: f32 = 14.0;
    let (across, down) = (width - ROOM * 2.0, height - ROOM * 2.0);
    if across < 8.0 || down < 8.0 {
        return String::new();
    }
    let round = 2.0 * (across + down);
    let count = (round / 7.0) as usize;
    let (time, strand) = (beat as f32 / 30.0, strand as f32);
    // A força sobe e desce como uma fala.
    let force = 0.35 + 1.7 * ((time * 7.1).sin() * 0.6 + (time * 11.7).sin() * 0.4).abs();
    let mut path = String::with_capacity(count * 14);
    for step in 0..count {
        let at = step as f32 * round / count as f32;
        let (x, y, right, below) = if at < across {
            (at, 0.0, 0.0, -1.0)
        } else if at < across + down {
            (across, at - across, 1.0, 0.0)
        } else if at < across * 2.0 + down {
            (across * 2.0 + down - at, down, 0.0, 1.0)
        } else {
            (0.0, round - at, -1.0, 0.0)
        };
        let step = step as f32;
        let wave = (step * 0.9 + time * (9.0 + strand * 2.0) + strand * 2.0).sin() + (step * 2.3 - time * (13.0 - strand) + strand).sin()
            + (step * 0.31 + time * 5.0 + strand * 4.0).sin();
        let off = wave * force;
        let _ = write!(path, "{} {:.1} {:.1} ", if step == 0.0 { 'M' } else { 'L' }, x + ROOM + right * off, y + ROOM + below * off);
    }
    path.push('Z');
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fast_sine_stays_close_to_the_real_one() {
        for step in -4000..4000 {
            let x = step as f32 * 0.013;
            assert!((sine(x) - x.sin()).abs() < 0.002 && (cosine(x) - x.cos()).abs() < 0.002, "{x}");
        }
    }

    fn backdrop(scene: usize, width: u32, height: u32, time: f32) -> SharedPixelBuffer<Rgb8Pixel> {
        paint(Order { scene, width, height, scale: 1.0, time, frost: true }).frame
    }

    #[test]
    fn the_painter_delivers_what_was_asked_and_only_once() {
        let order = |time: f32| Order { scene: SILK, width: 64, height: 40, scale: 1.0, time, frost: false };
        let mut painter = Painter::start();
        assert!(painter.take().is_none());
        for step in 0..6 {
            painter.ask(order(step as f32));
            let drawing = painter.take().unwrap();
            assert!(drawing.order == order(step as f32) && drawing.frost.is_none() && drawing.frame.width() == 64);
        }
        assert!(painter.take().is_none());
    }

    #[test]
    fn every_backdrop_moves_and_fills_the_window_quickly() {
        for (scene, name) in SCENES.iter().enumerate() {
            let start = std::time::Instant::now();
            let first = backdrop(scene, 1440, 900, 20.0);
            let spent = start.elapsed();
            let later = backdrop(scene, 1440, 900, 24.0);
            println!("fundo {name}: {:.1} ms", spent.as_secs_f32() * 1000.0);
            assert_eq!((first.width(), first.height()), (1440, 900));
            assert!(first.as_bytes() != later.as_bytes(), "{name} ficou parado");
            assert!(first.as_slice().iter().any(|pixel| pixel.r > 90 || pixel.b > 90), "{name} saiu escuro");
        }
    }

    #[test]
    fn the_white_logo_shows_over_the_liquid_backdrops() {
        for scene in [ETHER, CHROME] {
            for time in 0..12 {
                let picture = backdrop(scene, 1100, 720, 20.0 + time as f32 * 5.0);
                // Onde ficam as letras da marca.
                let lights = (140..210).step_by(7).flat_map(|y| (345..765).step_by(7).map(move |x| y * 1100 + x)).map(|at| picture.as_slice()[at]);
                let brightest = lights.map(|pixel| f32::from(pixel.r) * 0.3 + f32::from(pixel.g) * 0.59 + f32::from(pixel.b) * 0.11).fold(0.0, f32::max);
                assert!(brightest < 150.0, "{}: {brightest}", SCENES[scene]);
            }
        }
    }

    #[test]
    fn a_chosen_photo_is_cut_in_the_middle() {
        // Faixas verticais: vermelha, verde no meio e azul.
        let wide = RgbaImage::from_fn(90, 30, |x, _| image::Rgba([[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]][x as usize / 30]));
        let face = photo(&wide, 20, 20, 10.0).to_rgba8_premultiplied().unwrap();
        assert_eq!((face.as_slice()[0].a, face.as_slice()[210]), (0, Rgba8Pixel { r: 0, g: 255, b: 0, a: 255 }));
        let cover = photo_cover(&wide, 60, 40, 8.0).to_rgba8_premultiplied().unwrap();
        // O emoji não perde as pontas: sobra vazio em cima e embaixo.
        let small = sticker(&wide, 30).to_rgba8_premultiplied().unwrap();
        assert_eq!((small.as_slice()[0].a, small.as_slice()[15 * 30].r, small.as_slice()[15 * 30 + 29].b), (0, 255, 255));
        // O alto é mais escuro, e só o canto da esquerda é redondo.
        assert!(cover.as_slice()[0].a == 0 && cover.as_slice()[59].a == 255);
        assert!(cover.as_slice()[30].g < cover.as_slice()[60 * 39 + 30].g);
    }

    #[test]
    fn the_badge_shows_the_number_inside_a_ball() {
        let lit = |count: usize| badge(count, 32).pixels().filter(|pixel| pixel.0 == [255; 4]).count();
        // Pontos acesos no 1 e no 9+, cada um com 4 ou 3 de lado.
        assert_eq!((lit(1), lit(12), lit(12)), (8 * 16, (12 + 5) * 9, lit(400)));
        let ball = badge(3, 20);
        assert_eq!((ball.get_pixel(0, 0).0[3], ball.get_pixel(2, 10).0), (0, [0xd2, 0x2d, 0x39, 255]));
    }

    #[test]
    fn portraits_repeat_and_have_clear_corners() {
        let picture = |seed: i32, round: bool| portrait(seed, 40.0, round).to_rgba8_premultiplied().unwrap();
        assert_eq!(picture(3, true).as_bytes(), picture(3, true).as_bytes());
        assert_ne!(picture(3, true).as_bytes(), picture(4, true).as_bytes());
        for round in [true, false] {
            let pixels = picture(7, round);
            assert_eq!((pixels.as_slice()[0].a, pixels.as_slice()[20 * 40 + 20].a), (0, 255));
        }
    }

    #[test]
    fn the_spark_stays_near_the_frame_and_the_dots_light_in_order() {
        let numbers: Vec<f32> = spark(228.0, 140.0, 1, 7).split_whitespace().filter_map(|word| word.parse().ok()).collect();
        assert!(numbers.len() > 100 && numbers.iter().all(|number| (0.0..=228.0).contains(number)));
        assert_eq!(spark(10.0, 10.0, 0, 0), "");
        let mut order: Vec<u32> = (0..64).map(|at| (bayer(at & 7, at >> 3) * 64.0) as u32).collect();
        order.sort_unstable();
        assert!(order.into_iter().eq(0..64));
    }
}
