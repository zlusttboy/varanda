use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::cookie::{CookieStore, Jar};
use reqwest::{Client, Method, RequestBuilder, Response, Url};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};

/// O servidor grátis dorme sem uso e leva cerca de 1 minuto para acordar.
const WAKE: Duration = Duration::from_secs(90);
/// Um arquivo de 25 MB em uma internet lenta.
const TRANSFER: Duration = Duration::from_secs(15 * 60);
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

fn offline(_: reqwest::Error) -> String {
    "Não foi possível falar com o servidor. Confira sua internet e tente de novo.".into()
}

/// Parâmetros de um endereço, com acentos e sinais protegidos.
pub fn query(pairs: &[(&str, String)]) -> String {
    let address = Url::parse_with_params("http://varanda", pairs);
    address.ok().and_then(|address| address.query().map(str::to_owned)).unwrap_or_default()
}

/// Conversa com o servidor da Mesinha. A sessão fica na memória deste cliente.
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

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.as_str().trim_end_matches('/'))
    }

    /// A sessão desta conta, para a versão seguinte do programa continuar nela.
    pub fn session(&self) -> Option<String> {
        self.cookies.cookies(&self.base)?.to_str().ok().map(str::to_owned)
    }

    pub fn resume(&self, session: &str) {
        self.cookies.add_cookie_str(&format!("{session}; Path=/"), &self.base);
    }

    /// O erro já vem pronto para mostrar.
    async fn send(request: RequestBuilder) -> Result<Response, String> {
        let response = request.send().await.map_err(offline)?;
        if response.status().is_success() {
            return Ok(response);
        }
        let reply: Value = response.json().await.map_err(offline)?;
        Err(reply["error"].as_str().unwrap_or("O servidor não aceitou o pedido. Tente de novo.").to_owned())
    }

    /// `Value::Null` vai sem corpo.
    pub async fn call(&self, method: Method, path: &str, body: Value) -> Result<Value, String> {
        let mut request = self.http.request(method, self.url(path));
        if !body.is_null() {
            request = request.json(&body);
        }
        Self::send(request).await?.json().await.map_err(offline)
    }

    pub async fn upload(&self, method: Method, path: &str, data: Vec<u8>) -> Result<Value, String> {
        let request = self.http.request(method, self.url(path)).timeout(TRANSFER).body(data);
        Self::send(request).await?.json().await.map_err(offline)
    }

    pub async fn download(&self, path: &str) -> Result<Vec<u8>, String> {
        let request = self.http.get(self.url(path)).timeout(TRANSFER);
        Ok(Self::send(request).await?.bytes().await.map_err(offline)?.into())
    }

    /// Baixa de um endereço inteiro, contando quantos bytes já chegaram. A sessão só vai para o nosso servidor.
    pub async fn download_counting(&self, url: &str, arrived: UnboundedSender<usize>) -> Result<Vec<u8>, String> {
        let mut response = Self::send(self.http.get(url).timeout(TRANSFER)).await?;
        let mut data = Vec::new();
        while let Some(part) = response.chunk().await.map_err(offline)? {
            data.extend_from_slice(&part);
            // Falha só se a janela fechou.
            let _ = arrived.send(data.len());
        }
        Ok(data)
    }

    /// Mantém a conexão ao vivo e tenta de novo quando cai, até a sessão acabar ou ninguém mais ouvir.
    /// `sayings` vai para o servidor; o que foi dito sem conexão se perde, e a janela conta de novo ao voltar.
    pub async fn listen(self, signals: UnboundedSender<Signal>, mut sayings: UnboundedReceiver<String>) {
        let mut wait = Duration::from_secs(1);
        loop {
            let (ended, worked) = self.connection(&signals, &mut sayings).await;
            let signal = if ended { Signal::Ended } else { Signal::Down };
            if signals.send(signal).is_err() || ended {
                return;
            }
            wait = if worked { Duration::from_secs(1) } else { (wait * 2).min(Duration::from_secs(30)) };
            sleep(wait).await;
        }
    }

    /// Uma conexão, do começo ao fim. Devolve se a sessão acabou e se ela chegou a funcionar.
    async fn connection(&self, signals: &UnboundedSender<Signal>, sayings: &mut UnboundedReceiver<String>) -> (bool, bool) {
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
        while sayings.try_recv().is_ok() {}
        loop {
            let message = tokio::select! {
                message = timeout(SILENCE, socket.next()) => message,
                Some(saying) = sayings.recv() => {
                    if socket.send(Message::text(saying)).await.is_err() {
                        break;
                    }
                    continue;
                }
            };
            let Ok(Some(Ok(message))) = message else { break };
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
