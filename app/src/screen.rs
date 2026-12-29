//! O que dá para mostrar na chamada: telas e janelas abertas.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use livekit::webrtc::desktop_capturer::{CaptureError, CaptureSource, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions, DesktopFrame};

use crate::camera::Switch;

/// Imagens por segundo: basta para texto e jogo leve, e poupa o processador.
pub const FRAMES: u32 = 15;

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
        let windows = list(true).into_iter().filter(|source| !source.title().trim().is_empty() && source.title() != "Varanda");
        screens.chain(windows.map(|source| Source { window: true, id: source.id(), name: source.title() })).collect()
    };
    thread::spawn(work).join().unwrap_or_default()
}

/// Captura em outra linha de execução até o `Switch` ser descartado. `over` conta por que parou sozinha.
pub fn start(wanted: Source, shot: impl FnMut(DesktopFrame) + Send + 'static, over: impl FnOnce(String) + Send + 'static) -> Switch {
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
        let step = Duration::from_secs(1) / FRAMES;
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
