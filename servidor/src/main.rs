mod alerts;
mod app;
mod auth;
mod db;
mod errors;
mod files;
mod images;
mod later;
mod manage;
mod mentions;
mod messages;
mod moderation;
mod people;
mod permissions;
mod program;
mod realtime;
mod spaces;
#[cfg(test)]
mod tests;
mod voice;

use std::env;
use std::sync::Arc;

use app::App;
use auth::Limit;
use db::{Db, Place};
use program::Program;
use realtime::Hub;
use voice::Voice;

/// Variável de ambiente preenchida.
fn setting(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.is_empty())
}

/// Turso no servidor hospedado. Sem nada configurado, o banco fica na memória e some ao fechar.
fn place() -> Result<Place, String> {
    match (setting("TURSO_URL"), setting("TURSO_TOKEN")) {
        (Some(url), Some(token)) => Ok(Place::Turso { url, token }),
        (None, None) => Ok(Place::Memory),
        _ => Err("Preencha TURSO_URL e TURSO_TOKEN juntos.".into()),
    }
}

fn voice() -> Result<Option<Voice>, String> {
    match (setting("LIVEKIT_URL"), setting("LIVEKIT_API_KEY"), setting("LIVEKIT_API_SECRET")) {
        (Some(url), Some(key), Some(secret)) => Ok(Some(Voice::new(url.trim_end_matches('/').into(), key, secret))),
        (None, None, None) => Ok(None),
        _ => Err("Preencha LIVEKIT_URL, LIVEKIT_API_KEY e LIVEKIT_API_SECRET juntos.".into()),
    }
}

async fn stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let port = setting("PORT").unwrap_or_else(|| "4310".into());
    let host = setting("HOST").unwrap_or_else(|| "127.0.0.1".into());
    let origin = setting("ORIGIN").or_else(|| setting("RENDER_EXTERNAL_URL")).unwrap_or_else(|| format!("http://localhost:{port}"));
    let place = place()?;
    let first_invite = setting("FIRST_INVITE");
    if matches!(place, Place::Memory) {
        println!("Só para experimentar: contas e mensagens somem quando ele fecha.");
    } else if first_invite.is_none() {
        // Sem isto, o primeiro estranho a achar o endereço viraria o administrador.
        return Err("Preencha FIRST_INVITE com o código que a primeira conta vai usar.".into());
    }
    let program = Program::open(setting("PROGRAM_DIR").unwrap_or_else(|| "/programa".into()).as_ref());
    let app = App { db: Db::open(place).await?, origin, first_invite, entering: tokio::sync::Semaphore::new(auth::ENTERING), attempts: Limit::logins(), sieges: Limit::sieges(), strangers: Limit::strangers(), hooks: Limit::hooks(), hub: Hub::default(), due: Default::default(), voice: voice()?, program };
    let app = Arc::new(app);
    tokio::spawn(later::watch(app.clone()));
    let listener = tokio::net::TcpListener::bind(format!("{host}:{port}")).await?;
    println!("Mesinha aberta em {}", app.origin);
    axum::serve(listener, app::router(app)).with_graceful_shutdown(stop()).await?;
    Ok(())
}
