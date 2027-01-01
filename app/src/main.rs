// Sem a janela preta do terminal ao abrir o programa.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod api;
mod art;
mod autostart;
mod call;
mod camera;
mod files;
mod game;
mod glass;
mod home;
mod keys;
mod markup;
mod memo;
// O mesmo arquivo do servidor, para os dois concordarem sobre quem foi chamado.
#[path = "../../servidor/src/mentions.rs"]
mod mentions;
mod mesh;
mod moving;
mod programs;
mod screen;
mod settings;
mod sound;
#[cfg(test)]
mod tests;
mod tray;
mod trims;
mod update;
mod view;

use std::time::Duration;

use slint::ComponentHandle;
use tokio::sync::mpsc::unbounded_channel;

slint::include_modules!();

const SERVER: &str = match option_env!("VARANDA_URL") {
    Some(url) if !url.is_empty() => url,
    _ => "http://127.0.0.1:4310",
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let asked = |word: &str| std::env::args().any(|given| given == word);
    if asked(update::RENEWED) {
        // A versão antiga ainda está saindo.
        for _ in 0..100 {
            if !tray::one_is_open() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    // Abrir de novo mostra a janela que está ao lado do relógio, em vez de criar outra.
    if tray::wake_open_one() {
        return Ok(());
    }
    if !asked("--trocar") {
        std::thread::spawn(|| update::tidy(&home::update::own_file()));
    }
    // Sobra um núcleo para a janela e as chamadas.
    let cores = std::thread::available_parallelism().map_or(2, |cores| cores.get() - 1).clamp(1, 8);
    let _ = rayon::ThreadPoolBuilder::new().num_threads(cores).build_global();
    let tasks = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let app = AppWindow::new()?;
    let mesinha = home::Mesinha::connect(&app, api::Api::new(SERVER)?, tasks.handle().clone());
    let (taps, heard) = unbounded_channel();
    let tray = tray::start(taps).filter(|tray| tray.shown);
    if let Some(tray) = tray {
        mesinha.stay_by_the_clock(tray, heard);
    }
    app.show()?;
    if asked(update::RENEWED) {
        mesinha.resume_session();
    } else {
        // Uma troca que parou no meio não deixa a sessão esquecida no disco.
        drop(update::take_over());
    }
    // Só para as provas do GitHub: uma chamada de mentira e uma troca sem servidor.
    // A janela só existe de verdade depois que o programa começa a rodar.
    if asked("--painel") {
        slint::Timer::single_shot(Duration::from_secs(1), move || mesinha.pretend_call());
    } else if asked("--fps") {
        mesinha.measure();
    } else if asked("--trocar") {
        slint::Timer::single_shot(Duration::from_secs(1), move || mesinha.restart());
    }
    let ended = slint::run_event_loop_until_quit();
    if let Some(tray) = tray {
        tray.remove();
    }
    Ok(ended?)
}
