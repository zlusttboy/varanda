use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

pub type Result<T> = std::result::Result<T, HttpError>;

/// Erro com a frase que a pessoa vai ler.
#[derive(Debug)]
pub struct HttpError {
    pub status: StatusCode,
    pub message: String,
}

pub fn fail(status: StatusCode, message: impl Into<String>) -> HttpError {
    HttpError { status, message: message.into() }
}

/// Falha do servidor: o detalhe vai para o registro, nunca para a pessoa.
pub fn internal(error: impl std::fmt::Display) -> HttpError {
    eprintln!("Erro interno: {error}");
    fail(StatusCode::INTERNAL_SERVER_ERROR, "Algo deu errado no servidor. Tente de novo.")
}

impl From<libsql::Error> for HttpError {
    fn from(error: libsql::Error) -> Self {
        internal(error)
    }
}

impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

/// Texto obrigatório, sem espaços nas pontas e com tamanho limitado.
pub fn text(value: Option<&Value>, field: &str, max: usize) -> Result<String> {
    let clean = value.and_then(Value::as_str).unwrap_or_default().trim();
    if clean.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Preencha o campo {field}.")));
    }
    if clean.chars().count() > max {
        return Err(fail(StatusCode::BAD_REQUEST, format!("O campo {field} aceita até {max} caracteres.")));
    }
    Ok(clean.to_owned())
}

/// Inteiro positivo opcional: ausente vira nada, qualquer outra coisa é recusada.
pub fn optional_count(value: Option<&Value>, field: &str) -> Result<Option<i64>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_i64() {
            Some(count) if count >= 1 => Ok(Some(count)),
            _ => Err(fail(StatusCode::BAD_REQUEST, format!("O campo {field} precisa ser um número maior que zero."))),
        },
    }
}
