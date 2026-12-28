// Sem a janela preta do terminal ao abrir o programa.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod api;

use api::Api;
use reqwest::Method;
use serde_json::{Value, json};
use slint::ComponentHandle;
use tokio::runtime::Handle;

slint::include_modules!();

const SERVER: &str = match option_env!("VARANDA_URL") {
    Some(url) if !url.is_empty() => url,
    _ => "http://127.0.0.1:4310",
};

/// Faz o pedido fora da janela e entrega a resposta de volta nela.
fn request(app: &AppWindow, api: &Api, tasks: &Handle, path: &'static str, body: Value, done: impl FnOnce(&AppWindow, Value) + Send + 'static) {
    app.set_busy(true);
    app.set_error(Default::default());
    let (window, api) = (app.as_weak(), api.clone());
    tasks.spawn(async move {
        let reply = api.call(Method::POST, path, body).await;
        // Falha só se a janela já fechou.
        let _ = window.upgrade_in_event_loop(move |app| {
            app.set_busy(false);
            match reply {
                Ok(reply) => done(&app, reply),
                Err(message) => app.set_error(message.into()),
            }
        });
    });
}

fn welcome(app: &AppWindow, reply: Value) {
    app.set_person(reply["user"]["display_name"].as_str().unwrap_or_default().into());
}

fn connect(app: &AppWindow, api: &Api, tasks: &Handle) {
    let on = |app: &AppWindow| (app.as_weak(), api.clone(), tasks.clone());

    let (window, client, handle) = on(app);
    app.on_enter(move |username, password| {
        let body = json!({ "username": username.as_str(), "password": password.as_str() });
        request(&window.unwrap(), &client, &handle, "/api/login", body, welcome);
    });
    let (window, client, handle) = on(app);
    app.on_create(move |username, name, password, invite| {
        let body = json!({
            "username": username.as_str(), "displayName": name.as_str(),
            "password": password.as_str(), "invite": invite.as_str(),
        });
        request(&window.unwrap(), &client, &handle, "/api/register", body, welcome);
    });
    let (window, client, handle) = on(app);
    app.on_leave(move || {
        request(&window.unwrap(), &client, &handle, "/api/logout", json!({}), |app, _| app.set_person(Default::default()));
    });
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tasks = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let app = AppWindow::new()?;
    connect(&app, &Api::new(SERVER)?, tasks.handle());
    app.run()?;
    Ok(())
}

#[cfg(test)]
mod tests;
