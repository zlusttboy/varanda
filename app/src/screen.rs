//! O que dá para mostrar na chamada: telas e janelas abertas.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use livekit::webrtc::native::yuv_helper::argb_to_i420;
use livekit::webrtc::video_frame::{I420Buffer, VideoBuffer};
use livekit::webrtc::desktop_capturer::{CaptureError, CaptureSource, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions, DesktopFrame};

use slint::{Rgba8Pixel, SharedPixelBuffer};
use tokio::sync::mpsc::UnboundedSender;

use crate::call;
use crate::camera::Switch;

/// Janelas da própria Mesinha.
const OURS: [&str; 3] = ["Mesinha", "Mesinha, fundo", "Mesinha, por cima do jogo"];
/// Espaço da miniatura de cada tela ou janela, e o descanso entre uma volta e outra.
const SMALL: (u32, u32) = (480, 270);
const REST: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub window: bool,
    pub id: u64,
    pub name: String,
}

fn capturer(window: bool) -> Option<DesktopCapturer> {
    let kind = if window { DesktopCaptureSourceType::Window } else { DesktopCaptureSourceType::Screen };
    let mut options = DesktopCapturerOptions::new(kind);
    options.set_include_cursor(true);
    DesktopCapturer::new(options)
}

/// Telas primeiro, depois as janelas que têm nome.
pub fn sources() -> Vec<Source> {
    let list = |window: bool| -> Vec<CaptureSource> { capturer(window).map(|capturer| capturer.get_source_list()).unwrap_or_default() };
    // Em outra linha de execução, para não mudar como a janela fala com o Windows.
    let work = move || {
        let screens = list(false);
        let single = screens.len() == 1;
        let screens = screens.into_iter().enumerate().map(|(index, source)| Source {
            window: false,
            id: source.id(),
            name: if single { "Tela inteira".into() } else { format!("Tela {}", index + 1) },
        });
        let windows = list(true).into_iter().filter(|source| !source.title().trim().is_empty() && !OURS.contains(&source.title().as_str()));
        screens.chain(windows.map(|source| Source { window: true, id: source.id(), name: source.title() })).collect()
    };
    thread::spawn(work).join().unwrap_or_default()
}

/// Passa a imagem capturada para `whole`, que cresce ou encolhe com ela. Devolve se havia imagem.
pub fn planes(shot: &DesktopFrame, whole: &mut I420Buffer) -> bool {
    let (width, height) = (shot.width() as u32, shot.height() as u32);
    if width < 2 || height < 2 {
        return false;
    }
    if (whole.width(), whole.height()) != (width, height) {
        *whole = I420Buffer::new(width, height);
    }
    let (stride_y, stride_u, stride_v) = whole.strides();
    let (y, u, v) = whole.data_mut();
    argb_to_i420(shot.data(), shot.stride(), y, stride_y, u, stride_u, v, stride_v, width as i32, height as i32);
    true
}

/// Uma imagem só. Nada se a janela está minimizada ou fechou.
fn glimpse(wanted: &Source) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut capturer = capturer(wanted.window)?;
    let source = capturer.get_source_list().into_iter().find(|source| source.id() == wanted.id)?;
    let (taken, pictures) = channel();
    capturer.start_capture(Some(source), move |frame| {
        let mut whole = I420Buffer::new(2, 2);
        if let Ok(frame) = frame
            && planes(&frame, &mut whole)
        {
            let _ = taken.send(call::picture(&mut whole, SMALL, false));
        }
    });
    // A primeira imagem de uma tela pode demorar algumas tentativas.
    (0..10).find_map(|_| {
        capturer.capture_frame();
        pictures.recv_timeout(Duration::from_millis(20)).ok()
    })
}

/// Miniaturas do que dá para mostrar, pela posição em `sources`, até ninguém mais receber.
/// No fim de cada volta vai um aviso sem imagem: é por ele que se percebe que a escolha fechou.
pub fn glimpses(sources: Vec<Source>, out: UnboundedSender<Option<(usize, SharedPixelBuffer<Rgba8Pixel>)>>) {
    thread::spawn(move || {
        while out.send(None).is_ok() {
            for (index, source) in sources.iter().enumerate() {
                if out.is_closed() {
                    return;
                }
                if let Some(picture) = glimpse(source) {
                    let _ = out.send(Some((index, picture)));
                }
            }
            thread::sleep(REST);
        }
    });
}

/// Captura em outra linha de execução até o `Switch` ser descartado. `over` conta por que parou sozinha.
pub fn start(wanted: Source, frames: u32, shot: impl FnMut(DesktopFrame) + Send + 'static, over: impl FnOnce(String) + Send + 'static) -> Switch {
    let stop = Arc::new(AtomicBool::new(false));
    let switch = Switch(stop.clone());
    thread::spawn(move || {
        let refused = "Não foi possível mostrar a tela.".to_owned();
        let Some(mut capturer) = capturer(wanted.window) else { return over(refused) };
        let Some(source) = capturer.get_source_list().into_iter().find(|source| source.id() == wanted.id) else {
            return over("Essa janela não está mais aberta.".into());
        };
        let (lost, ended) = channel();
        let mut shot = shot;
        capturer.start_capture(Some(source), move |frame| match frame {
            Ok(frame) => shot(frame),
            // Janela minimizada ou tela de bloqueio: a última imagem fica até voltar.
            Err(CaptureError::Temporary) => {}
            Err(CaptureError::Permanent) => drop(lost.send(())),
        });
        let step = Duration::from_secs(1) / frames.max(1);
        while !stop.load(Ordering::Relaxed) {
            let start = Instant::now();
            capturer.capture_frame();
            if ended.try_recv().is_ok() {
                return over(if wanted.window { "A janela que você mostrava foi fechada.".into() } else { refused });
            }
            thread::sleep(step.saturating_sub(start.elapsed()));
        }
    });
    switch
}
