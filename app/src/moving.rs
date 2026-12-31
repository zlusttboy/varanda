//! GIFs em movimento. Cada quadro é aberto na hora de aparecer: guardar todos ocuparia dezenas de MB.

use std::io::Cursor;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, Delay, ImageDecoder};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use tokio::sync::mpsc::Sender;

use crate::files;

pub type Frame = SharedPixelBuffer<Rgba8Pixel>;

/// Tempo do quadro na tela. Muitos GIFs dizem "zero" ou quase; os navegadores contam 100 ms, e aqui também.
fn pause(delay: Delay) -> Duration {
    let time = Duration::from(delay);
    if time <= Duration::from_millis(10) { Duration::from_millis(100) } else { time }
}

/// Uma volta do GIF. Devolve quantos quadros mostrou, ou nada se ninguém mais quer ver.
fn round(data: &[u8], room: (u32, u32), out: &Sender<Frame>) -> Option<usize> {
    let mut decoder = GifDecoder::new(Cursor::new(data)).ok()?;
    decoder.set_limits(files::limits()).ok()?;
    let mut shown = 0;
    for frame in decoder.into_frames() {
        let start = Instant::now();
        let Ok(frame) = frame else { break };
        let time = pause(frame.delay());
        out.blocking_send(files::fit(frame.into_buffer().into(), room)).ok()?;
        shown += 1;
        thread::sleep(time.saturating_sub(start.elapsed()));
    }
    Some(shown)
}

/// Entrega os quadros no tempo certo, em volta, até ninguém mais receber. Uma imagem parada vem uma vez só.
pub fn play(data: Arc<Vec<u8>>, room: (u32, u32), out: Sender<Frame>) {
    thread::spawn(move || while round(&data, room, &out).is_some_and(|shown| shown > 1) {});
}

#[cfg(test)]
pub mod tests {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Frame, Rgba, RgbaImage};
    use tokio::sync::mpsc::channel;

    use super::*;

    /// Um GIF de cores lisas, uma por quadro.
    pub fn gif(width: u32, height: u32, colors: &[[u8; 3]]) -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = GifEncoder::new(&mut data);
        encoder.set_repeat(Repeat::Infinite).unwrap();
        for [r, g, b] in colors {
            let picture = RgbaImage::from_pixel(width, height, Rgba([*r, *g, *b, 255]));
            encoder.encode_frame(Frame::from_parts(picture, 0, 0, Delay::from_numer_denom_ms(30, 1))).unwrap();
        }
        drop(encoder);
        data
    }

    #[test]
    fn a_gif_goes_around_shrinks_and_stops_when_nobody_looks() {
        let data = Arc::new(gif(200, 100, &[[250, 0, 0], [0, 0, 250]]));
        assert!(files::moves(&data) && !files::moves(b"\x89PNG"));
        let (out, mut frames) = channel(1);
        play(data.clone(), (50, 50), out);
        let reds: Vec<bool> = (0..4).map(|_| {
            let frame = frames.blocking_recv().unwrap();
            assert_eq!((frame.width(), frame.height()), (50, 25));
            frame.as_slice()[0].r > 200
        }).collect();
        assert_eq!(reds, [true, false, true, false]);
        drop(frames);
        // O arquivo volta a ser só deste teste quando a linha de execução termina.
        let start = Instant::now();
        while Arc::strong_count(&data) > 1 {
            assert!(start.elapsed() < Duration::from_secs(5), "continuou tocando");
            thread::sleep(Duration::from_millis(5));
        }

        let (out, mut frames) = channel(1);
        play(Arc::new(gif(20, 20, &[[9, 9, 9]])), (50, 50), out);
        assert!(frames.blocking_recv().is_some() && frames.blocking_recv().is_none());
    }

    #[test]
    fn a_frame_without_time_waits_like_in_a_browser() {
        assert_eq!(pause(Delay::from_numer_denom_ms(0, 1)), Duration::from_millis(100));
        assert_eq!(pause(Delay::from_numer_denom_ms(40, 1)), Duration::from_millis(40));
    }
}
