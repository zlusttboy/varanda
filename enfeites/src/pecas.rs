//! As peças de `pecas.txt`: formas prontas para pintar em qualquer tamanho, giro e cor.

use std::collections::HashMap;
use std::sync::OnceLock;

use tiny_skia::{Path, PathBuilder, Rect, Transform};

pub struct Layer {
    /// Uma de `mldawk`.
    pub ink: u8,
    pub cover: f32,
    /// Largura do traço; sem ela, a forma é cheia.
    pub line: Option<f32>,
    pub path: Path,
}

/// As formas de uma peça, ou nada se o nome não existe.
pub fn piece(name: &str) -> Option<&'static [Layer]> {
    static PIECES: OnceLock<HashMap<&str, Vec<Layer>>> = OnceLock::new();
    PIECES.get_or_init(|| read(include_str!("pecas.txt"))).get(name).map(Vec::as_slice)
}

fn read(text: &'static str) -> HashMap<&'static str, Vec<Layer>> {
    let (mut pieces, mut name) = (HashMap::<_, Vec<Layer>>::new(), "");
    for line in text.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
        match line.split_once(' ') {
            None => name = line,
            Some((how, shape)) => pieces.entry(name).or_default().push(layer(how, shape).unwrap_or_else(|| panic!("peça {name}: {line}"))),
        }
    }
    pieces
}

fn layer(how: &str, shape: &str) -> Option<Layer> {
    let (how, times) = how.split_once('*').unwrap_or((how, "1"));
    let (how, line) = how.split_once('~').map_or((how, None), |(how, line)| (how, line.parse().ok()));
    let (ink, cover) = how.split_at(1);
    let times: u16 = times.parse().ok()?;
    let one = path(shape)?;
    let mut whole = PathBuilder::new();
    for turn in 0..times {
        whole.push_path(&one.clone().transform(Transform::from_rotate(360.0 * f32::from(turn) / f32::from(times)))?);
    }
    Some(Layer { ink: ink.as_bytes()[0], cover: if cover.is_empty() { 1.0 } else { cover.parse().ok()? }, line, path: whole.finish()? })
}

fn path(shape: &str) -> Option<Path> {
    let mut pen = PathBuilder::new();
    let mut words = shape.split(|letter: char| letter.is_whitespace()).filter(|word| !word.is_empty()).peekable();
    while let Some(word) = words.next() {
        let (order, first) = word.split_at(1);
        let mut numbers: Vec<f32> = if first.is_empty() { Vec::new() } else { vec![first.parse().ok()?] };
        while let Some(number) = words.peek().and_then(|word| word.parse().ok()) {
            numbers.push(number);
            words.next();
        }
        match (order, numbers.as_slice()) {
            ("M", &[x, y]) => pen.move_to(x, y),
            ("L", &[x, y]) => pen.line_to(x, y),
            ("Q", &[a, b, x, y]) => pen.quad_to(a, b, x, y),
            ("C", &[a, b, c, d, x, y]) => pen.cubic_to(a, b, c, d, x, y),
            ("O", &[x, y, r]) => pen.push_circle(x, y, r),
            ("E", &[x, y, wide, tall]) => pen.push_oval(Rect::from_ltrb(x - wide, y - tall, x + wide, y + tall)?),
            ("Z", []) => pen.close(),
            _ => return None,
        }
    }
    pen.finish()
}
