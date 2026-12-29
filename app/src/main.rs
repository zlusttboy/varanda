// Sem a janela preta do terminal ao abrir o programa.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod api;
mod call;
mod camera;
mod files;
mod home;
mod keys;
mod screen;
mod settings;
mod sound;
#[cfg(test)]
mod tests;
mod view;

use slint::ComponentHandle;

slint::include_modules!();

const SERVER: &str = match option_env!("VARANDA_URL") {
    Some(url) if !url.is_empty() => url,
    _ => "http://127.0.0.1:4310",
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tasks = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let app = AppWindow::new()?;
    home::Varanda::connect(&app, api::Api::new(SERVER)?, tasks.handle().clone());
    app.run()?;
    Ok(())
}
