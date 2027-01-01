use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use futures_util::StreamExt;
use futures_util::stream::poll_fn;
use libsql::Connection;
use serde_json::{Value as Json, json};
use tokio::sync::mpsc::channel;

use crate::app::App;
use crate::auth::now;
use crate::db::{Db, Row, all, args, blob, int, number, one, run, string};
use crate::errors::{Result, fail, internal, text};
use crate::messages::require_send;
use crate::permissions::{Access, VIEW};

pub const MAX_FILE: usize = 25 * 1024 * 1024;
/// Foto reduzida que o app de quem envia manda junto, para a conversa não baixar a original.
const MAX_PREVIEW: usize = 256 * 1024;
/// O banco grátis tem 5 GB. Cheio, ele recusaria até mensagens de texto.
const MAX_TOTAL: i64 = 4 * 1024 * 1024 * 1024;
/// Cada pedaço vira uma linha do banco: o servidor tem pouca memória e nenhum disco.
const PART: usize = 512 * 1024;
const MAX_GIFS: i64 = 200;
const DAY: i64 = 24 * 60 * 60 * 1000;

/// O tipo vem do conteúdo, não do que foi declarado. Só imagem e som aparecem dentro da conversa.
pub fn kind(start: &[u8]) -> &'static str {
    match start {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => "audio/wav",
        _ => "application/octet-stream",
    }
}

/// Caracteres de controle e de direção de texto poderiam disfarçar a extensão.
fn clean(name: &str) -> String {
    let hidden = |c: char| {
        c.is_control() || matches!(c, '/' | '\\' | '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    name.chars().filter(|c| !hidden(*c)).collect()
}

async fn require_room(connection: &Connection) -> Result<()> {
    if number(&one(connection, "SELECT SUM(size) AS total FROM files", args![]).await?, "total") > MAX_TOTAL {
        let full = "O espaço para arquivos acabou. Apague mensagens antigas com arquivos.";
        return Err(fail(StatusCode::INSUFFICIENT_STORAGE, full));
    }
    Ok(())
}

fn new_id() -> Result<String> {
    let mut key = [0; 18];
    getrandom::fill(&mut key).map_err(internal)?;
    Ok(BASE64_URL_SAFE_NO_PAD.encode(key))
}

/// Confere se a pessoa abre todos os arquivos que quer repetir em outra mensagem.
pub async fn require_copies(connection: &Connection, user: i64, ids: &[&str]) -> Result<()> {
    for id in ids {
        require_file(connection, user, id).await?;
    }
    if ids.is_empty() { Ok(()) } else { require_room(connection).await }
}

/// Repete o arquivo em outra mensagem, sem ele passar pelo computador da pessoa.
// shortcut: cada cópia ocupa espaço de novo; rever se os 4 GB começarem a encher.
pub async fn copy_file(connection: &Connection, user: i64, id: &str, channel: i64, message: i64) -> Result<()> {
    let copy = new_id()?;
    let sql = "INSERT INTO files (id, message_id, channel_id, uploader_id, name, type, size, created_at, preview)
       SELECT ?, ?, ?, ?, name, type, size, ?, preview FROM files WHERE id = ?";
    run(connection, sql, args![copy.as_str(), message, channel, user, now(), id]).await?;
    run(connection, "INSERT INTO file_parts SELECT ?, position, data FROM file_parts WHERE file_id = ?", args![copy, id]).await?;
    Ok(())
}

/// GIFs que a pessoa guardou, do mais novo para o mais antigo. Some o que ela não pode mais ver ou cuja mensagem foi apagada.
pub async fn list_gifs(connection: &Connection, user: i64) -> Result<Vec<Row>> {
    let sql = "SELECT f.id, f.name, f.type, f.size, f.channel_id, f.preview IS NOT NULL AS preview FROM gifs g JOIN files f ON f.id = g.file_id
       WHERE g.user_id = ? ORDER BY g.created_at DESC, g.rowid DESC";
    let mut gifs = all(connection, sql, args![user]).await?;
    let mut open = HashMap::new();
    for channel in gifs.iter().map(|row| int(row, "channel_id")).collect::<HashSet<_>>() {
        let access = Access::around(connection, channel).await?;
        open.insert(channel, access.is_some_and(|access| access.can(user, channel, VIEW)));
    }
    gifs.retain(|row| open[&int(row, "channel_id")]);
    for row in &mut gifs {
        let seen = int(row, "preview") == 1;
        row.insert("preview".into(), seen.into());
    }
    Ok(gifs)
}

pub async fn keep_gif(connection: &Connection, user: i64, id: &str, keep: bool) -> Result<()> {
    if !keep {
        run(connection, "DELETE FROM gifs WHERE user_id = ? AND file_id = ?", args![user, id]).await?;
        return Ok(());
    }
    if string(&require_file(connection, user, id).await?, "type") != "image/gif" {
        return Err(fail(StatusCode::BAD_REQUEST, "Só dá para guardar GIFs."));
    }
    if number(&one(connection, "SELECT COUNT(*) AS n FROM gifs WHERE user_id = ?", args![user]).await?, "n") >= MAX_GIFS {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Você já guardou {MAX_GIFS} GIFs. Tire algum antes.")));
    }
    run(connection, "INSERT OR IGNORE INTO gifs VALUES (?, ?, ?)", args![user, id, now()]).await?;
    Ok(())
}

/// Guarda o arquivo ainda sem mensagem. A vez no banco só é usada para gravar, nunca enquanto o envio chega.
pub async fn save_file(db: &Db, user: i64, channel: i64, name: &str, body: Body) -> Result<Json> {
    let name = text(Some(&clean(name).into()), "nome do arquivo", 200)?;
    let id = new_id()?;
    {
        let connection = db.lease().await?;
        require_send(&connection, user, channel).await?;
        // Envios abandonados há mais de um dia.
        run(&connection, "DELETE FROM files WHERE message_id IS NULL AND created_at < ?", args![now() - DAY]).await?;
        require_room(&connection).await?;
        // Tamanho 0 marca o envio que ainda não terminou.
        let sql = "INSERT INTO files (id, channel_id, uploader_id, name, type, size, created_at) VALUES (?, ?, ?, ?, '', 0, ?)";
        run(&connection, sql, args![id.as_str(), channel, user, name.as_str(), now()]).await?;
    }
    match receive(db, &id, body).await {
        Ok((kind, size)) => Ok(json!({ "id": id, "name": name, "type": kind, "size": size, "preview": false })),
        Err(error) => {
            run(&*db.lease().await?, "DELETE FROM files WHERE id = ?", args![id]).await?;
            Err(error)
        }
    }
}

async fn receive(db: &Db, id: &str, body: Body) -> Result<(&'static str, i64)> {
    let mut stream = body.into_data_stream();
    let mut part = Vec::new();
    let (mut size, mut position, mut found) = (0, 0i64, "");
    loop {
        let chunk = stream.next().await.transpose();
        let chunk = chunk.map_err(|_| fail(StatusCode::BAD_REQUEST, "O envio foi interrompido. Tente de novo."))?;
        let last = chunk.is_none();
        if let Some(chunk) = chunk {
            size += chunk.len();
            // Depois do limite, lê sem gravar: assim a resposta 413 chega a quem enviou.
            if size > MAX_FILE {
                // Um envio sem fim não prende o servidor.
                if size > 4 * MAX_FILE {
                    break;
                }
                part = Vec::new();
                continue;
            }
            part.extend_from_slice(&chunk);
        }
        if part.len() >= PART || (last && !part.is_empty()) {
            if position == 0 {
                found = kind(&part);
            }
            let sql = "INSERT INTO file_parts VALUES (?, ?, ?)";
            run(&*db.lease().await?, sql, args![id, position, std::mem::take(&mut part)]).await?;
            position += 1;
        }
        if last {
            break;
        }
    }
    if size > MAX_FILE {
        return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, "O arquivo passa do limite de 25 MB."));
    }
    if size == 0 {
        return Err(fail(StatusCode::BAD_REQUEST, "O arquivo está vazio."));
    }
    let size = size as i64;
    run(&*db.lease().await?, "UPDATE files SET type = ?, size = ? WHERE id = ?", args![found, size, id]).await?;
    Ok((found, size))
}

/// Só quem vê o canal abre o arquivo. Antes de a mensagem ser enviada, só quem o subiu.
async fn require_file(connection: &Connection, user: i64, id: &str) -> Result<Row> {
    let missing = || fail(StatusCode::NOT_FOUND, "Arquivo não encontrado.");
    let sql = "SELECT channel_id, uploader_id, message_id, type, size FROM files WHERE id = ? AND size > 0";
    let file = one(connection, sql, args![id]).await?.ok_or_else(missing)?;
    let access = Access::of_channel(connection, user, int(&file, "channel_id")).await;
    access.map_err(|error| if error.status == StatusCode::NOT_FOUND { missing() } else { error })?;
    if file["message_id"].is_null() && int(&file, "uploader_id") != user {
        return Err(missing());
    }
    Ok(file)
}

pub async fn save_preview(connection: &Connection, user: i64, id: &str, data: Vec<u8>) -> Result<()> {
    if data.len() > MAX_PREVIEW || !matches!(kind(&data), "image/png" | "image/jpeg") {
        return Err(fail(StatusCode::BAD_REQUEST, "A foto reduzida é inválida."));
    }
    let sql = "UPDATE files SET preview = ? WHERE id = ? AND uploader_id = ? AND message_id IS NULL";
    if run(connection, sql, args![data, id, user]).await? != 1 {
        return Err(fail(StatusCode::NOT_FOUND, "Arquivo não encontrado."));
    }
    Ok(())
}

pub async fn send_preview(connection: &Connection, user: i64, id: &str) -> Result<Response> {
    require_file(connection, user, id).await?;
    let data = blob(connection, "SELECT preview FROM files WHERE id = ?", args![id]).await?;
    let data = data.ok_or_else(|| fail(StatusCode::NOT_FOUND, "Arquivo não encontrado."))?;
    Ok(([(header::CONTENT_TYPE, kind(&data)), (header::CONTENT_DISPOSITION, "attachment")], data).into_response())
}

pub async fn send_file(app: Arc<App>, user: i64, id: String) -> Result<Response> {
    let file = require_file(&*app.db.lease().await?, user, &id).await?;
    // Numa tarefa à parte, quem baixa devagar não segura a vez no banco.
    let (parts, mut ready) = channel(1);
    tokio::spawn(async move {
        for position in 0i64.. {
            let part = part(&app.db, &id, position).await.transpose();
            let Some(part) = part else { return };
            let failed = part.is_err();
            if parts.send(part.map(Bytes::from)).await.is_err() || failed {
                return;
            }
        }
    });
    let headers = [
        (header::CONTENT_TYPE, string(&file, "type").to_owned()),
        (header::CONTENT_LENGTH, int(&file, "size").to_string()),
        (header::CONTENT_DISPOSITION, "attachment".into()),
    ];
    Ok((headers, Body::from_stream(poll_fn(move |context| ready.poll_recv(context)))).into_response())
}

async fn part(db: &Db, id: &str, position: i64) -> std::result::Result<Option<Vec<u8>>, libsql::Error> {
    blob(&*db.lease().await?, "SELECT data FROM file_parts WHERE file_id = ? AND position = ?", args![id, position]).await
}
