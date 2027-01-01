use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use axum::body::{Body as Payload, Bytes};
use axum::extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Path, Query, Request, State, WebSocketUpgrade};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use libsql::Connection;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::auth::{self, Limit};
use crate::db::{Db, Row, all, args, int};
use crate::errors::{HttpError, Result, fail, text};
use crate::files;
use crate::images::{self, Part};
use crate::messages::{self, Seen};
use crate::realtime::{self, Hub};
use crate::voice::{self, Voice};
use crate::permissions::Access;
use crate::program::{self, Program};
use crate::{alerts, later, manage, moderation, people, spaces};

pub const MAX_BODY: usize = 1024 * 1024;

pub struct App {
    pub db: Db,
    pub origin: String,
    /// Código que a primeira conta precisa informar. Sem ele, ela entra direto, o que só serve para experimentar.
    pub first_invite: Option<String>,
    /// Lugares para quem espera a conferência da senha.
    pub entering: Semaphore,
    pub attempts: Limit,
    pub sieges: Limit,
    pub strangers: Limit,
    pub hooks: Limit,
    pub hub: Hub,
    /// Quando há algo agendado ou a lembrar. 0 manda conferir já.
    pub due: AtomicI64,
    /// Sem LiveKit configurado, não há chamadas.
    pub voice: Option<Voice>,
    /// Versão do app que os outros recebem.
    pub program: Option<Program>,
}

impl App {
    fn secure(&self) -> bool {
        self.origin.starts_with("https:")
    }
}

type Shared = State<Arc<App>>;

/// Corpo do pedido: vazio ou um objeto JSON de até 1 MB.
struct Body(Row);

impl<S: Send + Sync> FromRequest<S> for Body {
    type Rejection = HttpError;

    async fn from_request(req: Request, state: &S) -> Result<Self> {
        let bytes = Bytes::from_request(req, state).await.map_err(|error| match error.status() {
            StatusCode::PAYLOAD_TOO_LARGE => fail(StatusCode::PAYLOAD_TOO_LARGE, "O conteúdo enviado é grande demais."),
            status => fail(status, "O conteúdo enviado não chegou inteiro. Tente de novo."),
        })?;
        if bytes.is_empty() {
            return Ok(Body(Row::new()));
        }
        match serde_json::from_slice(&bytes) {
            Ok(Value::Object(body)) => Ok(Body(body)),
            Ok(_) => Err(fail(StatusCode::BAD_REQUEST, "O conteúdo enviado precisa ser um objeto JSON.")),
            Err(_) => Err(fail(StatusCode::BAD_REQUEST, "O conteúdo enviado não é um JSON válido.")),
        }
    }
}

/// Quem fez o pedido, pessoa ou robô. Usar isto na rota já exige que tenha entrado.
struct Anyone(Row);

impl Anyone {
    fn id(&self) -> i64 {
        int(&self.0, "id")
    }
}

impl FromRequestParts<Arc<App>> for Anyone {
    type Rejection = HttpError;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self> {
        auth::require_user(&app.db, &parts.headers).await.map(Anyone)
    }
}

/// Pessoa que fez o pedido. Conta, amigos, convites, chamadas e ajustes do servidor não são para robôs.
struct User(Row);

impl User {
    fn id(&self) -> i64 {
        int(&self.0, "id")
    }
}

impl FromRequestParts<Arc<App>> for User {
    type Rejection = HttpError;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self> {
        let Anyone(user) = Anyone::from_request_parts(parts, app).await?;
        if int(&user, "bot") == 1 {
            return Err(fail(StatusCode::FORBIDDEN, "Robôs não podem usar esta função."));
        }
        Ok(User(user))
    }
}

fn with_cookie(status: StatusCode, cookie: String, body: Value) -> Response {
    (status, [(header::SET_COOKIE, cookie)], Json(body)).into_response()
}

fn created(body: Value) -> Response {
    (StatusCode::CREATED, Json(body)).into_response()
}

fn done() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn members_of(connection: &Connection, space: i64) -> Result<Vec<i64>> {
    let members = all(connection, "SELECT user_id FROM members WHERE space_id = ?", args![space]).await?;
    Ok(members.iter().map(|row| int(row, "user_id")).collect())
}

/// Avisa quem está no servidor que ele mudou; cada app busca de novo só o que pode ver.
async fn changed(app: &App, connection: &Connection, space: i64) -> Result<Json<Value>> {
    let members = members_of(connection, space).await?;
    Ok(told(app, &members, space))
}

fn told(app: &App, members: &[i64], space: i64) -> Json<Value> {
    app.hub.publish(members, json!({ "type": "space.changed", "spaceId": space }));
    done()
}

async fn not_found() -> HttpError {
    fail(StatusCode::NOT_FOUND, "Não encontrado.")
}

/// Diz também que versão do app o servidor oferece, para conferir de fora se ela subiu.
async fn health(State(app): Shared) -> Json<Value> {
    match &app.program {
        Some(program) => Json(json!({ "ok": true, "build": program.info["build"] })),
        None => done(),
    }
}

async fn start_session(app: &App, user: i64, body: &Row) -> Result<String> {
    let device = body.get("device").and_then(Value::as_str).unwrap_or_default();
    auth::start_session(&app.db, user, device, &app.hub.sessions(user), app.secure()).await
}

async fn register(State(app): Shared, Body(body): Body) -> Result<Response> {
    let user = auth::register(&app.db, &app.entering, app.first_invite.as_deref(), &body).await?;
    let cookie = start_session(&app, int(&user, "id"), &body).await?;
    let connection = app.db.lease().await?;
    for space in all(&connection, "SELECT space_id FROM members WHERE user_id = ?", args![int(&user, "id")]).await? {
        let _ = changed(&app, &connection, int(&space, "space_id")).await?;
    }
    Ok(with_cookie(StatusCode::CREATED, cookie, json!({ "user": user })))
}

async fn login(State(app): Shared, headers: HeaderMap, Body(body): Body) -> Result<Response> {
    let user = auth::login(&app.db, &app.entering, &app.attempts, &app.sieges, &auth::caller(&headers).unwrap_or_default(), &body).await?;
    let cookie = start_session(&app, int(&user, "id"), &body).await?;
    Ok(with_cookie(StatusCode::OK, cookie, json!({ "user": user })))
}

async fn logout(State(app): Shared, headers: HeaderMap) -> Result<Response> {
    let cookie = auth::end_session(&app.db, &headers, app.secure()).await?;
    realtime::drop_ended(&app).await?;
    Ok(with_cookie(StatusCode::OK, cookie, json!({ "ok": true })))
}

async fn me(Anyone(user): Anyone) -> Json<Value> {
    Json(json!({ "user": user }))
}

/// Conta a quem conhece a pessoa que o perfil dela mudou. Só ela sabe que está invisível.
async fn profile_changed(app: &App, connection: &Connection, user: &Row) -> Result<()> {
    let id = int(user, "id");
    let event = |mode: &str| {
        json!({
            "type": "person.changed", "userId": id, "avatar": user["avatar"], "display_name": user["display_name"],
            "bio": user["bio"], "status_text": user["status_text"], "mode": mode, "banner": user["banner"], "look": user["look"], "moving": user["moving"],
        })
    };
    let mode = user["mode"].as_str().unwrap_or("online");
    app.hub.publish(&[id], event(mode));
    let mut others = images::acquaintances(connection, id).await?;
    others.retain(|other| *other != id);
    app.hub.publish(&others, event(if mode == "invisible" { "online" } else { mode }));
    Ok(())
}

async fn change_me(State(app): Shared, user: User, Body(body): Body) -> Result<Json<Value>> {
    let changed = {
        let connection = app.db.lease().await?;
        let changed = auth::change_me(&connection, user.id(), &body).await?;
        profile_changed(&app, &connection, &changed).await?;
        changed
    };
    let hidden = changed["mode"] == "invisible";
    if app.hub.hide(user.id(), hidden) == (true, true) {
        realtime::announce(&app, user.id(), !hidden).await;
    }
    Ok(Json(json!({ "user": changed })))
}

async fn avatar(app: &App, user: i64, data: Option<Vec<u8>>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let avatar = images::set_avatar(&connection, user, data).await?;
    profile_changed(app, &connection, &auth::user_by_id(&connection, user).await?).await?;
    let moving = auth::user_by_id(&connection, user).await?["moving"].clone();
    Ok(Json(json!({ "avatar": avatar, "moving": moving })))
}

async fn banner(app: &App, user: i64, data: Option<Vec<u8>>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    images::set_banner(&connection, user, data).await?;
    let user = auth::user_by_id(&connection, user).await?;
    profile_changed(app, &connection, &user).await?;
    Ok(Json(json!({ "banner": user["banner"], "moving": user["moving"] })))
}

async fn set_banner(State(app): Shared, user: User, body: Bytes) -> Result<Json<Value>> {
    banner(&app, user.id(), Some(body.into())).await
}

async fn drop_banner(State(app): Shared, user: User) -> Result<Json<Value>> {
    banner(&app, user.id(), None).await
}

async fn set_avatar(State(app): Shared, user: User, body: Bytes) -> Result<Json<Value>> {
    avatar(&app, user.id(), Some(body.into())).await
}

async fn drop_avatar(State(app): Shared, user: User) -> Result<Json<Value>> {
    avatar(&app, user.id(), None).await
}

async fn send_image(State(app): Shared, _user: Anyone, Path(id): Path<String>) -> Result<Response> {
    images::send_image(&*app.db.lease().await?, &id).await
}

async fn change_password(State(app): Shared, User(user): User, headers: HeaderMap, Body(body): Body) -> Result<Json<Value>> {
    auth::change_password(&app.db, &app.attempts, &user, &headers, &body).await?;
    realtime::drop_ended(&app).await?;
    Ok(done())
}

async fn list_sessions(State(app): Shared, user: User, headers: HeaderMap) -> Result<Json<Value>> {
    let sessions = auth::list_sessions(&*app.db.lease().await?, user.id(), &headers).await?;
    Ok(Json(json!({ "sessions": sessions })))
}

async fn drop_session(State(app): Shared, user: User, Path(id): Path<i64>, headers: HeaderMap) -> Result<Json<Value>> {
    auth::drop_sessions(&*app.db.lease().await?, user.id(), &headers, Some(id)).await?;
    realtime::drop_ended(&app).await?;
    Ok(done())
}

async fn drop_other_sessions(State(app): Shared, user: User, headers: HeaderMap) -> Result<Json<Value>> {
    auth::drop_sessions(&*app.db.lease().await?, user.id(), &headers, None).await?;
    realtime::drop_ended(&app).await?;
    Ok(done())
}

async fn create_reset(State(app): Shared, User(user): User, Path(id): Path<i64>) -> Result<Response> {
    let code = auth::create_reset(&app.db, &user, id).await?;
    Ok(created(json!({ "code": code })))
}

async fn reset(State(app): Shared, Body(body): Body) -> Result<Response> {
    let user_id = auth::reset_password(&app.db, &body).await?;
    realtime::drop_ended(&app).await?;
    let cookie = start_session(&app, user_id, &body).await?;
    Ok(with_cookie(StatusCode::OK, cookie, json!({ "ok": true })))
}

// Servidores

async fn list_spaces(State(app): Shared, user: Anyone) -> Result<Json<Value>> {
    let spaces = spaces::list_spaces(&*app.db.lease().await?, user.id()).await?;
    Ok(Json(json!({ "spaces": spaces })))
}

async fn create_space(State(app): Shared, user: User, Body(body): Body) -> Result<Response> {
    let space = spaces::create_space(&*app.db.lease().await?, user.id(), &body).await?;
    Ok(created(json!({ "space": space })))
}

async fn get_space(State(app): Shared, user: Anyone, Path(id): Path<i64>) -> Result<Json<Value>> {
    let mut detail = spaces::get_space(&*app.db.lease().await?, user.id(), id).await?;
    // Só os canais que a pessoa vê vêm em `channels`.
    let seen = |channel: i64| detail["channels"].as_array().is_some_and(|rows| rows.iter().any(|row| row["id"] == channel));
    let voice: Vec<Value> = app.hub.calls().into_iter().filter(|(channel, _)| seen(*channel)).flat_map(|(_, people)| people).collect();
    detail["voice"] = voice.into();
    let statuses = app.hub.statuses();
    for channel in detail["channels"].as_array_mut().into_iter().flatten() {
        if let Some(status) = channel["id"].as_i64().and_then(|id| statuses.get(&id)) {
            channel["status"] = status.as_str().into();
        }
    }
    Ok(Json(detail))
}

async fn create_invite(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Response> {
    let code = spaces::create_invite(&*app.db.lease().await?, user.id(), id, &body).await?;
    Ok(created(json!({ "code": code })))
}

async fn accept_invite(State(app): Shared, user: User, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = spaces::accept_invite(&connection, user.id(), &body).await?;
    let _ = changed(&app, &connection, space).await?;
    app.hub.meet(&members_of(&connection, space).await?);
    Ok(Json(json!({ "spaceId": space })))
}

async fn rename_space(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    manage::rename_space(&connection, user.id(), id, &body).await?;
    changed(&app, &connection, id).await
}

async fn space_image(app: &App, user: i64, id: i64, part: Part, data: Option<Vec<u8>>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    images::set_space_image(&connection, user, id, part, data).await?;
    changed(app, &connection, id).await
}

async fn set_icon(State(app): Shared, user: User, Path(id): Path<i64>, body: Bytes) -> Result<Json<Value>> {
    space_image(&app, user.id(), id, Part::Icon, Some(body.into())).await
}

async fn drop_icon(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    space_image(&app, user.id(), id, Part::Icon, None).await
}

async fn set_cover(State(app): Shared, user: User, Path(id): Path<i64>, body: Bytes) -> Result<Json<Value>> {
    space_image(&app, user.id(), id, Part::Cover, Some(body.into())).await
}

async fn drop_cover(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    space_image(&app, user.id(), id, Part::Cover, None).await
}

async fn add_emoji(State(app): Shared, user: User, Path(id): Path<i64>, Query(query): Query<HashMap<String, String>>, body: Bytes) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    images::add_emoji(&connection, user.id(), id, query.get("name").map_or("", String::as_str), query.contains_key("sticker"), body.into()).await?;
    changed(&app, &connection, id).await
}

async fn delete_emoji(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = images::delete_emoji(&connection, user.id(), id).await?;
    changed(&app, &connection, space).await
}

async fn delete_space(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let members = manage::delete_space(&*app.db.lease().await?, user.id(), id).await?;
    Ok(told(&app, &members, id))
}

async fn transfer_space(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    manage::transfer_space(&connection, user.id(), id, &body).await?;
    changed(&app, &connection, id).await
}

async fn leave_space(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let members = manage::leave_space(&*app.db.lease().await?, user.id(), id).await?;
    Ok(told(&app, &members, id))
}

// Categorias, canais e cargos

async fn create_category(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Response> {
    let connection = app.db.lease().await?;
    let category = manage::create_category(&connection, user.id(), id, &body).await?;
    let _ = changed(&app, &connection, id).await?;
    Ok(created(json!({ "category": category })))
}

async fn update_category(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = manage::update_category(&connection, user.id(), id, &body).await?;
    changed(&app, &connection, space).await
}

async fn delete_category(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = manage::delete_category(&connection, user.id(), id).await?;
    changed(&app, &connection, space).await
}

async fn create_channel(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Response> {
    let connection = app.db.lease().await?;
    let channel = manage::create_channel(&connection, user.id(), id, &body).await?;
    let _ = changed(&app, &connection, id).await?;
    Ok(created(json!({ "channel": channel })))
}

async fn update_channel(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = manage::update_channel(&connection, user.id(), id, &body).await?;
    changed(&app, &connection, space).await
}

async fn delete_channel(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = manage::delete_channel(&connection, user.id(), id).await?;
    changed(&app, &connection, space).await
}

async fn list_overrides(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let overrides = manage::list_overrides(&*app.db.lease().await?, user.id(), id).await?;
    Ok(Json(json!({ "overrides": overrides })))
}

async fn set_override(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = manage::set_override(&connection, user.id(), id, &body).await?;
    changed(&app, &connection, space).await
}

async fn create_role(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Response> {
    let connection = app.db.lease().await?;
    let role = manage::create_role(&connection, user.id(), id, &body).await?;
    let _ = changed(&app, &connection, id).await?;
    Ok(created(json!({ "role": role })))
}

async fn update_role(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = manage::update_role(&connection, user.id(), id, &body).await?;
    changed(&app, &connection, space).await
}

async fn delete_role(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = manage::delete_role(&connection, user.id(), id).await?;
    changed(&app, &connection, space).await
}

async fn give_role(State(app): Shared, user: User, Path((id, target)): Path<(i64, i64)>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = manage::set_member_role(&connection, user.id(), id, target, true).await?;
    changed(&app, &connection, space).await
}

async fn take_role(State(app): Shared, user: User, Path((id, target)): Path<(i64, i64)>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let space = manage::set_member_role(&connection, user.id(), id, target, false).await?;
    changed(&app, &connection, space).await
}

// Amigos, conversas a dois e grupos

fn people_changed(app: &App, both: [i64; 2]) -> Json<Value> {
    app.hub.publish(&both, json!({ "type": "people.changed" }));
    done()
}

async fn list_people(State(app): Shared, user: User) -> Result<Json<Value>> {
    Ok(Json(people::list_people(&*app.db.lease().await?, user.id()).await?))
}

async fn request_friend(State(app): Shared, user: User, Body(body): Body) -> Result<Json<Value>> {
    let (other, accepted) = people::request_friend(&*app.db.lease().await?, user.id(), &body).await?;
    if accepted {
        app.hub.meet(&[user.id(), other]);
    }
    let _ = people_changed(&app, [user.id(), other]);
    Ok(Json(json!({ "accepted": accepted })))
}

async fn accept_friend(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    people::accept_friend(&*app.db.lease().await?, user.id(), id).await?;
    app.hub.meet(&[user.id(), id]);
    Ok(people_changed(&app, [user.id(), id]))
}

async fn remove_friend(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    people::remove_friend(&*app.db.lease().await?, user.id(), id).await?;
    Ok(people_changed(&app, [user.id(), id]))
}

async fn block(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    people::block(&*app.db.lease().await?, user.id(), id).await?;
    Ok(people_changed(&app, [user.id(), id]))
}

async fn unblock(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    people::unblock(&*app.db.lease().await?, user.id(), id).await?;
    Ok(people_changed(&app, [user.id(), id]))
}

fn direct_changed(app: &App, members: &[i64], space: i64) -> Json<Value> {
    app.hub.publish(members, json!({ "type": "direct.changed", "spaceId": space }));
    done()
}

async fn list_direct(State(app): Shared, user: User) -> Result<Json<Value>> {
    let direct = people::list_direct(&*app.db.lease().await?, user.id()).await?;
    Ok(Json(json!({ "direct": direct })))
}

async fn open_direct(State(app): Shared, user: User, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let (space, channel) = people::open_direct(&connection, user.id(), &body).await?;
    let members = members_of(&connection, space).await?;
    app.hub.meet(&members);
    let _ = direct_changed(&app, &members, space);
    Ok(Json(json!({ "id": space, "channelId": channel })))
}

async fn rename_group(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    people::rename_group(&connection, user.id(), id, &body).await?;
    Ok(direct_changed(&app, &members_of(&connection, id).await?, id))
}

async fn add_to_group(State(app): Shared, user: User, Path((id, target)): Path<(i64, i64)>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    people::add_to_group(&connection, user.id(), id, target).await?;
    let members = members_of(&connection, id).await?;
    app.hub.meet(&members);
    Ok(direct_changed(&app, &members, id))
}

async fn remove_from_group(State(app): Shared, user: User, Path((id, target)): Path<(i64, i64)>) -> Result<Json<Value>> {
    let members = people::remove_from_group(&*app.db.lease().await?, user.id(), id, target).await?;
    Ok(direct_changed(&app, &members, id))
}

// Mensagens. O aviso sai antes de devolver a vez no banco, para chegar na mesma ordem para todos.

async fn list_messages(State(app): Shared, user: Anyone, Path(id): Path<i64>, Query(query): Query<HashMap<String, String>>) -> Result<Json<Value>> {
    Ok(Json(messages::list_messages(&*app.db.lease().await?, user.id(), id, &query).await?))
}

/// Quem está na conversa principal vê a contagem do tópico mudar.
async fn thread_changed(app: &App, connection: &Connection, seen: &Seen) -> Result<()> {
    if let Some(root) = messages::thread_root(connection, &seen.message).await? {
        app.hub.publish(&seen.viewers(), json!({ "type": "message.updated", "message": root }));
    }
    Ok(())
}

/// Avisa que a mensagem mudou e a devolve a quem pediu.
fn updated(app: &App, seen: Seen) -> Json<Value> {
    app.hub.publish(&seen.viewers(), json!({ "type": "message.updated", "message": seen.message }));
    Json(json!({ "message": seen.message }))
}

async fn send_message(State(app): Shared, user: Anyone, Path(id): Path<i64>, Body(body): Body) -> Result<Response> {
    let connection = app.db.lease().await?;
    let sent = messages::send_message(&connection, user.id(), id, &body).await?;
    delivered(&app, &connection, sent).await
}

/// Conta a quem vê o canal que a mensagem chegou, se ela é nova, e responde a quem enviou.
pub async fn delivered(app: &App, connection: &Connection, (seen, new): (Seen, bool)) -> Result<Response> {
    if new {
        app.hub.publish(&seen.viewers(), json!({ "type": "message.created", "message": seen.message }));
        thread_changed(app, connection, &seen).await?;
        for (people, alert) in alerts::alert(connection, &seen).await? {
            app.hub.publish(&people, alert);
        }
    }
    let status = if new { StatusCode::CREATED } else { StatusCode::OK };
    Ok((status, Json(json!({ "message": seen.message }))).into_response())
}

/// Quem tem o endereço do webhook publica no canal dele, sem conta. Só o texto é aceito.
async fn webhook(State(app): Shared, Path(token): Path<String>, Body(body): Body) -> Result<Response> {
    let connection = app.db.lease().await?;
    let (author, channel) = moderation::webhook(&connection, &token).await?;
    app.hooks.count(&author.to_string())?;
    let access = Access::around(&connection, channel).await?.ok_or_else(|| fail(StatusCode::NOT_FOUND, "Webhook não encontrado."))?;
    let only: Row = body.into_iter().filter(|(field, _)| field == "body").collect();
    let sent = messages::insert_message(&connection, access, author, channel, &only).await?;
    delivered(&app, &connection, sent).await
}

// Moderação

async fn kick(State(app): Shared, user: Anyone, Path((id, target)): Path<(i64, i64)>) -> Result<Json<Value>> {
    let members = moderation::kick(&*app.db.lease().await?, user.id(), id, target).await?;
    removed(&app, &members, id).await
}

/// Avisa todos, inclusive quem saiu. A conexão de um robô apagado cai.
async fn removed(app: &App, members: &[i64], space: i64) -> Result<Json<Value>> {
    realtime::drop_ended(app).await?;
    Ok(told(app, members, space))
}

async fn ban(State(app): Shared, user: Anyone, Path((id, target)): Path<(i64, i64)>, Body(body): Body) -> Result<Json<Value>> {
    let members = moderation::ban(&*app.db.lease().await?, user.id(), id, target, &body).await?;
    removed(&app, &members, id).await
}

async fn unban(State(app): Shared, user: User, Path((id, target)): Path<(i64, i64)>) -> Result<Json<Value>> {
    moderation::unban(&*app.db.lease().await?, user.id(), id, target).await?;
    Ok(done())
}

async fn list_bans(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let bans = moderation::list_bans(&*app.db.lease().await?, user.id(), id).await?;
    Ok(Json(json!({ "bans": bans })))
}

async fn mute(State(app): Shared, user: Anyone, Path((id, target)): Path<(i64, i64)>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    moderation::mute(&connection, user.id(), id, target, &body).await?;
    changed(&app, &connection, id).await
}

/// Sem `channelId`, desconecta a pessoa da chamada.
async fn move_in_call(State(app): Shared, user: User, Path((id, target)): Path<(i64, i64)>, Body(body): Body) -> Result<Json<Value>> {
    let (from, to) = (app.hub.call_channel(target), body.get("channelId").and_then(Value::as_i64));
    let name = moderation::move_in_call(&*app.db.lease().await?, user.id(), id, target, from, to).await?;
    match (from, to) {
        (_, Some(to)) => app.hub.nudge(target, &json!({ "type": "call.move", "spaceId": id, "channelId": to, "name": name })),
        (Some(from), None) => voice::hang_up(&app, from, target).await?,
        _ => {}
    }
    Ok(done())
}

async fn list_audit(State(app): Shared, user: User, Path(id): Path<i64>, Query(query): Query<HashMap<String, String>>) -> Result<Json<Value>> {
    let before = query.get("before").and_then(|before| before.parse().ok()).unwrap_or(i64::MAX);
    Ok(Json(moderation::list_audit(&*app.db.lease().await?, user.id(), id, before).await?))
}

async fn list_invites(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let invites = moderation::list_invites(&*app.db.lease().await?, user.id(), id).await?;
    Ok(Json(json!({ "invites": invites })))
}

async fn delete_invite(State(app): Shared, user: User, Path(code): Path<String>) -> Result<Json<Value>> {
    moderation::delete_invite(&*app.db.lease().await?, user.id(), &code).await?;
    Ok(done())
}

async fn list_bots(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    let bots = moderation::list_bots(&*app.db.lease().await?, user.id(), id).await?;
    Ok(Json(json!({ "bots": bots })))
}

async fn create_bot(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Response> {
    let connection = app.db.lease().await?;
    let bot = moderation::create_bot(&connection, user.id(), id, &body).await?;
    let _ = changed(&app, &connection, id).await?;
    Ok(created(bot))
}

async fn delete_bot(State(app): Shared, user: User, Path((id, bot)): Path<(i64, i64)>) -> Result<Json<Value>> {
    let members = moderation::delete_bot(&*app.db.lease().await?, user.id(), id, bot).await?;
    removed(&app, &members, id).await
}

/// Os outros lugares em que a pessoa está com o app aberto também ficam sabendo.
async fn set_alert(State(app): Shared, user: User, Body(body): Body) -> Result<Json<Value>> {
    let (space, direct) = alerts::set_alert(&*app.db.lease().await?, user.id(), &body).await?;
    Ok(if direct { direct_changed(&app, &[user.id()], space) } else { told(&app, &[user.id()], space) })
}

async fn edit_message(State(app): Shared, user: Anyone, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    Ok(updated(&app, messages::edit_message(&connection, user.id(), id, &body).await?))
}

async fn delete_message(State(app): Shared, user: Anyone, Path(id): Path<i64>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    let seen = messages::delete_message(&connection, user.id(), id).await?;
    app.hub.publish(&seen.viewers(), json!({ "type": "message.deleted", "id": id, "channelId": seen.channel() }));
    thread_changed(&app, &connection, &seen).await?;
    Ok(done())
}

async fn react(State(app): Shared, user: Anyone, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    Ok(updated(&app, messages::set_reaction(&connection, user.id(), id, &body, true).await?))
}

async fn unreact(State(app): Shared, user: Anyone, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    Ok(updated(&app, messages::set_reaction(&connection, user.id(), id, &body, false).await?))
}

async fn pin(State(app): Shared, user: Anyone, Path(id): Path<i64>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    Ok(updated(&app, messages::set_pinned(&connection, user.id(), id, true).await?))
}

async fn unpin(State(app): Shared, user: Anyone, Path(id): Path<i64>) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    Ok(updated(&app, messages::set_pinned(&connection, user.id(), id, false).await?))
}

async fn list_pinned(State(app): Shared, user: Anyone, Path(id): Path<i64>) -> Result<Json<Value>> {
    let messages = messages::list_pinned(&*app.db.lease().await?, user.id(), id).await?;
    Ok(Json(json!({ "messages": messages })))
}

async fn vote(State(app): Shared, user: Anyone, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let connection = app.db.lease().await?;
    Ok(updated(&app, messages::vote(&connection, user.id(), id, &body).await?))
}

async fn search(State(app): Shared, user: Anyone, Path(id): Path<i64>, Query(query): Query<HashMap<String, String>>) -> Result<Json<Value>> {
    Ok(Json(messages::search(&*app.db.lease().await?, user.id(), id, &query).await?))
}

async fn forward(State(app): Shared, user: Anyone, Path(id): Path<i64>, Body(body): Body) -> Result<Response> {
    let connection = app.db.lease().await?;
    let sent = messages::forward(&connection, user.id(), id, &body).await?;
    delivered(&app, &connection, sent).await
}

async fn list_writable(State(app): Shared, user: User) -> Result<Json<Value>> {
    let channels = spaces::list_writable(&*app.db.lease().await?, user.id()).await?;
    Ok(Json(json!({ "channels": channels })))
}

async fn list_gifs(State(app): Shared, user: User) -> Result<Json<Value>> {
    let gifs = files::list_gifs(&*app.db.lease().await?, user.id()).await?;
    Ok(Json(json!({ "gifs": gifs })))
}

async fn keep_gif(State(app): Shared, user: User, Path(id): Path<String>) -> Result<Json<Value>> {
    files::keep_gif(&*app.db.lease().await?, user.id(), &id, true).await?;
    Ok(done())
}

async fn drop_gif(State(app): Shared, user: User, Path(id): Path<String>) -> Result<Json<Value>> {
    files::keep_gif(&*app.db.lease().await?, user.id(), &id, false).await?;
    Ok(done())
}

async fn upload(State(app): Shared, user: Anyone, Path(id): Path<i64>, Query(query): Query<HashMap<String, String>>, body: Payload) -> Result<Response> {
    let name = query.get("name").map_or("", String::as_str);
    let file = files::save_file(&app.db, user.id(), id, name, body).await?;
    Ok(created(json!({ "file": file })))
}

async fn download(State(app): Shared, user: Anyone, Path(id): Path<String>) -> Result<Response> {
    files::send_file(app, user.id(), id).await
}

/// Só quem tem conta baixa: a banda do servidor grátis é pouca.
async fn program_info(State(app): Shared, _user: User) -> Result<Json<Value>> {
    program::info(app.program.as_ref()).map(Json)
}

async fn program_file(State(app): Shared, _user: User) -> Result<Response> {
    program::send(app.program.as_ref())
}

async fn save_preview(State(app): Shared, user: Anyone, Path(id): Path<String>, body: Bytes) -> Result<Json<Value>> {
    files::save_preview(&*app.db.lease().await?, user.id(), &id, body.into()).await?;
    Ok(done())
}

async fn send_preview(State(app): Shared, user: Anyone, Path(id): Path<String>) -> Result<Response> {
    files::send_preview(&*app.db.lease().await?, user.id(), &id).await
}

async fn mark_read(State(app): Shared, user: Anyone, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    messages::mark_read(&*app.db.lease().await?, user.id(), id, &body).await?;
    Ok(done())
}

async fn mark_space_read(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    messages::mark_space_read(&*app.db.lease().await?, user.id(), id).await?;
    Ok(done())
}

async fn typing(State(app): Shared, user: Anyone, Path(id): Path<i64>) -> Result<Json<Value>> {
    let access = messages::require_send(&*app.db.lease().await?, user.id(), id).await?;
    let event = json!({ "type": "typing", "channelId": id, "userId": user.id(), "name": user.0["display_name"] });
    app.hub.publish(&access.viewers(id), event);
    Ok(done())
}

async fn join_call(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    Ok(Json(voice::join(&app, &user.0, id).await?))
}

/// Quem fala na chamada diz do que ela trata. Vazio tira o status.
async fn set_status(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    let access = Access::of_channel(&*app.db.lease().await?, user.id(), id).await?;
    if app.hub.call_channel(user.id()) != Some(id) || app.hub.allowed(id, user.id()) != Some(true) {
        return Err(fail(StatusCode::FORBIDDEN, "Entre na chamada para mudar o status dela."));
    }
    let empty = body.get("text").and_then(Value::as_str).is_some_and(|status| status.trim().is_empty());
    let status = if empty { String::new() } else { text(body.get("text"), "status", 120)? };
    app.hub.set_status(id, &status);
    app.hub.publish(&access.viewers(id), json!({ "type": "voice.status", "channelId": id, "text": status }));
    Ok(done())
}

// Para depois

async fn inbox(State(app): Shared, user: User) -> Result<Json<Value>> {
    Ok(Json(later::inbox(&*app.db.lease().await?, user.id()).await?))
}

async fn save_message(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    later::save(&*app.db.lease().await?, user.id(), id, &body).await?;
    app.due.store(0, Ordering::SeqCst);
    Ok(done())
}

async fn forget_message(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    later::forget(&*app.db.lease().await?, user.id(), id).await?;
    Ok(done())
}

async fn schedule(State(app): Shared, user: User, Path(id): Path<i64>, Body(body): Body) -> Result<Json<Value>> {
    later::schedule(&*app.db.lease().await?, user.id(), id, &body).await?;
    app.due.store(0, Ordering::SeqCst);
    Ok(done())
}

async fn unschedule(State(app): Shared, user: User, Path(id): Path<i64>) -> Result<Json<Value>> {
    later::unschedule(&*app.db.lease().await?, user.id(), id).await?;
    Ok(done())
}

/// Pedidos que não mudam quem pode o quê.
fn only_talk(path: &str) -> bool {
    ["/api/messages/", "/api/files/", "/api/webhooks/", "/api/alerts", "/api/gifs/", "/api/saved/", "/api/scheduled/"].iter().any(|start| path.starts_with(start))
        || ["/messages", "/read", "/typing", "/files", "/scheduled", "/status"].iter().any(|end| path.ends_with(end))
}

async fn live(State(app): Shared, user: Anyone, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    let session = auth::session_key(&headers).unwrap_or_default();
    // O maior recado é a descrição de uma ligação, com poucos KB.
    upgrade.max_message_size(64 * 1024).on_upgrade(move |socket| realtime::serve(app, socket, user.id(), session))
}

/// Barra quem insiste de fora: cada tentativa custa uma senha calculada ou uma ida ao banco, que é um só para todos.
async fn gate(State(app): Shared, req: Request, next: Next) -> Response {
    let Some(caller) = auth::caller(req.headers()) else { return next.run(req).await };
    let path = req.uri().path();
    let entering = ["/api/login", "/api/register", "/api/reset"].contains(&path);
    let hook = path.starts_with("/api/webhooks/");
    if let Err(refusal) = if entering { app.strangers.count(&caller) } else { app.strangers.check(&caller) } {
        return refusal.into_response();
    }
    let response = next.run(req).await;
    if response.status() == StatusCode::UNAUTHORIZED && !entering || response.status() == StatusCode::NOT_FOUND && hook {
        let _ = app.strangers.count(&caller);
    }
    response
}

/// O app não manda `Origin`. Um site que tente usar a sessão de alguém manda, e é recusado.
async fn guard(State(app): Shared, req: Request, next: Next) -> Response {
    // A conexão ao vivo começa com GET, mas também usa a sessão da pessoa.
    let writes = !matches!(*req.method(), Method::GET | Method::HEAD) || req.uri().path() == "/ws";
    let elsewhere = req.headers().get(header::ORIGIN).is_some_and(|origin| origin.as_bytes() != app.origin.as_bytes());
    let recheck = writes && !only_talk(req.uri().path());
    let mut response = if writes && elsewhere {
        fail(StatusCode::FORBIDDEN, "Pedido recusado: veio de outro endereço.").into_response()
    } else {
        next.run(req).await
    };
    if recheck && response.status().is_success() {
        tokio::spawn(voice::recheck(app));
    }
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/register", post(register))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/me", get(me).patch(change_me))
        .route("/api/me/avatar", put(set_avatar).delete(drop_avatar))
        .route("/api/me/banner", put(set_banner).delete(drop_banner))
        .route("/api/images/{id}", get(send_image))
        .route("/api/me/sessions", get(list_sessions).delete(drop_other_sessions))
        .route("/api/me/sessions/{id}", delete(drop_session))
        .route("/api/me/password", post(change_password))
        .route("/api/users/{id}/reset", post(create_reset))
        .route("/api/reset", post(reset))
        .route("/api/spaces", get(list_spaces).post(create_space))
        .route("/api/spaces/{id}", get(get_space).patch(rename_space).delete(delete_space))
        .route("/api/spaces/{id}/icon", put(set_icon).delete(drop_icon))
        .route("/api/spaces/{id}/cover", put(set_cover).delete(drop_cover))
        .route("/api/spaces/{id}/emojis", post(add_emoji))
        .route("/api/emojis/{id}", delete(delete_emoji))
        .route("/api/spaces/{id}/transfer", post(transfer_space))
        .route("/api/spaces/{id}/leave", post(leave_space))
        .route("/api/spaces/{id}/invites", get(list_invites).post(create_invite))
        .route("/api/invites/{code}", delete(delete_invite))
        .route("/api/invites/accept", post(accept_invite))
        .route("/api/spaces/{id}/categories", post(create_category))
        .route("/api/categories/{id}", patch(update_category).delete(delete_category))
        .route("/api/spaces/{id}/channels", post(create_channel))
        .route("/api/channels/{id}", patch(update_channel).delete(delete_channel))
        .route("/api/channels/{id}/overrides", get(list_overrides).put(set_override))
        .route("/api/spaces/{id}/roles", post(create_role))
        .route("/api/roles/{id}", patch(update_role).delete(delete_role))
        .route("/api/roles/{id}/members/{target}", put(give_role).delete(take_role))
        .route("/api/spaces/{id}/members/{target}", delete(kick))
        .route("/api/spaces/{id}/bans", get(list_bans))
        .route("/api/spaces/{id}/bans/{target}", put(ban).delete(unban))
        .route("/api/spaces/{id}/mutes/{target}", put(mute))
        .route("/api/spaces/{id}/voice/{target}", put(move_in_call))
        .route("/api/spaces/{id}/audit", get(list_audit))
        .route("/api/spaces/{id}/bots", get(list_bots).post(create_bot))
        .route("/api/spaces/{id}/bots/{bot}", delete(delete_bot))
        .route("/api/webhooks/{token}", post(webhook))
        .route("/api/alerts", put(set_alert))
        .route("/api/people", get(list_people))
        .route("/api/friends", post(request_friend))
        .route("/api/friends/{id}", put(accept_friend).delete(remove_friend))
        .route("/api/blocks/{id}", put(block).delete(unblock))
        .route("/api/direct", get(list_direct).post(open_direct))
        .route("/api/direct/{id}", patch(rename_group))
        .route("/api/direct/{id}/members/{target}", put(add_to_group).delete(remove_from_group))
        .route("/api/channels/{id}/messages", get(list_messages).post(send_message))
        .route("/api/channels/{id}/read", post(mark_read))
        .route("/api/channels/{id}/typing", post(typing))
        .route("/api/channels/{id}/call", post(join_call))
        .route("/api/channels/{id}/status", put(set_status))
        .route("/api/channels/{id}/scheduled", post(schedule))
        .route("/api/scheduled/{id}", delete(unschedule))
        .route("/api/saved/{id}", put(save_message).delete(forget_message))
        .route("/api/inbox", get(inbox))
        .route("/api/messages/{id}", patch(edit_message).delete(delete_message))
        .route("/api/messages/{id}/reactions", put(react).delete(unreact))
        .route("/api/messages/{id}/vote", put(vote))
        .route("/api/messages/{id}/pin", put(pin).delete(unpin))
        .route("/api/messages/{id}/forward", post(forward))
        .route("/api/channels", get(list_writable))
        .route("/api/gifs", get(list_gifs))
        .route("/api/gifs/{id}", put(keep_gif).delete(drop_gif))
        .route("/api/channels/{id}/pins", get(list_pinned))
        .route("/api/spaces/{id}/search", get(search))
        .route("/api/spaces/{id}/read", post(mark_space_read))
        .route("/api/channels/{id}/files", post(upload))
        .route("/api/files/{id}", get(download))
        .route("/api/files/{id}/preview", get(send_preview).put(save_preview))
        .route("/api/program", get(program_info))
        .route("/api/program/file", get(program_file))
        .route("/ws", get(live))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(app.clone(), gate))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}
