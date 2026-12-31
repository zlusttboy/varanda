//! Fotos de perfil, ícone e capa do servidor e emojis próprios. Ficam no banco, e gatilhos apagam a imagem trocada.

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use libsql::Connection;

use crate::auth::new_token;
use crate::db::{Row, all, args, blob, int, number, one, run, string};
use crate::errors::{Result, fail};
use crate::files::kind;
use crate::manage::audit;
use crate::permissions::{ADMIN, Access, MANAGE_CHANNELS};

/// O app já manda reduzida.
const MAX_IMAGE: usize = 1000 * 1000;
/// De emojis e, à parte, de figurinhas.
const MAX_EMOJIS: i64 = 100;

fn check(data: &[u8]) -> Result<&'static str> {
    if data.len() > MAX_IMAGE {
        return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, "A imagem passa de 1 MB."));
    }
    match kind(data) {
        found if found.starts_with("image/") => Ok(found),
        _ => Err(fail(StatusCode::BAD_REQUEST, "Escolha uma imagem PNG, JPEG, GIF ou WebP.")),
    }
}

async fn save(connection: &Connection, data: Vec<u8>) -> Result<String> {
    let (found, id) = (check(&data)?, new_token()?);
    run(connection, "INSERT INTO images VALUES (?, ?, ?)", args![id.as_str(), found, data]).await?;
    Ok(id)
}

/// O endereço é sorteado e só aparece para quem vê a pessoa ou o servidor.
pub async fn send_image(connection: &Connection, id: &str) -> Result<Response> {
    let data = blob(connection, "SELECT data FROM images WHERE id = ?", args![id]).await?;
    let data = data.ok_or_else(|| fail(StatusCode::NOT_FOUND, "Imagem não encontrada."))?;
    Ok(([(header::CONTENT_TYPE, kind(&data)), (header::CONTENT_DISPOSITION, "attachment")], data).into_response())
}

/// Sem `data`, tira a foto. Devolve o endereço da nova.
pub async fn set_avatar(connection: &Connection, user: i64, data: Option<Vec<u8>>) -> Result<Option<String>> {
    let image = match data {
        Some(data) => Some(save(connection, data).await?),
        None => None,
    };
    run(connection, "UPDATE users SET avatar = ? WHERE id = ?", args![image.clone(), user]).await?;
    Ok(image)
}

/// A capa do cartão da pessoa.
pub async fn set_banner(connection: &Connection, user: i64, data: Option<Vec<u8>>) -> Result<()> {
    let image = match data {
        Some(data) => Some(save(connection, data).await?),
        None => None,
    };
    run(connection, "UPDATE users SET banner = ? WHERE id = ?", args![image, user]).await?;
    Ok(())
}

/// Todos que podem ver a foto da pessoa, ela inclusive.
pub async fn acquaintances(connection: &Connection, user: i64) -> Result<Vec<i64>> {
    let sql = "SELECT ?1 AS id UNION SELECT b.user_id FROM members a JOIN members b ON b.space_id = a.space_id WHERE a.user_id = ?1
       UNION SELECT iif(low_id = ?1, high_id, low_id) FROM friendships WHERE low_id = ?1 OR high_id = ?1";
    Ok(all(connection, sql, args![user]).await?.iter().map(|row| int(row, "id")).collect())
}

/// Imagem que o servidor mostra.
#[derive(Clone, Copy)]
pub enum Part {
    Icon,
    Cover,
}

pub async fn set_space_image(connection: &Connection, user: i64, space: i64, part: Part, data: Option<Vec<u8>>) -> Result<()> {
    Access::of_space(connection, user, space).await?.require(user, ADMIN)?;
    let (sql, what) = match part {
        Part::Icon => ("UPDATE spaces SET icon = ? WHERE id = ?", "o ícone"),
        Part::Cover => ("UPDATE spaces SET cover = ? WHERE id = ?", "a capa"),
    };
    let image = match data {
        Some(data) => Some(save(connection, data).await?),
        None => None,
    };
    let verb = if image.is_some() { "trocou" } else { "tirou" };
    run(connection, sql, args![image, space]).await?;
    audit(connection, space, user, &format!("{verb} {what} do servidor")).await
}

/// Figurinha é um emoji que só aparece grande e sozinho na mensagem.
pub async fn add_emoji(connection: &Connection, user: i64, space: i64, name: &str, sticker: bool, data: Vec<u8>) -> Result<()> {
    Access::of_space(connection, user, space).await?.require(user, MANAGE_CHANNELS)?;
    let name = name.trim().to_lowercase();
    let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    if !(2..=32).contains(&name.len()) || !name.chars().all(valid) {
        return Err(fail(StatusCode::BAD_REQUEST, "O nome precisa ter de 2 a 32 letras sem acento, números ou _."));
    }
    check(&data)?;
    if one(connection, "SELECT 1 FROM emojis WHERE space_id = ? AND name = ?", args![space, name.as_str()]).await?.is_some() {
        return Err(fail(StatusCode::CONFLICT, "Já existe um emoji ou uma figurinha com esse nome."));
    }
    if number(&one(connection, "SELECT COUNT(*) AS n FROM emojis WHERE space_id = ? AND sticker = ?", args![space, i64::from(sticker)]).await?, "n") >= MAX_EMOJIS {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Um servidor tem até {MAX_EMOJIS} {}.", if sticker { "figurinhas" } else { "emojis" })));
    }
    let image = save(connection, data).await?;
    run(connection, "INSERT INTO emojis (space_id, name, image, sticker) VALUES (?, ?, ?, ?)", args![space, name.as_str(), image, i64::from(sticker)]).await?;
    audit(connection, space, user, &format!("criou {} :{name}:", thing(sticker))).await
}

fn thing(sticker: bool) -> &'static str {
    if sticker { "a figurinha" } else { "o emoji" }
}

/// Devolve o servidor dele.
pub async fn delete_emoji(connection: &Connection, user: i64, id: i64) -> Result<i64> {
    let missing = || fail(StatusCode::NOT_FOUND, "Emoji não encontrado.");
    let emoji: Row = one(connection, "SELECT space_id, name, sticker FROM emojis WHERE id = ?", args![id]).await?.ok_or_else(missing)?;
    let space = int(&emoji, "space_id");
    let access = Access::of_space(connection, user, space).await.map_err(|_| missing())?;
    access.require(user, MANAGE_CHANNELS)?;
    run(connection, "DELETE FROM emojis WHERE id = ?", args![id]).await?;
    audit(connection, space, user, &format!("apagou {} :{}:", thing(int(&emoji, "sticker") == 1), string(&emoji, "name"))).await?;
    Ok(space)
}
