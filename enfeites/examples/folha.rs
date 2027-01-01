//! Folhas com todos os enfeites, em dois instantes, e quanto cada tipo custa. Só para conferência: `cargo run --example folha <pasta>`.

use std::time::Instant;

use enfeites::{Kind, THEMES, code, draw};

fn main() {
    let folder = std::env::args().nth(1).expect("diga a pasta");
    for (kind, size, room, across, rows) in [(Kind::Photo, (118, 118), 20.0, 13, 8), (Kind::Plate, (300, 48), 8.0, 5, 20), (Kind::Effect, (200, 280), 10.0, 8, 4), (Kind::Frame, (230, 290), 26.0, 7, 4)] {
        let all: Vec<(usize, i32)> = if kind == Kind::Photo { THEMES.iter().enumerate().flat_map(|(at, theme)| (0..theme.tones.len() as i32).map(move |color| (at, color))).collect() } else { (0..THEMES.len()).map(|at| (at, at as i32 % THEMES[at].tones.len() as i32)).collect() };
        let mut slow = (0.0, "");
        let mut sum = 0.0;
        for (page, some) in all.chunks(across * rows).enumerate() {
            let (wide, tall) = (size.0 as usize * across, size.1 as usize * rows);
            let mut sheet = vec![[38u8, 42, 52]; wide * tall];
            for (at, (theme, color)) in some.iter().enumerate() {
                let mut pixels = vec![0; (size.0 * size.1 * 4) as usize];
                let start = Instant::now();
                draw(kind, code(*theme, *color), [255, 45, 149], size, room, 1.3 + page as f32, &mut pixels);
                let spent = start.elapsed().as_secs_f32() * 1000.0;
                sum += spent;
                if spent > slow.0 {
                    slow = (spent, THEMES[*theme].name);
                }
                let (left, top) = (at % across * size.0 as usize, at / across * size.1 as usize);
                for (place, pixel) in pixels.chunks_exact(4).enumerate() {
                    let under = &mut sheet[(top + place / size.0 as usize) * wide + left + place % size.0 as usize];
                    *under = std::array::from_fn(|part| (u32::from(pixel[part]) + u32::from(under[part]) * (255 - u32::from(pixel[3])) / 255).min(255) as u8);
                }
            }
            let file = std::fs::File::create(format!("{folder}/{kind:?}-{page}.png")).unwrap();
            let mut encoder = png::Encoder::new(file, wide as u32, tall as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.write_header().unwrap().write_image_data(sheet.as_flattened()).unwrap();
        }
        println!("{kind:?}: {} itens, média de {:.2} ms, o mais pesado {:.2} ms ({})", all.len(), sum / all.len() as f32, slow.0, slow.1);
    }
}
