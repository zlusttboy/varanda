//! Chamadas: os computadores se ligam direto, e este servidor decide quem entra e apresenta um ao outro.
//! O LiveKit só leva a chamada em que alguém não consegue a ligação direta.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use hyper::{Body, Client, Request};
use libsql::Connection;
use libsql::tls::HttpsConnector;
use serde_json::{Value as Json, json};
use sha2::Sha256;
use tokio::time::timeout;

use crate::app::App;
use crate::auth::now;
use crate::db::{Row, args, int, one, string};
use crate::errors::{Result, fail};
use crate::permissions::{Access, CONNECT, SPEAK};

/// Tempo para usar o passe. Depois de entrar, o próprio LiveKit o renova.
const JOIN_SECONDS: i64 = 60;
const REMOVE_LIMIT: Duration = Duration::from_secs(10);

/// O LiveKit que leva as chamadas. O segredo nunca sai deste servidor.
pub struct Voice {
    /// Endereço que o app usa, com `ws://` ou `wss://`.
    url: String,
    key: String,
    secret: String,
    http: Client<HttpsConnector>,
}

fn room(channel: i64) -> String {
    format!("canal-{channel}")
}

impl Voice {
    pub fn new(url: String, key: String, secret: String) -> Self {
        Voice { url, key, secret, http: Client::builder().build(HttpsConnector::with_webpki_roots()) }
    }

    /// Passe assinado do LiveKit (JWT HS256).
    fn sign(&self, claims: &[(&str, Json)]) -> String {
        let now = now() / 1000;
        let mut body = json!({ "iss": self.key, "nbf": now - 5, "exp": now + JOIN_SECONDS });
        claims.iter().for_each(|(name, value)| body[*name] = value.clone());
        let part = |value: &Json| URL_SAFE_NO_PAD.encode(value.to_string());
        let text = format!("{}.{}", part(&json!({ "alg": "HS256", "typ": "JWT" })), part(&body));
        let mut mac = Hmac::<Sha256>::new_from_slice(self.secret.as_bytes()).expect("HMAC aceita chave de qualquer tamanho");
        mac.update(text.as_bytes());
        format!("{text}.{}", URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
    }

    /// O que o app precisa para entrar na chamada do canal.
    pub fn pass(&self, user: &Row, channel: i64, speak: bool) -> Json {
        let video = json!({ "room": room(channel), "roomJoin": true, "canPublish": speak, "canSubscribe": true, "canPublishData": false });
        let token = self.sign(&[("sub", int(user, "id").to_string().into()), ("name", string(user, "display_name").into()), ("video", video)]);
        json!({ "url": self.url, "token": token, "speak": speak })
    }

    /// Tira a pessoa da chamada no servidor de mídia.
    // shortcut: um app adulterado ainda pode usar por alguns minutos o passe que já tinha; rever se a Mesinha sair do grupo de amigos.
    async fn remove(&self, channel: i64, user: i64) -> std::result::Result<(), String> {
        let token = self.sign(&[("video", json!({ "room": room(channel), "roomAdmin": true }))]);
        let request = Request::post(format!("{}/twirp/livekit.RoomService/RemoveParticipant", self.url.replacen("ws", "http", 1)))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(json!({ "room": room(channel), "identity": user.to_string() }).to_string()))
            .map_err(|error| error.to_string())?;
        let reply = timeout(REMOVE_LIMIT, self.http.request(request)).await.map_err(|_| "demorou demais".to_owned())?;
        match reply.map_err(|error| error.to_string())?.status().as_u16() {
            // 404: já tinha saído.
            200..=299 | 404 => Ok(()),
            status => Err(format!("resposta {status}")),
        }
    }
}

/// Se a pessoa pode entrar na chamada do canal e, podendo, se pode falar.
async fn allowed(connection: &Connection, user: i64, channel: i64) -> Result<Option<bool>> {
    let access = Access::of_channel(connection, user, channel).await?;
    let voice = access.direct || one(connection, "SELECT 1 FROM channels WHERE id = ? AND kind = 'voice'", args![channel]).await?.is_some();
    Ok((voice && access.can(user, channel, CONNECT)).then(|| access.can(user, channel, SPEAK)))
}

pub async fn join(app: &App, user: &Row, channel: i64) -> Result<Json> {
    let id = int(user, "id");
    let speak = allowed(&*app.db.lease().await?, id, channel).await?;
    let speak = speak.ok_or_else(|| fail(StatusCode::FORBIDDEN, "Você não pode entrar em chamada aqui."))?;
    // Toda escrita confere as chamadas de novo, inclusive esta: quem perder o acesso agora mesmo também sai.
    app.hub.allow(channel, id, speak);
    match &app.voice {
        Some(voice) if app.hub.relayed(channel) => Ok(voice.pass(user, channel, speak)),
        _ => Ok(json!({ "speak": speak })),
    }
}

/// Sem passe registrado, o servidor reiniciou durante a chamada: confere de novo.
pub async fn still_allowed(app: &App, user: i64, channel: i64) -> bool {
    if app.hub.allowed(channel, user).is_some() {
        return true;
    }
    let Ok(connection) = app.db.lease().await else { return false };
    let Ok(Some(speak)) = allowed(&connection, user, channel).await else { return false };
    app.hub.allow(channel, user, speak);
    true
}

pub async fn evict(app: &App, channel: i64, user: i64) {
    if let Some(voice) = &app.voice
        && let Err(problem) = voice.remove(channel, user).await
    {
        eprintln!("O LiveKit não tirou alguém da chamada: {problem}.");
    }
}

/// Tira a pessoa da chamada e avisa quem vê o canal.
async fn remove(app: &App, access: Option<&Access>, channel: i64, user: i64) {
    app.hub.expel(channel, user);
    if let Some(access) = access {
        app.hub.publish(&access.viewers(channel), crate::realtime::left(user, channel));
    }
    evict(app, channel, user).await;
}

/// Alguém com esse poder desconectou a pessoa. Ela pode voltar.
pub async fn hang_up(app: &App, channel: i64, user: i64) -> Result<()> {
    let access = Access::around(&*app.db.lease().await?, channel).await?;
    remove(app, access.as_ref(), channel, user).await;
    Ok(())
}

/// Tira das chamadas quem perdeu o acesso ou deixou de poder falar.
pub async fn recheck(app: Arc<App>) {
    for (channel, people) in app.hub.passes() {
        let access = {
            let Ok(connection) = app.db.lease().await else { return };
            let Ok(access) = Access::around(&connection, channel).await else { return };
            access
        };
        let speak = |user: i64| access.as_ref().filter(|access| access.can(user, channel, CONNECT)).map(|access| access.can(user, channel, SPEAK));
        let lost: Vec<i64> = people.into_iter().filter(|(user, had)| speak(*user) != Some(*had)).map(|(user, _)| user).collect();
        for user in lost {
            remove(&app, access.as_ref(), channel, user).await;
        }
    }
}

/// Canal e quem recebeu passe para ele, com o direito de falar de cada um.
pub type Passes = HashMap<i64, HashMap<i64, bool>>;
