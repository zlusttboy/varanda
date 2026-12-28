use std::time::Duration;

use reqwest::{Client, Method};
use serde_json::Value;

/// Conversa com o servidor do Varanda. A sessão fica na memória deste cliente.
#[derive(Clone)]
pub struct Api {
    http: Client,
    base: String,
}

impl Api {
    pub fn new(base: &str) -> reqwest::Result<Self> {
        // O servidor grátis dorme sem uso e leva cerca de 1 minuto para acordar.
        let http = Client::builder().cookie_store(true).timeout(Duration::from_secs(90)).build()?;
        Ok(Self { http, base: base.trim_end_matches('/').to_owned() })
    }

    /// O erro já vem pronto para mostrar.
    pub async fn call(&self, method: Method, path: &str, body: Value) -> Result<Value, String> {
        let offline = |_| "Não foi possível falar com o servidor. Confira sua internet e tente de novo.".to_owned();
        let response = self.http.request(method, format!("{}{path}", self.base)).json(&body).send().await.map_err(offline)?;
        let ok = response.status().is_success();
        let reply: Value = response.json().await.map_err(offline)?;
        if ok {
            return Ok(reply);
        }
        Err(reply["error"].as_str().unwrap_or("O servidor não aceitou o pedido. Tente de novo.").to_owned())
    }
}
