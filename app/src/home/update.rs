//! Versão nova: avisa na barra de cima, baixa quando a pessoa pede e troca ao reiniciar.

use std::path::PathBuf;

use super::*;
use crate::update::{self, News};

/// O que o botão da barra de cima mostra.
const NONE: i32 = 0;
const FOUND: i32 = 1;
const LOADING: i32 = 2;
const READY: i32 = 3;

/// O arquivo deste programa. No teste, um que pode ser trocado à vontade.
pub fn own_file() -> PathBuf {
    #[cfg(test)]
    return std::env::temp_dir().join(format!("mesinha-teste-{}.exe", std::process::id()));
    #[cfg(not(test))]
    std::env::current_exe().unwrap_or_default()
}

impl Mesinha {
    fn update_state(&self) -> i32 {
        self.window.upgrade().map_or(NONE, |app| app.global::<Home>().get_update())
    }

    /// Pergunta ao servidor sempre que a conexão volta: publicar uma versão reinicia o servidor.
    pub fn look_for_update(&self) {
        let this = self.clone();
        self.spawn(async move {
            let Ok(info) = this.call(Method::GET, "/api/program".into(), Value::Null).await else { return };
            // Uma já baixada, ou a caminho, termina primeiro.
            if this.update_state() >= LOADING {
                return;
            }
            let news = News::read(&info, this.build.get());
            this.home(|home| home.set_update(if news.is_some() { FOUND } else { NONE }));
            *this.news.borrow_mut() = news;
        });
    }

    pub(super) fn update(&self) {
        match self.update_state() {
            FOUND => self.fetch_update(),
            READY => self.restart(),
            _ => {}
        }
    }

    fn fetch_update(&self) {
        let Some(news) = self.news.borrow().clone() else { return };
        self.home(|home| {
            home.set_update(LOADING);
            home.set_update_share(0.0);
        });
        let (steps, mut arrived) = unbounded_channel();
        let (this, api) = (self.clone(), self.api.clone());
        let bar = self.clone();
        let whole = news.packed.max(1);
        self.spawn(async move {
            while let Some(bytes) = arrived.recv().await {
                bar.home(|home| home.set_update_share((bytes as f32 / whole as f32).min(1.0)));
            }
        });
        self.spawn(async move {
            let load = async move {
                let own = api.url("/api/program/file");
                let mut problem = String::new();
                // Se o primeiro falhar ou entregar outra coisa, o nosso servidor tem o mesmo arquivo.
                for url in news.url.clone().into_iter().chain([own]) {
                    let news = news.clone();
                    let kept = match api.download_counting(&url, steps.clone()).await {
                        Ok(packed) => heavy(move || news.unpack(&packed).and_then(|program| update::keep(&own_file(), &program))).await?,
                        Err(problem) => Err(problem),
                    };
                    match kept {
                        Ok(()) => return Ok(()),
                        Err(found) => problem = found,
                    }
                }
                Err(problem)
            };
            let done = this.run(load).await;
            this.home(|home| home.set_update(if done.is_ok() { READY } else { FOUND }));
            if let Err(message) = done {
                this.tell(&message);
            }
        });
    }

    /// Depois de atualizar, continua na conta que estava aberta.
    pub fn resume_session(&self) {
        let Some(session) = update::take_over() else { return };
        self.api.resume(&session);
        self.arrive(Method::GET, "/api/me", Value::Null, true);
    }

    /// Sai da chamada, abre a versão nova e fecha esta.
    pub fn restart(&self) {
        let here = self.state.borrow().me != 0;
        if let Some(session) = self.api.session().filter(|_| here) {
            update::hand_over(&session);
        }
        match update::relaunch(&own_file()) {
            Ok(()) => {
                self.end_call("");
                let _ = slint::quit_event_loop();
            }
            Err(message) => {
                let _ = update::take_over();
                self.home(|home| home.set_update(FOUND));
                self.tell(&message);
            }
        }
    }
}
