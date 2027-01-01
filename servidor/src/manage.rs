use axum::http::StatusCode;
use libsql::Connection;
use serde_json::Value as Json;

use crate::auth::now;
use crate::db::{Row, all, args, begin, int, number, one, run, string};
use crate::errors::{Result, fail, text};
use crate::permissions::{ADMIN, ALL, Access, CONNECT, MANAGE_CHANNELS, MANAGE_MESSAGES, MANAGE_ROLES, SEND, SPEAK, VIEW};

const CHANNEL_PERMS: i64 = VIEW | SEND | MANAGE_MESSAGES | CONNECT | SPEAK;

/// Registro do que a moderação fez. O nome é guardado como estava, para o registro não mudar depois.
pub async fn audit(connection: &Connection, space: i64, actor: i64, action: &str) -> Result<()> {
    let sql = "INSERT INTO audit (space_id, actor_name, action, created_at) SELECT ?, display_name, ?, ? FROM users WHERE id = ?";
    run(connection, sql, args![space, action, now(), actor]).await?;
    Ok(())
}

fn whole(value: Option<&Json>) -> Option<i64> {
    value.and_then(Json::as_i64).filter(|number| *number >= 0)
}

/// Permissões pedidas; ausente vale 0.
fn mask(value: Option<&Json>, allowed: i64, field: &str) -> Result<i64> {
    match value {
        None | Some(Json::Null) => Ok(0),
        value => whole(value)
            .filter(|perms| perms & !allowed == 0)
            .ok_or_else(|| fail(StatusCode::BAD_REQUEST, format!("O campo {field} tem uma permissão inválida."))),
    }
}

/// Posição pedida, ou nada se o pedido não fala dela.
fn index(value: Option<&Json>) -> Result<Option<usize>> {
    if value.is_none() {
        return Ok(None);
    }
    let position = whole(value).and_then(|position| usize::try_from(position).ok());
    position.map(Some).ok_or_else(|| fail(StatusCode::BAD_REQUEST, "A posição informada é inválida."))
}

/// Move um item e renumera a lista a partir de `first`.
async fn reorder(connection: &Connection, table: &str, mut ids: Vec<i64>, id: i64, to: usize, first: i64) -> Result<()> {
    ids.retain(|other| *other != id);
    ids.insert(to.min(ids.len()), id);
    let sql = format!(
        "UPDATE {table} SET position = (SELECT key FROM json_each(?1) WHERE value = {table}.id) + ?2
         WHERE id IN (SELECT value FROM json_each(?1))"
    );
    run(connection, &sql, args![Json::from(ids).to_string(), first]).await?;
    Ok(())
}

async fn ids(connection: &Connection, sql: &str, space: i64) -> Result<Vec<i64>> {
    Ok(all(connection, sql, args![space]).await?.iter().map(|row| int(row, "id")).collect())
}

/// O texto do pedido, ou o que já estava guardado.
fn text_or(body: &Row, saved: &Row, field: &str, max: usize) -> Result<String> {
    match body.get("name") {
        None => Ok(string(saved, "name").to_owned()),
        name => text(name, field, max),
    }
}

// Servidor

pub async fn rename_space(connection: &Connection, user: i64, space: i64, body: &Row) -> Result<()> {
    Access::of_space(connection, user, space).await?.require(user, ADMIN)?;
    let name = text(body.get("name"), "nome do servidor", 60)?;
    run(connection, "UPDATE spaces SET name = ? WHERE id = ?", args![name.as_str(), space]).await?;
    audit(connection, space, user, &format!("mudou o nome do servidor para {name}")).await
}

async fn require_owner(connection: &Connection, user: i64, space: i64) -> Result<Access> {
    let access = Access::of_space(connection, user, space).await?;
    if access.owner != user {
        return Err(fail(StatusCode::FORBIDDEN, "Só o dono do servidor pode fazer isso."));
    }
    Ok(access)
}

/// Devolve quem estava no servidor, para avisar.
pub async fn delete_space(connection: &Connection, user: i64, space: i64) -> Result<Vec<i64>> {
    let access = require_owner(connection, user, space).await?;
    run(connection, "DELETE FROM spaces WHERE id = ?", args![space]).await?;
    Ok(access.members())
}

fn require_target(access: &Access, target: i64) -> Result<()> {
    if access.is_member(target) {
        return Ok(());
    }
    Err(fail(StatusCode::NOT_FOUND, "Essa pessoa não está no servidor."))
}

/// Só se mexe com quem está no servidor e abaixo de quem pede. Ninguém está abaixo de si mesmo.
pub fn require_lower(access: &Access, user: i64, target: i64) -> Result<()> {
    require_target(access, target)?;
    if access.rank(target) >= access.rank(user) {
        return Err(fail(StatusCode::FORBIDDEN, "Essa pessoa está no mesmo nível ou acima de você."));
    }
    Ok(())
}

pub async fn transfer_space(connection: &Connection, user: i64, space: i64, body: &Row) -> Result<()> {
    let access = require_owner(connection, user, space).await?;
    let target = whole(body.get("userId")).unwrap_or(0);
    require_target(&access, target)?;
    if one(connection, "SELECT 1 FROM users WHERE id = ? AND bot = 0", args![target]).await?.is_none() {
        return Err(fail(StatusCode::BAD_REQUEST, "Um robô não pode ser dono do servidor."));
    }
    run(connection, "UPDATE spaces SET owner_id = ? WHERE id = ?", args![target, space]).await?;
    audit(connection, space, user, "transferiu o servidor").await
}

/// Devolve quem estava no servidor, para avisar.
pub async fn leave_space(connection: &Connection, user: i64, space: i64) -> Result<Vec<i64>> {
    let access = Access::of_space(connection, user, space).await?;
    if access.owner == user {
        return Err(fail(StatusCode::BAD_REQUEST, "Transfira o servidor para outra pessoa ou apague-o antes de sair."));
    }
    run(connection, "DELETE FROM members WHERE space_id = ? AND user_id = ?", args![space, user]).await?;
    Ok(access.members())
}

// Categorias e canais

async fn category_of(connection: &Connection, space: i64, value: Option<&Json>) -> Result<Option<i64>> {
    if matches!(value, None | Some(Json::Null)) {
        return Ok(None);
    }
    let id = whole(value).unwrap_or(0);
    if one(connection, "SELECT 1 FROM categories WHERE id = ? AND space_id = ?", args![id, space]).await?.is_none() {
        return Err(fail(StatusCode::BAD_REQUEST, "Essa categoria não existe neste servidor."));
    }
    Ok(Some(id))
}

pub async fn create_category(connection: &Connection, user: i64, space: i64, body: &Row) -> Result<Option<Row>> {
    Access::of_space(connection, user, space).await?.require(user, MANAGE_CHANNELS)?;
    let name = text(body.get("name"), "nome da categoria", 60)?;
    let sql = "INSERT INTO categories (space_id, name, position) VALUES (?1, ?2, (SELECT COUNT(*) FROM categories WHERE space_id = ?1)) RETURNING *";
    Ok(one(connection, sql, args![space, name]).await?)
}

async fn require_category(connection: &Connection, user: i64, id: i64) -> Result<Row> {
    let missing = || fail(StatusCode::NOT_FOUND, "Categoria não encontrada.");
    let category = one(connection, "SELECT * FROM categories WHERE id = ?", args![id]).await?.ok_or_else(missing)?;
    Access::of_space(connection, user, int(&category, "space_id")).await?.require(user, MANAGE_CHANNELS)?;
    Ok(category)
}

pub async fn update_category(connection: &Connection, user: i64, id: i64, body: &Row) -> Result<i64> {
    let category = require_category(connection, user, id).await?;
    let space = int(&category, "space_id");
    let name = text_or(body, &category, "nome da categoria", 60)?;
    let position = index(body.get("position"))?;
    let tx = begin(connection).await?;
    run(&tx, "UPDATE categories SET name = ? WHERE id = ?", args![name, id]).await?;
    if let Some(position) = position {
        let order = ids(&tx, "SELECT id FROM categories WHERE space_id = ? ORDER BY position, id", space).await?;
        reorder(&tx, "categories", order, id, position, 0).await?;
    }
    tx.commit().await?;
    Ok(space)
}

pub async fn delete_category(connection: &Connection, user: i64, id: i64) -> Result<i64> {
    let category = require_category(connection, user, id).await?;
    run(connection, "DELETE FROM categories WHERE id = ?", args![id]).await?;
    Ok(int(&category, "space_id"))
}

pub async fn create_channel(connection: &Connection, user: i64, space: i64, body: &Row) -> Result<Row> {
    Access::of_space(connection, user, space).await?.require(user, MANAGE_CHANNELS)?;
    let kind = body.get("kind").and_then(Json::as_str).unwrap_or_default();
    if !["text", "news", "voice"].contains(&kind) {
        return Err(fail(StatusCode::BAD_REQUEST, "Escolha o tipo do canal: texto, avisos ou voz."));
    }
    let name = text(body.get("name"), "nome do canal", 60)?;
    let category = category_of(connection, space, body.get("categoryId")).await?;
    let sql = "INSERT INTO channels (space_id, category_id, kind, name, position)
       VALUES (?1, ?2, ?3, ?4, (SELECT COUNT(*) FROM channels WHERE space_id = ?1)) RETURNING *";
    let channel = one(connection, sql, args![space, category, kind, name.as_str()]).await?.unwrap_or_default();
    audit(connection, space, user, &format!("criou o canal {name}")).await?;
    Ok(channel)
}

/// Canal que a pessoa vê e, junto, as permissões do servidor dele.
pub async fn require_channel(connection: &Connection, user: i64, id: i64) -> Result<(Access, Row)> {
    let access = Access::of_channel(connection, user, id).await?;
    let channel = one(connection, "SELECT * FROM channels WHERE id = ?", args![id]).await?.unwrap_or_default();
    Ok((access, channel))
}

pub async fn update_channel(connection: &Connection, user: i64, id: i64, body: &Row) -> Result<i64> {
    let (access, channel) = require_channel(connection, user, id).await?;
    access.require(user, MANAGE_CHANNELS)?;
    let name = text_or(body, &channel, "nome do canal", 60)?;
    let category = match body.get("categoryId") {
        None => channel.get("category_id").and_then(Json::as_i64),
        value => category_of(connection, access.id, value).await?,
    };
    let position = index(body.get("position"))?;
    let tx = begin(connection).await?;
    run(&tx, "UPDATE channels SET name = ?, category_id = ? WHERE id = ?", args![name.as_str(), category, id]).await?;
    if let Some(position) = position {
        let order = ids(&tx, "SELECT id FROM channels WHERE space_id = ? ORDER BY position, id", access.id).await?;
        // A pessoa conta só os canais que vê; os escondidos dela ficam onde estão.
        let visible: Vec<usize> = (0..order.len()).filter(|at| access.can(user, order[*at], VIEW)).collect();
        let to = visible.get(position).or(visible.last()).copied().unwrap_or(0);
        reorder(&tx, "channels", order, id, to, 0).await?;
    }
    audit(&tx, access.id, user, &format!("mudou o canal {name}")).await?;
    tx.commit().await?;
    Ok(access.id)
}

pub async fn delete_channel(connection: &Connection, user: i64, id: i64) -> Result<i64> {
    let (access, channel) = require_channel(connection, user, id).await?;
    access.require(user, MANAGE_CHANNELS)?;
    run(connection, "DELETE FROM channels WHERE id = ?", args![id]).await?;
    audit(connection, access.id, user, &format!("apagou o canal {}", string(&channel, "name"))).await?;
    Ok(access.id)
}

// Cargos

/// Só se concede ou retira uma permissão que se tem.
fn require_own_bits(own: i64, changed: i64) -> Result<()> {
    if changed & !own != 0 {
        return Err(fail(StatusCode::FORBIDDEN, "Você só pode mudar permissões que você também tem."));
    }
    Ok(())
}

fn role_color(value: Option<&Json>) -> Result<Option<String>> {
    match value {
        None | Some(Json::Null) => Ok(None),
        value => value
            .and_then(Json::as_str)
            .filter(|color| color.len() == 7 && color.starts_with('#') && color[1..].bytes().all(|digit| digit.is_ascii_hexdigit()))
            .map(|color| Some(color.to_lowercase()))
            .ok_or_else(|| fail(StatusCode::BAD_REQUEST, "A cor do cargo é inválida.")),
    }
}

pub async fn create_role(connection: &Connection, user: i64, space: i64, body: &Row) -> Result<Row> {
    let access = Access::of_space(connection, user, space).await?;
    access.require(user, MANAGE_ROLES)?;
    if access.rank(user) < 1 {
        return Err(fail(StatusCode::FORBIDDEN, "Você precisa ter um cargo para criar outros."));
    }
    let perms = mask(body.get("perms"), ALL, "permissões")?;
    require_own_bits(access.in_space(user), perms)?;
    let name = text(body.get("name"), "nome do cargo", 40)?;
    let color = role_color(body.get("color"))?;
    let tx = begin(connection).await?;
    run(&tx, "UPDATE roles SET position = position + 1 WHERE space_id = ? AND everyone = 0", args![space]).await?;
    let sql = "INSERT INTO roles (space_id, name, color, position, perms) VALUES (?, ?, ?, 1, ?) RETURNING *";
    let role = one(&tx, sql, args![space, name.as_str(), color, perms]).await?.unwrap_or_default();
    audit(&tx, space, user, &format!("criou o cargo {name}")).await?;
    tx.commit().await?;
    Ok(role)
}

async fn require_role(connection: &Connection, user: i64, id: i64) -> Result<(Access, Row)> {
    let missing = || fail(StatusCode::NOT_FOUND, "Cargo não encontrado.");
    let role = one(connection, "SELECT * FROM roles WHERE id = ?", args![id]).await?.ok_or_else(missing)?;
    let access = Access::of_space(connection, user, int(&role, "space_id")).await?;
    access.require(user, MANAGE_ROLES)?;
    if int(&role, "position") >= access.rank(user) {
        return Err(fail(StatusCode::FORBIDDEN, "Esse cargo está no mesmo nível ou acima do seu."));
    }
    Ok((access, role))
}

pub async fn update_role(connection: &Connection, user: i64, id: i64, body: &Row) -> Result<i64> {
    let (access, role) = require_role(connection, user, id).await?;
    let before = int(&role, "perms");
    let perms = if body.contains_key("perms") { mask(body.get("perms"), ALL, "permissões")? } else { before };
    require_own_bits(access.in_space(user), perms ^ before)?;
    let name = text_or(body, &role, "nome do cargo", 40)?;
    let color = if body.contains_key("color") { role_color(body.get("color"))? } else { role_color(role.get("color"))? };
    let position = index(body.get("position"))?;
    if position.is_some_and(|to| int(&role, "everyone") == 1 || to < 1 || to as i64 >= access.rank(user)) {
        return Err(fail(StatusCode::FORBIDDEN, "Você não pode mover o cargo para essa posição."));
    }
    let tx = begin(connection).await?;
    run(&tx, "UPDATE roles SET name = ?, color = ?, perms = ? WHERE id = ?", args![name.as_str(), color, perms, id]).await?;
    if let Some(position) = position {
        let order = ids(&tx, "SELECT id FROM roles WHERE space_id = ? AND everyone = 0 ORDER BY position, id", access.id).await?;
        reorder(&tx, "roles", order, id, position - 1, 1).await?;
    }
    audit(&tx, access.id, user, &format!("mudou o cargo {name}")).await?;
    tx.commit().await?;
    Ok(access.id)
}

pub async fn delete_role(connection: &Connection, user: i64, id: i64) -> Result<i64> {
    let (access, role) = require_role(connection, user, id).await?;
    if int(&role, "everyone") == 1 {
        return Err(fail(StatusCode::BAD_REQUEST, "O cargo Todos não pode ser apagado."));
    }
    let tx = begin(connection).await?;
    run(&tx, "DELETE FROM overrides WHERE target = 'role' AND target_id = ?", args![id]).await?;
    run(&tx, "DELETE FROM roles WHERE id = ?", args![id]).await?;
    audit(&tx, access.id, user, &format!("apagou o cargo {}", string(&role, "name"))).await?;
    tx.commit().await?;
    Ok(access.id)
}

pub async fn set_member_role(connection: &Connection, user: i64, id: i64, target: i64, has: bool) -> Result<i64> {
    let (access, role) = require_role(connection, user, id).await?;
    if int(&role, "everyone") == 1 {
        return Err(fail(StatusCode::BAD_REQUEST, "O cargo Todos já vale para o servidor inteiro."));
    }
    require_target(&access, target)?;
    require_own_bits(access.in_space(user), int(&role, "perms"))?;
    if has {
        run(connection, "INSERT OR IGNORE INTO member_roles VALUES (?, ?, ?)", args![id, access.id, target]).await?;
    } else {
        run(connection, "DELETE FROM member_roles WHERE role_id = ? AND user_id = ?", args![id, target]).await?;
    }
    let person = one(connection, "SELECT display_name FROM users WHERE id = ?", args![target]).await?.unwrap_or_default();
    let (role, person) = (string(&role, "name"), string(&person, "display_name"));
    let action = if has { format!("deu o cargo {role} a {person}") } else { format!("tirou o cargo {role} de {person}") };
    audit(connection, access.id, user, &action).await?;
    Ok(access.id)
}

// Exceções por canal

pub async fn list_overrides(connection: &Connection, user: i64, channel: i64) -> Result<Vec<Row>> {
    Access::of_channel(connection, user, channel).await?.require(user, MANAGE_ROLES)?;
    Ok(all(connection, "SELECT target, target_id, allow, deny FROM overrides WHERE channel_id = ?", args![channel]).await?)
}

pub async fn set_override(connection: &Connection, user: i64, id: i64, body: &Row) -> Result<i64> {
    let (access, channel) = require_channel(connection, user, id).await?;
    access.require(user, MANAGE_ROLES)?;
    let target = whole(body.get("targetId")).unwrap_or(0);
    let kind = body.get("target").and_then(Json::as_str).unwrap_or_default();
    match kind {
        "role" => {
            if require_role(connection, user, target).await?.0.id != access.id {
                return Err(fail(StatusCode::NOT_FOUND, "Cargo não encontrado."));
            }
        }
        "user" => require_lower(&access, user, target)?,
        _ => return Err(fail(StatusCode::BAD_REQUEST, "A exceção precisa ser de um cargo ou de uma pessoa.")),
    }
    let allow = mask(body.get("allow"), CHANNEL_PERMS, "permitir")?;
    let deny = mask(body.get("deny"), CHANNEL_PERMS, "negar")?;
    if allow & deny != 0 {
        return Err(fail(StatusCode::BAD_REQUEST, "A mesma permissão não pode ser permitida e negada."));
    }
    let sql = "SELECT allow, deny FROM overrides WHERE channel_id = ? AND target = ? AND target_id = ?";
    let before = one(connection, sql, args![id, kind, target]).await?;
    let changed = (number(&before, "allow") ^ allow) | (number(&before, "deny") ^ deny);
    require_own_bits(access.in_channel(user, id), changed)?;
    if allow | deny != 0 {
        run(connection, "INSERT OR REPLACE INTO overrides VALUES (?, ?, ?, ?, ?)", args![id, kind, target, allow, deny]).await?;
    } else {
        run(connection, "DELETE FROM overrides WHERE channel_id = ? AND target = ? AND target_id = ?", args![id, kind, target]).await?;
    }
    audit(connection, access.id, user, &format!("mudou o acesso ao canal {}", string(&channel, "name"))).await?;
    Ok(access.id)
}
