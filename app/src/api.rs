use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::cookie::{CookieStore, Jar};
use reqwest::{Client, Method, Url};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};

/// O servidor grátis dorme sem uso e leva cerca de 1 minuto para acordar.
const WAKE: Duration = Duration::from_secs(90);
/// O servidor dá sinal a cada 30 s; sem nada nesse tempo, a conexão morreu.
const SILENCE: Duration = Duration::from_secs(75);
const SESSION_ENDED: u16 = 4001;

/// O que chega pela conexão ao vivo.
#[derive(Debug)]
pub enum Signal {
    Event(Value),
    Down,
    /// A sessão acabou: é preciso entrar de novo.
    Ended,
}

/// Conversa com o servidor do Varanda. A sessão fica na memória deste cliente.
#[derive(Clone)]
pub struct Api {
    http: Client,
    cookies: Arc<Jar>,
    base: Url,
}

impl Api {
    pub fn new(base: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let cookies = Arc::new(Jar::default());
        let http = Client::builder().cookie_provider(cookies.clone()).timeout(WAKE).build()?;
        Ok(Self { http, cookies, base: base.parse()? })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.as_str().trim_end_matches('/'))
    }

    /// `Value::Null` vai sem corpo. O erro já vem pronto para mostrar.
    pub async fn call(&self, method: Method, path: &str, body: Value) -> Result<Value, String> {
        let offline = |_| "Não foi possível falar com o servidor. Confira sua internet e tente de novo.".to_owned();
        let mut request = self.http.request(method, self.url(path));
        if !body.is_null() {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(offline)?;
        let ok = response.status().is_success();
        let reply: Value = response.json().await.map_err(offline)?;
        if ok {
            return Ok(reply);
        }
        Err(reply["error"].as_str().unwrap_or("O servidor não aceitou o pedido. Tente de novo.").to_owned())
    }

    /// Mantém a conexão ao vivo e tenta de novo quando cai, até a sessão acabar ou ninguém mais ouvir.
    pub async fn listen(self, signals: UnboundedSender<Signal>) {
        let mut wait = Duration::from_secs(1);
        loop {
            let (ended, worked) = self.connection(&signals).await;
            let signal = if ended { Signal::Ended } else { Signal::Down };
            if signals.send(signal).is_err() || ended {
                return;
            }
            wait = if worked { Duration::from_secs(1) } else { (wait * 2).min(Duration::from_secs(30)) };
            sleep(wait).await;
        }
    }

    /// Uma conexão, do começo ao fim. Devolve se a sessão acabou e se ela chegou a funcionar.
    async fn connection(&self, signals: &UnboundedSender<Signal>) -> (bool, bool) {
        // http vira ws, e https vira wss.
        let Ok(mut request) = self.url("/ws").replacen("http", "ws", 1).into_client_request() else { return (false, false) };
        if let Some(cookie) = self.cookies.cookies(&self.base) {
            request.headers_mut().insert("cookie", cookie);
        }
        let mut socket = match timeout(WAKE, connect_async(request)).await {
            Ok(Ok((socket, _))) => socket,
            Ok(Err(Error::Http(reply))) => return (reply.status().as_u16() == 401, false),
            _ => return (false, false),
        };
        while let Ok(Some(Ok(message))) = timeout(SILENCE, socket.next()).await {
            match message {
                Message::Text(text) => {
                    let Ok(event) = serde_json::from_str(&text) else { continue };
                    if signals.send(Signal::Event(event)).is_err() {
                        break;
                    }
                }
                Message::Close(frame) => return (frame.is_some_and(|frame| u16::from(frame.code) == SESSION_ENDED), true),
                // A resposta ao sinal do servidor é automática; isto só a despacha.
                _ => drop(socket.flush().await),
            }
        }
        (false, true)
    }
}
