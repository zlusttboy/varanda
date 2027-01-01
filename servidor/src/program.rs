//! O programa de Windows que viaja junto com o servidor, para o app se atualizar sem ninguém baixar nada à mão.

use std::path::Path;

use axum::body::Bytes;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use crate::errors::{Result, fail};

pub struct Program {
    /// Número da compilação, tamanho e soma de conferência, como o GitHub escreveu.
    pub info: Value,
    /// Compactado, inteiro na memória: são cerca de 20 MB dos 512 do servidor.
    pub packed: Bytes,
}

impl Program {
    /// Sem a pasta, ou com ela pela metade, ninguém é chamado a atualizar.
    pub fn open(folder: &Path) -> Option<Program> {
        let info: Value = serde_json::from_slice(&std::fs::read(folder.join("versao.json")).ok()?).ok()?;
        let packed = std::fs::read(folder.join("mesinha.exe.gz")).ok()?;
        info["build"].is_i64().then(|| Program { info, packed: packed.into() })
    }
}

fn missing() -> crate::errors::HttpError {
    fail(StatusCode::NOT_FOUND, "Não há outra versão para baixar.")
}

pub fn info(program: Option<&Program>) -> Result<Value> {
    program.map(|program| program.info.clone()).ok_or_else(missing)
}

pub fn send(program: Option<&Program>) -> Result<Response> {
    let program = program.ok_or_else(missing)?;
    Ok(([(header::CONTENT_TYPE, "application/gzip")], program.packed.clone()).into_response())
}
