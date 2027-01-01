//! Vidro fosco e líquido, calculados aqui, sem placa de vídeo. O vidro mostra, borrado, o que estava atrás na hora em que abriu.

use std::cell::{Cell, RefCell};

use rayon::prelude::*;
use slint::{Color, Image, Rgba8Pixel, SharedPixelBuffer};

use crate::art::{Sketch, cut, drawn, drawn_together, mix, outside, stretch};
use crate::{DropShape, GlassShape};

/// Lado maior da cópia pequena do que está atrás.
const SMALL: usize = 320;
/// Largura da borda que dobra a imagem, em pontos do desenho.
const EDGE: f32 = 18.0;
/// Quanto a cor do vidro cobre o que está atrás. Menos que isto, o texto perde contraste.
const TINT: f32 = 0.74;
/// Claridade máxima do que se vê através dele, pelo mesmo motivo.
const BRIGHTEST: f32 = 120.0;

/// O que está atrás do vidro, pequeno e borrado. `scale` é quantos pontos da tela cabem em um dele.
pub struct Frost {
    sketch: Sketch,
    scale: f32,
}

/// Mistura cada ponto com os vizinhos, para os lados e depois para cima e para baixo.
fn blur(sketch: &mut Sketch, reach: usize) {
    let (width, height) = (sketch.width, sketch.height);
    for (count, length, step, jump) in [(height, width, 1, width), (width, height, width, 1)] {
        let mut line = vec![[0u8; 3]; length];
        for row in 0..count {
            let start = row * jump;
            line.iter_mut().enumerate().for_each(|(at, pixel)| *pixel = sketch.pixels[start + at * step]);
            // A soma anda junto: entra um ponto na frente e sai um atrás.
            let (mut sum, mut count) = ([0u32; 3], 0u32);
            for pixel in &line[..reach.min(length)] {
                sum = std::array::from_fn(|part| sum[part] + u32::from(pixel[part]));
                count += 1;
            }
            for at in 0..length {
                if let Some(next) = line.get(at + reach) {
                    sum = std::array::from_fn(|part| sum[part] + u32::from(next[part]));
                    count += 1;
                }
                if at > reach {
                    sum = std::array::from_fn(|part| sum[part] - u32::from(line[at - reach - 1][part]));
                    count -= 1;
                }
                sketch.pixels[start + at * step] = sum.map(|part| (part / count) as u8);
            }
        }
    }
}

impl Frost {
    pub fn of(picture: &SharedPixelBuffer<Rgba8Pixel>) -> Frost {
        let (wide, tall) = (picture.width() as usize, picture.height() as usize);
        let step = wide.max(tall).div_ceil(SMALL).max(1);
        let (width, height) = (wide.div_ceil(step).max(1), tall.div_ceil(step).max(1));
        let from = picture.as_slice();
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let (mut sum, mut count) = ([0u32; 3], 0);
                for row in (y * step..((y + 1) * step).min(tall)).step_by(2) {
                    for pixel in from[row * wide + x * step..row * wide + ((x + 1) * step).min(wide)].iter().step_by(2) {
                        sum = [sum[0] + u32::from(pixel.r), sum[1] + u32::from(pixel.g), sum[2] + u32::from(pixel.b)];
                        count += 1;
                    }
                }
                pixels.push(sum.map(|part| (part / count.max(1)) as u8));
            }
        }
        let mut sketch = Sketch { width, height, pixels };
        // Duas passadas parecem um foco suave; uma só deixa quadrados.
        (0..2).for_each(|_| blur(&mut sketch, 3));
        Frost { sketch, scale: step as f32 }
    }

    /// Do fundo da entrada, que já nasce pequeno. `width` é a largura da janela.
    pub fn under(sketch: &Sketch, width: u32) -> Frost {
        // Os fundos mais finos encolhem antes: borrar neles custaria caro a cada quadro.
        let step = sketch.width.div_ceil(200).max(1);
        let (wide, tall) = ((sketch.width / step).max(1), (sketch.height / step).max(1));
        let pixels = (0..wide * tall).map(|at| sketch.pixels[(at / wide) * step * sketch.width + (at % wide) * step]).collect();
        let mut small = Sketch { width: wide, height: tall, pixels };
        blur(&mut small, 3);
        Frost { sketch: small, scale: width as f32 / wide as f32 }
    }

    /// Cor em um ponto da janela.
    fn at(&self, x: f32, y: f32) -> [f32; 3] {
        let Sketch { width, height, pixels } = &self.sketch;
        let place = |at: f32, count: usize| {
            let spot = (at / self.scale - 0.5).clamp(0.0, (count - 1) as f32);
            (spot as usize, (spot as usize + 1).min(count - 1), spot.fract())
        };
        let ((left, right, across), (top, bottom, down)) = (place(x, *width), place(y, *height));
        let pixel = |x: usize, y: usize| pixels[y * width + x].map(f32::from);
        mix(mix(pixel(left, top), pixel(right, top), across), mix(pixel(left, bottom), pixel(right, bottom), across), down)
    }

    /// A parte da janela atrás de um painel, borrada e escurecida.
    fn veil(&self, shape: &GlassShape) -> Image {
        let side = |size: f32| ((size / self.scale) as usize).clamp(2, SMALL);
        let (width, height) = (side(shape.width), side(shape.height));
        let pixels = (0..width * height).map(|at| {
            let (x, y) = ((at % width) as f32 + 0.5, (at / width) as f32 + 0.5);
            self.at(shape.x + x * shape.width / width as f32, shape.y + y * shape.height / height as f32).map(|part| (part * 0.45) as u8)
        });
        let size = |size: f32| (size.round() as u32).clamp(1, 8192);
        Image::from_rgb8(stretch(&Sketch { width, height, pixels: pixels.collect() }, size(shape.width), size(shape.height), true))
    }

    /// O que se vê em um ponto do vidro: a borda dobra a imagem, o meio só a borra, e a luz bate em cima e embaixo.
    /// `x` e `y` são dentro do vidro, e `out`, a distância até a borda, negativa por dentro.
    fn seen(&self, shape: &GlassShape, x: f32, y: f32, out: f32, tint: [f32; 3]) -> [f32; 3] {
        let edge = EDGE * shape.scale;
        let curve = (1.0 + out / edge).clamp(0.0, 1.0);
        let (mut far, mut lit) = ((0.0, 0.0), 0.0);
        if curve > 0.0 {
            // Para que lado a borda está olhando.
            let slope = |dx: f32, dy: f32| outside(x + dx, y + dy, shape.width, shape.height, shape.radius) - out;
            let (across, down) = (slope(1.0, 0.0), slope(0.0, 1.0));
            let bend = curve * curve * edge * 1.4;
            far = (across * bend, down * bend);
            let rim = (1.0 + out / (1.6 * shape.scale)).clamp(0.0, 1.0);
            lit = down.abs() * (rim * 0.34 + curve * curve * 0.05) + rim * 0.10;
        }
        let behind = self.at(shape.x + x + far.0, shape.y + y + far.1);
        let light = behind[0] * 0.3 + behind[1] * 0.59 + behind[2] * 0.11;
        let calm = if light > BRIGHTEST { BRIGHTEST / light } else { 1.0 };
        // Um pouco mais de cor, senão o borrado fica cinza.
        let vivid = behind.map(|part| ((light + (part - light) * 1.35) * calm).clamp(0.0, 255.0));
        mix(mix(vivid, tint, TINT), [255.0; 3], lit)
    }
}

thread_local! {
    static FROST: RefCell<Option<Frost>> = const { RefCell::new(None) };
    static ON: Cell<bool> = const { Cell::new(true) };
}

/// Troca o que está atrás do vidro.
pub fn freeze(frost: Frost) {
    FROST.set(Some(frost));
}

pub fn turn(on: bool) {
    ON.set(on);
}

fn cover(out: f32) -> f32 {
    (0.5 - out).clamp(0.0, 1.0)
}

fn side(size: f32) -> u32 {
    (size.round() as u32).clamp(1, 4096)
}

/// Um painel de vidro. Vazio com o vidro desligado: quem usa mostra a cor lisa.
pub fn pane(shape: &GlassShape) -> Image {
    FROST.with_borrow(|frost| {
        let Some(frost) = frost.as_ref().filter(|_| ON.get()) else { return Image::default() };
        if shape.whole {
            return frost.veil(shape);
        }
        let tint = [shape.tint.red(), shape.tint.green(), shape.tint.blue()].map(f32::from);
        drawn_together(side(shape.width), side(shape.height), |x, y| {
            let out = outside(x, y, shape.width, shape.height, shape.radius);
            if out > 1.0 { Rgba8Pixel::default() } else { cut(frost.seen(shape, x, y, out, tint), cover(out)) }
        })
    })
}

/// O cartão da entrada: vidro sobre o fundo que se mexe, com a moldura acesa perto do mouse.
pub fn card(shape: &GlassShape, mouse: (f32, f32), glow: [f32; 3]) -> Option<Image> {
    const FILL: [f32; 3] = [16.0, 16.0, 19.0];
    FROST.with_borrow(|frost| {
        let frost = frost.as_ref().filter(|_| ON.get())?;
        Some(drawn_together(side(shape.width), side(shape.height), |x, y| {
            let out = outside(x, y, shape.width, shape.height, shape.radius);
            if out > 1.0 {
                return Rgba8Pixel::default();
            }
            let mut color = frost.seen(shape, x, y, out, FILL);
            let rim = (1.0 + out / (1.8 * shape.scale)).clamp(0.0, 1.0);
            if rim > 0.0 {
                let far = (x - mouse.0).hypot(y - mouse.1) / (260.0 * shape.scale);
                color = mix(color, mix([255.0; 3], glow, (far * 2.0).min(1.0)), rim * (1.0 - far).max(0.0));
            }
            cut(color, cover(out))
        }))
    })
}

/// União de duas formas que se grudam como gotas quando chegam perto.
fn melt(a: f32, b: f32, reach: f32) -> f32 {
    let near = (0.5 + 0.5 * (b - a) / reach).clamp(0.0, 1.0);
    b + (a - b) * near - reach * near * (1.0 - near)
}

/// A marca que escorre de um lugar para outro: a antiga esvazia, uma gota atravessa e a nova enche.
pub fn flow(shape: &DropShape) -> Image {
    let turn = shape.turn.clamp(0.0, 1.0);
    let (width, height) = (shape.width, shape.height);
    let thin = width.min(height);
    let blob = |x: f32, y: f32, left: f32, top: f32, full: f32| {
        // Quase vazia, ela some de vez.
        if full < 0.02 {
            return 1e6;
        }
        let (wide, tall) = (width * full, height * full.sqrt());
        outside(x - left - (width - wide) / 2.0, y - top - (height - tall) / 2.0, wide, tall, shape.radius.max(thin * (1.0 - full) * 0.5).min(wide.min(tall) / 2.0))
    };
    let ease = |from: f32, to: f32| {
        let at = ((turn - from) / (to - from)).clamp(0.0, 1.0);
        at * at * (3.0 - 2.0 * at)
    };
    let (old, new, run) = (1.0 - ease(0.0, 0.7), ease(0.25, 1.0), ease(0.05, 0.85));
    let drop = thin * 0.42 * (run * std::f32::consts::PI).sin();
    let middle = (shape.from_x + (shape.to_x - shape.from_x) * run + width / 2.0, shape.from_y + (shape.to_y - shape.from_y) * run + height / 2.0);
    let reach = thin * 0.55;
    let whole = (shape.from_x.max(shape.to_x) + width, shape.from_y.max(shape.to_y) + height);
    let (ink, strong) = (rgb(shape.color), f32::from(shape.color.alpha()) / 255.0);
    drawn(side(whole.0), side(whole.1), |_, x, y| {
        let ends = melt(blob(x, y, shape.from_x, shape.from_y, old), blob(x, y, shape.to_x, shape.to_y, new), reach);
        let ball = if drop > 0.5 { (x - middle.0).hypot(y - middle.1) - drop } else { 1e6 };
        cut(ink, cover(melt(ends, ball, reach)) * strong)
    })
}

fn rgb(color: Color) -> [f32; 3] {
    [color.red(), color.green(), color.blue()].map(f32::from)
}

/// Líquido que o mouse empurra: cada ponto guarda para onde a imagem foi levada, e aos poucos volta.
pub struct Pool {
    /// Deslocamento e velocidade, em partes da largura.
    moved: Vec<[f32; 2]>,
    speed: Vec<[f32; 2]>,
    /// Como estava no passo anterior: entre um passo e outro, a imagem anda de um para o outro.
    before: Vec<[f32; 2]>,
    /// Instante do último quadro, e o que falta para o próximo passo.
    time: f32,
    wait: f32,
    mouse: Option<(f32, f32)>,
}

/// O líquido anda neste passo, seja qual for a velocidade da tela.
const STEP: f32 = 1.0 / 30.0;

const WIDE: usize = 48;
const TALL: usize = 30;

impl Pool {
    pub fn new() -> Self {
        Pool { moved: vec![[0.0; 2]; WIDE * TALL], speed: vec![[0.0; 2]; WIDE * TALL], before: vec![[0.0; 2]; WIDE * TALL], time: 0.0, wait: 0.0, mouse: None }
    }

    /// O mouse passou por aqui, de 0 a 1 nos dois sentidos.
    pub fn stir(&mut self, x: f32, y: f32) {
        let Some((from_x, from_y)) = self.mouse.replace((x, y)) else { return };
        // Um salto é o mouse entrando por outro lado, não um empurrão.
        let push = [x - from_x, y - from_y].map(|push| if push.abs() > 0.25 { 0.0 } else { push });
        for (at, speed) in self.speed.iter_mut().enumerate() {
            let (dx, dy) = ((at % WIDE) as f32 / (WIDE - 1) as f32 - x, ((at / WIDE) as f32 / (TALL - 1) as f32 - y) * 0.62);
            let near = (-(dx * dx + dy * dy) / 0.012).exp();
            (0..2).for_each(|part| speed[part] = (speed[part] + push[part] * near * 0.9).clamp(-0.12, 0.12));
        }
    }

    /// Um passo: o empurrão se espalha, perde força, e a imagem escorre de volta.
    fn step(&mut self) {
        for field in [&mut self.speed, &mut self.moved] {
            let old = field.clone();
            for y in 1..TALL - 1 {
                for x in 1..WIDE - 1 {
                    let at = y * WIDE + x;
                    field[at] = std::array::from_fn(|part| {
                        let around = old[at - 1][part] + old[at + 1][part] + old[at - WIDE][part] + old[at + WIDE][part];
                        old[at][part] * 0.6 + around * 0.1
                    });
                }
            }
        }
        for (moved, speed) in self.moved.iter_mut().zip(&mut self.speed) {
            for part in 0..2 {
                moved[part] = ((moved[part] + speed[part]) * 0.97).clamp(-0.35, 0.35);
                speed[part] *= 0.9;
            }
        }
    }

    fn calm(&self) -> bool {
        self.moved.iter().chain(&self.before).all(|moved| moved[0].abs() + moved[1].abs() < 0.0005)
    }

    /// Leva a imagem por onde o líquido correu até `time`, em segundos.
    pub fn liquefy(&mut self, sketch: &mut Sketch, time: f32) {
        // Depois de uma pausa, ele continua de onde estava.
        self.wait += (time - self.time).clamp(0.0, 0.2);
        self.time = time;
        while self.wait >= STEP {
            self.before.clone_from(&self.moved);
            self.step();
            self.wait -= STEP;
        }
        if self.calm() {
            return;
        }
        let Sketch { width, height, pixels } = sketch;
        let (width, height) = (*width, *height);
        let old = pixels.clone();
        let ratio = |at: usize, count: usize, cells: usize| {
            let spot = at as f32 / (count - 1).max(1) as f32 * (cells - 1) as f32;
            let first = (spot as usize).min(cells - 2);
            (first, spot - first as f32)
        };
        let columns: Vec<_> = (0..width).map(|x| ratio(x, width, WIDE)).collect();
        let share = self.wait / STEP;
        let now: Vec<[f32; 2]> = self.before.iter().zip(&self.moved).map(|(a, b)| std::array::from_fn(|part| a[part] + (b[part] - a[part]) * share)).collect();
        pixels.par_chunks_exact_mut(width).enumerate().with_min_len(8).for_each(|(y, line)| {
            let (row, down) = ratio(y, height, TALL);
            for (x, pixel) in line.iter_mut().enumerate() {
                let (column, across) = columns[x];
                let at = row * WIDE + column;
                let moved: [f32; 2] = std::array::from_fn(|part| {
                    let line = |at: usize| now[at][part] + (now[at + 1][part] - now[at][part]) * across;
                    line(at) + (line(at + WIDE) - line(at)) * down
                });
                // Entre os pontos, e não no mais perto: senão a imagem andaria aos saltos.
                let from = |at: usize, moved: f32, count: usize| {
                    let spot = (at as f32 - moved * count as f32).clamp(0.0, (count - 1) as f32);
                    (spot as usize, (spot as usize + 1).min(count - 1), spot.fract())
                };
                let ((left, right, across), (top, bottom, down)) = (from(x, moved[0], width), from(y, moved[1], height));
                let near = |x: usize, y: usize| old[y * width + x].map(f32::from);
                let blend = mix(mix(near(left, top), near(right, top), across), mix(near(left, bottom), near(right, bottom), across), down);
                *pixel = blend.map(|part| (part + 0.5) as u8);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(x: f32) -> GlassShape {
        GlassShape { x, y: 100.0, width: 200.0, height: 120.0, radius: 16.0, scale: 1.0, tint: Color::from_rgb_u8(36, 36, 41), whole: false }
    }

    /// Metade esquerda da janela branca, a direita vermelha.
    fn window() -> SharedPixelBuffer<Rgba8Pixel> {
        let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(800, 500);
        for (at, pixel) in picture.make_mut_slice().iter_mut().enumerate() {
            *pixel = if at % 800 < 400 { Rgba8Pixel { r: 255, g: 255, b: 255, a: 255 } } else { Rgba8Pixel { r: 220, g: 20, b: 20, a: 255 } };
        }
        picture
    }

    #[test]
    fn glass_shows_what_is_behind_and_keeps_text_readable() {
        let start = std::time::Instant::now();
        freeze(Frost::of(&window()));
        println!("fosco: {:.1} ms", start.elapsed().as_secs_f32() * 1000.0);
        let middle = |x: f32| pane(&shape(x)).to_rgba8_premultiplied().unwrap().as_slice()[60 * 200 + 100];
        let (white, red) = (middle(50.0), middle(550.0));
        assert!(red.r > red.g + 15 && white.r.abs_diff(white.g) < 4, "{white:?} {red:?}");
        // Atrás tudo branco é o pior caso do texto claro.
        assert!(white.r < 70, "{white:?}");
        let corners = pane(&shape(50.0)).to_rgba8_premultiplied().unwrap();
        assert_eq!((corners.as_slice()[0].a, corners.as_slice()[60 * 200].a > 0), (0, true));
        // O filete de luz em cima brilha mais que o meio.
        assert!(corners.as_slice()[100].r > corners.as_slice()[60 * 200 + 100].r);
        turn(false);
        assert_eq!(pane(&shape(50.0)).size().width, 0);
        turn(true);
    }

    #[test]
    fn the_mark_flows_from_one_place_to_the_other() {
        let mark = |turn: f32| {
            let shape = DropShape { width: 60.0, height: 30.0, from_x: 0.0, from_y: 0.0, to_x: 100.0, to_y: 0.0, radius: 8.0, turn, color: Color::from_rgb_u8(255, 255, 255) };
            let picture = flow(&shape).to_rgba8_premultiplied().unwrap();
            assert_eq!((picture.width(), picture.height()), (160, 30));
            [30, 80, 130].map(|x| picture.as_slice()[15 * 160 + x].a)
        };
        assert_eq!((mark(0.0), mark(1.0)), ([255, 0, 0], [0, 0, 255]));
        assert!(mark(0.45)[1] == 255, "a gota não atravessou: {:?}", mark(0.45));
    }

    #[test]
    fn the_liquid_follows_the_mouse_and_comes_back() {
        let picture = || Sketch { width: 120, height: 80, pixels: (0..120 * 80).map(|at| [(at % 120 * 2) as u8, 0, 0]).collect() };
        let still = picture().pixels;
        let mut pool = Pool::new();
        let mut calm = picture();
        pool.liquefy(&mut calm, 0.1);
        assert!(calm.pixels == still);
        (0..10).for_each(|step| pool.stir(0.3 + step as f32 * 0.03, 0.5));
        let mut stirred = picture();
        pool.liquefy(&mut stirred, 0.2);
        assert!(stirred.pixels != still);
        // Muitos quadros em pouco tempo não fazem o líquido correr mais.
        pool.liquefy(&mut picture(), 0.215);
        let moved = pool.moved.clone();
        (0..50).for_each(|step| pool.liquefy(&mut picture(), 0.215 + step as f32 * 0.0002));
        assert!(pool.moved == moved);
        (1..200).for_each(|step| pool.liquefy(&mut picture(), 0.2 + step as f32 * 0.1));
        assert!(pool.calm());
    }
}
