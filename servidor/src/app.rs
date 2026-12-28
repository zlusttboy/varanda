use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Path, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::auth::{self, Attempts};
use crate::db::{Db, Row};
use crate::errors::{HttpError, Result, fail};

const MAX_BODY: usize = 1024 * 1024;

pub struct App {
    pub db: Db,
    pub origin: String,
    pub attempts: Attempts,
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

/// Pessoa que fez o pedido. Usar isto na rota já exige que ela tenha entrado.
struct User(Row);

impl FromRequestParts<Arc<App>> for User {
    type Rejection = HttpError;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self> {
        auth::require_user(&app.db, &parts.headers).await.map(User)
    }
}

fn with_cookie(status: StatusCode, cookie: String, body: Value) -> Response {
    (status, [(header::SET_COOKIE, cookie)], Json(body)).into_response()
}

fn id_of(user: &Row) -> i64 {
    user.get("id").and_then(Value::as_i64).unwrap_or(0)
}

async fn not_found() -> HttpError {
    fail(StatusCode::NOT_FOUND, "Não encontrado.")
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn register(State(app): Shared, Body(body): Body) -> Result<Response> {
    let user = auth::register(&app.db, &body).await?;
    let cookie = auth::start_session(&app.db, id_of(&user), app.secure()).await?;
    Ok(with_cookie(StatusCode::CREATED, cookie, json!({ "user": user })))
}

async fn login(State(app): Shared, Body(body): Body) -> Result<Response> {
    let user = auth::login(&app.db, &app.attempts, &body).await?;
    let cookie = auth::start_session(&app.db, id_of(&user), app.secure()).await?;
    Ok(with_cookie(StatusCode::OK, cookie, json!({ "user": user })))
}

async fn logout(State(app): Shared, headers: HeaderMap) -> Result<Response> {
    let cookie = auth::end_session(&app.db, &headers, app.secure()).await?;
    Ok(with_cookie(StatusCode::OK, cookie, json!({ "ok": true })))
}

async fn me(User(user): User) -> Json<Value> {
    Json(json!({ "user": user }))
}

async fn change_password(State(app): Shared, User(user): User, headers: HeaderMap, Body(body): Body) -> Result<Json<Value>> {
    auth::change_password(&app.db, &user, &headers, &body).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn create_reset(State(app): Shared, User(user): User, Path(id): Path<i64>) -> Result<Response> {
    let code = auth::create_reset(&app.db, &user, id).await?;
    Ok((StatusCode::CREATED, Json(json!({ "code": code }))).into_response())
}

async fn reset(State(app): Shared, Body(body): Body) -> Result<Response> {
    let user_id = auth::reset_password(&app.db, &body).await?;
    let cookie = auth::start_session(&app.db, user_id, app.secure()).await?;
    Ok(with_cookie(StatusCode::OK, cookie, json!({ "ok": true })))
}

/// O app não manda `Origin`. Um site que tente usar a sessão de alguém manda, e é recusado.
async fn guard(State(app): Shared, req: Request, next: Next) -> Response {
    let writes = req.method() != Method::GET && req.method() != Method::HEAD;
    let elsewhere = req.headers().get(header::ORIGIN).is_some_and(|origin| origin.as_bytes() != app.origin.as_bytes());
    let mut response = if writes && elsewhere {
        fail(StatusCode::FORBIDDEN, "Pedido recusado: veio de outro endereço.").into_response()
    } else {
        next.run(req).await
    };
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
        .route("/api/me", get(me))
        .route("/api/me/password", post(change_password))
        .route("/api/users/{id}/reset", post(create_reset))
        .route("/api/reset", post(reset))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use axum::body::{Body as Payload, to_bytes};
    use axum::http::Request as Call;
    use tower::ServiceExt;

    use super::*;
    use crate::db::{Place, args, one, run};

    const ORIGIN: &str = "http://varanda.test";
    const PASSWORD: &str = "senha-de-teste";

    struct Server(Arc<App>);
    struct Reply {
        status: u16,
        body: Value,
        set_cookie: String,
    }

    impl Reply {
        /// O que o app devolveria no próximo pedido.
        fn cookie(&self) -> &str {
            self.set_cookie.split(';').next().unwrap()
        }
    }

    impl Server {
        async fn start() -> Self {
            let db = Db::open(Place::Memory).await.unwrap();
            Server(Arc::new(App { db, origin: ORIGIN.into(), attempts: Attempts::default() }))
        }

        async fn send(&self, req: Request) -> Reply {
            let res = router(self.0.clone()).oneshot(req).await.unwrap();
            let status = res.status().as_u16();
            let set_cookie = res.headers().get(header::SET_COOKIE).map(|c| c.to_str().unwrap().to_owned()).unwrap_or_default();
            let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            Reply { status, body: serde_json::from_slice(&bytes).unwrap(), set_cookie }
        }

        async fn call(&self, method: &str, path: &str, cookie: &str, body: Value) -> Reply {
            let req = Call::builder().method(method).uri(path).header(header::COOKIE, cookie);
            self.send(req.body(Payload::from(body.to_string())).unwrap()).await
        }

        async fn join(&self, username: &str, invite: &str) -> Reply {
            self.call("POST", "/api/register", "", json!({ "username": username, "password": PASSWORD, "invite": invite })).await
        }

        async fn login(&self, username: &str, password: &str) -> Reply {
            self.call("POST", "/api/login", "", json!({ "username": username, "password": password })).await
        }

        /// Cria a primeira conta e um servidor com um convite de um uso só, chamado `uma-vez`.
        async fn owner(&self) -> Reply {
            let owner = self.join("dona", "").await;
            assert_eq!(owner.status, 201);
            let connection = self.0.db.lease().await.unwrap();
            run(&connection, "INSERT INTO spaces (name, owner_id, created_at) VALUES ('Quintal', 1, 1)", args![]).await.unwrap();
            run(&connection, "INSERT INTO invites (code, space_id, created_by, max_uses) VALUES ('uma-vez', 1, 1, 1)", args![]).await.unwrap();
            owner
        }
    }

    #[tokio::test]
    async fn refuses_unknown_routes_and_bad_bodies() {
        let server = Server::start().await;
        assert_eq!(server.call("GET", "/api/health", "", json!({})).await.body, json!({ "ok": true }));
        assert_eq!(server.call("GET", "/api/nada", "", json!({})).await.status, 404);
        assert_eq!(server.call("GET", "/api/login", "", json!({})).await.status, 404);
        assert_eq!(server.call("POST", "/api/login", "", json!([])).await.status, 400);
        let raw = |body: String| Call::post("/api/login").body(Payload::from(body)).unwrap();
        assert_eq!(server.send(raw("{ruim".into())).await.status, 400);
        assert_eq!(server.send(raw("x".repeat(MAX_BODY + 1))).await.status, 413);
    }

    #[tokio::test]
    async fn refuses_writes_from_another_site() {
        let server = Server::start().await;
        let from = |origin: &str| {
            let body = json!({ "username": "dona", "password": PASSWORD }).to_string();
            Call::post("/api/register").header(header::ORIGIN, origin).body(Payload::from(body)).unwrap()
        };
        assert_eq!(server.send(from("http://outro.test")).await.status, 403);
        assert_eq!(server.send(from(ORIGIN)).await.status, 201);
    }

    #[tokio::test]
    async fn first_account_is_admin_and_the_rest_need_a_valid_invite() {
        let server = Server::start().await;
        let owner = server.owner().await;
        assert_eq!(server.call("GET", "/api/me", owner.cookie(), json!({})).await.body["user"]["admin"], 1);
        assert_eq!(server.join("ana", "").await.status, 403);
        {
            let connection = server.0.db.lease().await.unwrap();
            run(&connection, "INSERT INTO invites (code, space_id, created_by, expires_at) VALUES ('velho', 1, 1, 1)", args![]).await.unwrap();
        }
        assert_eq!(server.join("ana", "velho").await.status, 403);

        // Usuário repetido não gasta o convite.
        assert_eq!(server.join("DONA", "uma-vez").await.status, 409);
        let ana = server.join("ana", "uma-vez").await;
        assert_eq!((ana.status, &ana.body["user"]["admin"]), (201, &json!(0)));
        assert!(ana.body["user"].get("password").is_none());
        assert_eq!(server.join("leo", "uma-vez").await.status, 403);
        let connection = server.0.db.lease().await.unwrap();
        assert!(one(&connection, "SELECT 1 FROM members WHERE space_id = 1 AND user_id = 2", args![]).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn two_signups_at_once_do_not_share_the_last_use() {
        let server = Server::start().await;
        server.owner().await;
        let (ana, leo) = tokio::join!(server.join("ana", "uma-vez"), server.join("leo", "uma-vez"));
        let mut statuses = [ana.status, leo.status];
        statuses.sort();
        assert_eq!(statuses, [201, 403]);
    }

    #[tokio::test]
    async fn validates_username_and_password() {
        let server = Server::start().await;
        for bad in ["ab", &"a".repeat(25), "joão", "a b c", ""] {
            assert_eq!(server.join(bad, "").await.status, 400, "{bad}");
        }
        let short = json!({ "username": "dona", "password": "1234567" });
        assert_eq!(server.call("POST", "/api/register", "", short).await.status, 400);
        assert_eq!(server.join("Dona_1.x", "").await.status, 201);
    }

    #[tokio::test]
    async fn login_hides_unknown_users_and_blocks_the_eleventh_try() {
        let server = Server::start().await;
        server.owner().await;
        let wrong = server.login("dona", "errada").await;
        let missing = server.login("ninguem", "errada").await;
        assert_eq!((wrong.status, &wrong.body), (401, &missing.body));
        for _ in 0..9 {
            assert_eq!(server.login("dona", "errada").await.status, 401);
        }
        assert_eq!(server.login("dona", PASSWORD).await.status, 429);
    }

    #[tokio::test]
    async fn signing_out_ends_only_that_session() {
        let server = Server::start().await;
        let owner = server.owner().await;
        let login = server.login("dona", PASSWORD).await;
        assert!(login.set_cookie.contains("HttpOnly; SameSite=Strict"));
        {
            let connection = server.0.db.lease().await.unwrap();
            let stored = one(&connection, "SELECT group_concat(token_hash) AS all_hashes FROM sessions", args![]).await.unwrap().unwrap();
            let token = login.cookie().split('=').nth(1).unwrap();
            assert!(!stored["all_hashes"].as_str().unwrap().contains(token));
        }
        assert_eq!(server.call("POST", "/api/logout", owner.cookie(), json!({})).await.status, 200);
        assert_eq!(server.call("GET", "/api/me", owner.cookie(), json!({})).await.status, 401);
        assert_eq!(server.call("GET", "/api/me", login.cookie(), json!({})).await.status, 200);
    }

    #[tokio::test]
    async fn changing_the_password_ends_the_other_sessions() {
        let server = Server::start().await;
        let owner = server.owner().await;
        let other = server.login("dona", PASSWORD).await;
        let change = |current: &str| json!({ "current": current, "password": "outra-senha" });
        assert_eq!(server.call("POST", "/api/me/password", owner.cookie(), change("errada")).await.status, 403);
        assert_eq!(server.call("POST", "/api/me/password", owner.cookie(), change(PASSWORD)).await.status, 200);
        assert_eq!(server.call("GET", "/api/me", owner.cookie(), json!({})).await.status, 200);
        assert_eq!(server.call("GET", "/api/me", other.cookie(), json!({})).await.status, 401);
        assert_eq!(server.login("dona", "outra-senha").await.status, 200);
    }

    #[tokio::test]
    async fn only_the_admin_creates_a_reset_code_and_it_works_once() {
        let server = Server::start().await;
        let owner = server.owner().await;
        let ana = server.join("ana", "uma-vez").await;
        assert_eq!(server.call("POST", "/api/users/1/reset", ana.cookie(), json!({})).await.status, 403);
        assert_eq!(server.call("POST", "/api/users/99/reset", owner.cookie(), json!({})).await.status, 404);
        let code = server.call("POST", "/api/users/2/reset", owner.cookie(), json!({})).await.body["code"].clone();
        let reset = json!({ "code": code, "password": "outra-senha" });
        assert_eq!(server.call("POST", "/api/reset", "", reset.clone()).await.status, 200);
        assert_eq!(server.call("POST", "/api/reset", "", reset).await.status, 404);
        assert_eq!(server.call("GET", "/api/me", ana.cookie(), json!({})).await.status, 401);
        assert_eq!(server.login("ana", "outra-senha").await.status, 200);
    }
}
