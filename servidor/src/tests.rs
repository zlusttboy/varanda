use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::{Body as Payload, to_bytes};
use axum::extract::Request;
use axum::http::{Request as Call, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tower::ServiceExt;

use crate::app::{App, MAX_BODY, router};
use crate::auth::{ENTERING, Limit, now};
use crate::db::{Db, Place, args, int, one, run};
use crate::files::MAX_FILE;
use crate::later;
use crate::permissions::{ADMIN, ALL, Access, BAN, CONNECT, KICK, MANAGE_CHANNELS, MANAGE_MESSAGES, MANAGE_ROLES, MUTE, SEND, SPEAK, VIEW};
use crate::program::Program;
use crate::realtime::Hub;
use crate::voice::Voice;

const ORIGIN: &str = "http://mesinha.test";
const PASSWORD: &str = "senha-de-teste";

struct Server(Arc<App>);
struct Reply {
    status: u16,
    body: Value,
    set_cookie: String,
}

/// Um robô manda a chave; uma pessoa, o cookie da sessão.
fn credential(who: &str) -> header::HeaderName {
    if who.starts_with("Bot ") { header::AUTHORIZATION } else { header::COOKIE }
}

impl Reply {
    /// O que o app devolveria no próximo pedido.
    fn cookie(&self) -> &str {
        self.set_cookie.split(';').next().unwrap()
    }
}

impl Server {
    async fn start() -> Self {
        Server::with(None).await
    }

    async fn with(voice: Option<Voice>) -> Self {
        Server::open(voice, None).await
    }

    async fn open(voice: Option<Voice>, first_invite: Option<String>) -> Self {
        Server::offering(voice, first_invite, None).await
    }

    async fn offering(voice: Option<Voice>, first_invite: Option<String>, program: Option<Program>) -> Self {
        let db = Db::open(Place::Memory).await.unwrap();
        Server(Arc::new(App { db, origin: ORIGIN.into(), first_invite, entering: Semaphore::new(ENTERING), attempts: Limit::logins(), sieges: Limit::sieges(), strangers: Limit::strangers(), hooks: Limit::hooks(), hub: Hub::default(), due: Default::default(), voice, program }))
    }

    async fn send(&self, req: Request) -> Reply {
        let res = router(self.0.clone()).oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        let set_cookie = res.headers().get(header::SET_COOKIE).map(|c| c.to_str().unwrap().to_owned()).unwrap_or_default();
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        Reply { status, body: serde_json::from_slice(&bytes).unwrap(), set_cookie }
    }

    async fn call(&self, method: &str, path: &str, cookie: &str, body: Value) -> Reply {
        let req = Call::builder().method(method).uri(path).header(credential(cookie), cookie);
        self.send(req.body(Payload::from(body.to_string())).unwrap()).await
    }

    async fn join(&self, username: &str, invite: &str) -> Reply {
        self.call("POST", "/api/register", "", json!({ "username": username, "password": PASSWORD, "invite": invite })).await
    }

    async fn login(&self, username: &str, password: &str) -> Reply {
        self.call("POST", "/api/login", "", json!({ "username": username, "password": password })).await
    }

    /// Pedido que precisa dar certo.
    async fn must(&self, method: &str, path: &str, cookie: &str, body: Value) -> Value {
        let reply = self.call(method, path, cookie, body).await;
        assert!(reply.status < 300, "{method} {path}: {} {}", reply.status, reply.body);
        reply.body
    }

    async fn status(&self, method: &str, path: &str, cookie: &str, body: Value) -> u16 {
        self.call(method, path, cookie, body).await.status
    }

    async fn sql(&self, sql: &str) {
        run(&self.0.db.lease().await.unwrap(), sql, args![]).await.unwrap();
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
async fn only_members_download_the_program_and_a_half_written_one_is_ignored() {
    let folder = std::env::temp_dir().join(format!("mesinha-programa-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("versao.json"), r#"{ "build": 7 }"#).unwrap();
    assert!(Program::open(&folder).is_none());
    std::fs::write(folder.join("mesinha.exe.gz"), "\"programa\"").unwrap();
    let without = Server::start().await;
    let owner = without.owner().await;
    assert_eq!(without.status("GET", "/api/program", owner.cookie(), json!({})).await, 404);
    let server = Server::offering(None, None, Program::open(&folder)).await;
    let owner = server.owner().await;
    std::fs::remove_dir_all(folder).unwrap();
    assert_eq!(server.must("GET", "/api/health", "", json!({})).await, json!({ "ok": true, "build": 7 }));
    for path in ["/api/program", "/api/program/file"] {
        assert_eq!(server.status("GET", path, "", json!({})).await, 401);
    }
    assert_eq!(server.must("GET", "/api/program", owner.cookie(), json!({})).await, json!({ "build": 7 }));
    assert_eq!(server.must("GET", "/api/program/file", owner.cookie(), json!({})).await, "programa");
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
async fn a_stranger_cannot_become_the_admin_of_a_new_server() {
    let server = Server::open(None, Some("codigo-do-dono".into())).await;
    assert_eq!((server.join("intruso", "").await.status, server.join("intruso", "chute").await.status), (403, 403));
    let owner = server.join("dona", "codigo-do-dono").await;
    assert_eq!((owner.status, &owner.body["user"]["admin"]), (201, &json!(1)));
    // O código só vale para a primeira conta.
    assert_eq!(server.join("ana", "codigo-do-dono").await.status, 403);
}

#[tokio::test]
async fn a_flood_of_logins_is_turned_away_instead_of_piling_up() {
    let server = Server::start().await;
    let tries = (0..60).map(|number| {
        let server = &server;
        async move { server.login(&format!("pessoa{number}"), "errada").await.status }
    });
    let statuses = futures_util::future::join_all(tries).await;
    assert!(statuses.contains(&401) && statuses.contains(&429));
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

/// Servidor 1 com a dona (1) e Ana (2); `geral` é o canal 1, `Sala` o 2 e Todos o cargo 1.
struct Home {
    server: Server,
    owner: String,
    ana: String,
}

const GERAL: &str = "/api/channels/1/messages";

impl Home {
    async fn start() -> Self {
        Home::on(Server::start().await).await
    }

    async fn on(server: Server) -> Self {
        let owner = server.join("dona", "").await.cookie().to_owned();
        server.must("POST", "/api/spaces", &owner, json!({ "name": "Quintal" })).await;
        let invite = server.must("POST", "/api/spaces/1/invites", &owner, json!({ "maxUses": 1 })).await;
        let ana = server.join("ana", invite["code"].as_str().unwrap()).await;
        assert_eq!(ana.status, 201);
        Home { server, owner, ana: ana.cookie().to_owned() }
    }

    async fn space(&self, cookie: &str) -> Value {
        self.server.must("GET", "/api/spaces/1", cookie, json!({})).await
    }

    /// Nomes dos canais que a pessoa vê.
    async fn channels(&self, cookie: &str) -> Vec<String> {
        let space = self.space(cookie).await;
        space["channels"].as_array().unwrap().iter().map(|channel| channel["name"].as_str().unwrap().to_owned()).collect()
    }

    async fn role(&self, name: &str, perms: i64) -> i64 {
        let reply = self.server.must("POST", "/api/spaces/1/roles", &self.owner, json!({ "name": name, "perms": perms })).await;
        reply["role"]["id"].as_i64().unwrap()
    }

    async fn deny(&self, target: &str, id: i64, allow: i64, deny: i64) -> Value {
        let body = json!({ "target": target, "targetId": id, "allow": allow, "deny": deny });
        self.server.must("PUT", "/api/channels/1/overrides", &self.owner, body).await
    }

    async fn perms(&self, user: i64) -> i64 {
        let connection = self.server.0.db.lease().await.unwrap();
        Access::of_space(&connection, user, 1).await.unwrap().in_channel(user, 1)
    }

    async fn say(&self, cookie: &str, body: &str) -> i64 {
        let reply = self.server.must("POST", GERAL, cookie, json!({ "body": body })).await;
        reply["message"]["id"].as_i64().unwrap()
    }
}

#[tokio::test]
async fn permissions_follow_owner_roles_everyone_role_override_and_person() {
    let home = Home::start().await;
    assert_eq!(home.channels(&home.ana).await, ["geral", "Sala"]);
    assert_eq!(home.perms(2).await & (SEND | MANAGE_MESSAGES), SEND);

    // Negado para Todos: some para Ana, continua para a dona.
    home.deny("role", 1, 0, VIEW).await;
    assert_eq!((home.perms(2).await, home.perms(1).await), (0, ALL));
    assert_eq!(home.channels(&home.ana).await, ["Sala"]);

    // A exceção do cargo vence a de Todos, e a da pessoa vence a do cargo.
    let role = home.role("Turma", BAN).await;
    home.server.must("PUT", &format!("/api/roles/{role}/members/2"), &home.owner, json!({})).await;
    home.deny("role", role, VIEW, 0).await;
    assert_eq!(home.channels(&home.ana).await, ["geral", "Sala"]);
    home.deny("user", 2, 0, VIEW).await;
    assert_eq!(home.perms(2).await, 0);

    // Administração ignora as exceções.
    home.server.must("PATCH", &format!("/api/roles/{role}"), &home.owner, json!({ "perms": ADMIN })).await;
    assert_eq!(home.perms(2).await, ALL);
    // Em silêncio, a pessoa só vê o que já podia ver sem administrar.
    home.deny("user", 2, 0, 0).await;
    home.server.sql("UPDATE members SET muted_until = 9999999999999").await;
    assert_eq!((home.perms(2).await, home.perms(1).await), (VIEW, ALL));
}

#[tokio::test]
async fn outsiders_get_404_and_visitors_401() {
    let Home { server, owner, ana } = Home::start().await;
    server.must("POST", "/api/spaces", &owner, json!({ "name": "Outro" })).await;
    assert_eq!(server.status("GET", "/api/spaces/2", &ana, json!({})).await, 404);
    assert_eq!(server.status("POST", "/api/spaces/2/invites", &ana, json!({})).await, 404);
    assert_eq!(server.status("GET", "/api/channels/3/messages", &ana, json!({})).await, 404);
    assert_eq!(server.status("GET", "/api/spaces/2", "", json!({})).await, 401);
}

#[tokio::test]
async fn role_managers_cannot_grant_what_they_lack_or_touch_higher_roles() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let create = |cookie: String, perms: i64| async move {
        server.call("POST", "/api/spaces/1/roles", &cookie, json!({ "name": "Novo", "perms": perms })).await
    };
    assert_eq!(create(ana.clone(), 0).await.status, 403);
    let manager = home.role("Gerente", MANAGE_ROLES).await;
    let chief = home.role("Chefe", BAN).await;
    server.must("PATCH", &format!("/api/roles/{chief}"), owner, json!({ "position": 2 })).await;
    server.must("PUT", &format!("/api/roles/{manager}/members/2"), owner, json!({})).await;

    assert_eq!(create(ana.clone(), BAN).await.status, 403);
    assert_eq!(create(ana.clone(), ADMIN).await.status, 403);
    assert_eq!(server.status("PATCH", &format!("/api/roles/{manager}"), ana, json!({ "name": "Eu" })).await, 403);
    assert_eq!(server.status("PUT", &format!("/api/roles/{chief}/members/2"), ana, json!({})).await, 403);

    let created = create(ana.clone(), SEND).await;
    assert_eq!(created.status, 201);
    let path = format!("/api/roles/{}", created.body["role"]["id"]);
    assert_eq!(server.status("PATCH", &path, ana, json!({ "position": 3 })).await, 403);
    assert_eq!(server.status("PATCH", &path, owner, json!({ "color": "vermelho" })).await, 400);
    server.must("DELETE", &path, ana, json!({})).await;
    assert_eq!(server.status("DELETE", "/api/roles/1", owner, json!({})).await, 400);
}

#[tokio::test]
async fn overrides_need_own_permissions_and_a_target_from_the_same_space() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let put = |cookie: String, target: &'static str, id: i64, allow: i64, deny: i64| async move {
        let body = json!({ "target": target, "targetId": id, "allow": allow, "deny": deny });
        server.status("PUT", "/api/channels/1/overrides", &cookie, body).await
    };
    assert_eq!(put(ana.clone(), "role", 1, 0, VIEW).await, 403);
    assert_eq!(put(owner.clone(), "role", 1, ADMIN, 0).await, 400);
    assert_eq!(put(owner.clone(), "role", 1, VIEW, VIEW).await, 400);
    server.must("POST", "/api/spaces", owner, json!({ "name": "Outro" })).await;
    assert_eq!(put(owner.clone(), "role", 2, 0, VIEW).await, 404);

    let manager = home.role("Gerente", MANAGE_ROLES).await;
    server.must("PUT", &format!("/api/roles/{manager}/members/2"), owner, json!({})).await;
    assert_eq!(put(ana.clone(), "role", 1, MANAGE_MESSAGES, 0).await, 403);
    assert_eq!(put(ana.clone(), "user", 2, SEND, 0).await, 403);
    assert_eq!(put(ana.clone(), "role", 1, 0, SEND).await, 200);
    let saved = server.must("GET", "/api/channels/1/overrides", owner, json!({})).await;
    assert_eq!(saved["overrides"], json!([{ "target": "role", "target_id": 1, "allow": 0, "deny": SEND }]));
}

#[tokio::test]
async fn channels_can_be_created_moved_and_deleted_and_the_owner_transfers_before_leaving() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let channel = json!({ "name": "cartas", "kind": "text", "categoryId": 1 });
    assert_eq!(server.status("POST", "/api/spaces/1/channels", ana, channel.clone()).await, 403);
    assert_eq!(server.status("POST", "/api/spaces/1/channels", owner, channel.clone()).await, 400);
    server.must("POST", "/api/spaces/1/categories", owner, json!({ "name": "Jogos" })).await;
    let created = server.must("POST", "/api/spaces/1/channels", owner, channel).await;
    assert_eq!(created["channel"]["category_id"], 1);
    let path = format!("/api/channels/{}", created["channel"]["id"]);
    server.must("PATCH", &path, owner, json!({ "position": 0 })).await;
    assert_eq!(home.channels(owner).await, ["cartas", "geral", "Sala"]);
    server.must("DELETE", "/api/categories/1", owner, json!({})).await;
    assert_eq!(home.channels(owner).await, ["cartas", "geral", "Sala"]);
    server.must("DELETE", &path, owner, json!({})).await;

    let to_ana = json!({ "userId": 2 });
    assert_eq!(server.status("POST", "/api/spaces/1/leave", owner, json!({})).await, 400);
    assert_eq!(server.status("POST", "/api/spaces/1/transfer", ana, to_ana.clone()).await, 403);
    server.must("POST", "/api/spaces/1/transfer", owner, to_ana).await;
    server.must("POST", "/api/spaces/1/leave", owner, json!({})).await;
    assert_eq!(server.status("GET", "/api/spaces/1", owner, json!({})).await, 404);
    server.must("DELETE", "/api/spaces/1", ana, json!({})).await;
    assert_eq!(server.must("GET", "/api/spaces", ana, json!({})).await["spaces"], json!([]));
}

#[tokio::test]
async fn members_do_not_spend_invites_and_banned_people_stay_out() {
    let Home { server, owner, ana } = Home::start().await;
    let invite = server.must("POST", "/api/spaces/1/invites", &owner, json!({ "maxUses": 1 })).await;
    server.must("POST", "/api/invites/accept", &ana, invite.clone()).await;
    {
        let connection = server.0.db.lease().await.unwrap();
        let saved = one(&connection, "SELECT uses FROM invites WHERE code = ?", args![invite["code"].as_str().unwrap()]).await.unwrap().unwrap();
        assert_eq!(int(&saved, "uses"), 0);
    }
    assert_eq!(server.status("POST", "/api/invites/accept", &ana, json!({ "code": "nada" })).await, 404);
    assert_eq!(server.status("POST", "/api/spaces/1/invites", &owner, json!({ "maxUses": 0 })).await, 400);
    server.must("POST", "/api/spaces/1/leave", &ana, json!({})).await;
    server.sql("INSERT INTO bans VALUES (1, 2, 'teste', 1)").await;
    assert_eq!(server.status("POST", "/api/invites/accept", &ana, invite).await, 403);
}

#[tokio::test]
async fn messages_have_1_to_4000_characters_and_voice_channels_take_them_too() {
    let Home { server, ana, .. } = Home::start().await;
    let sent = server.must("POST", GERAL, &ana, json!({ "body": "  oi  " })).await;
    assert_eq!(sent["message"]["body"], "oi");
    assert_eq!(server.status("POST", GERAL, &ana, json!({ "body": "é".repeat(4000) })).await, 201);
    for bad in [json!(""), json!("   \n"), json!("x".repeat(4001)), json!(5), json!(null)] {
        assert_eq!(server.status("POST", GERAL, &ana, json!({ "body": bad })).await, 400);
    }
    assert_eq!(server.status("POST", "/api/channels/2/messages", &ana, json!({ "body": "oi" })).await, 201);
}

#[tokio::test]
async fn history_pages_both_ways_without_gaps_or_repeats() {
    let Home { server, ana, .. } = Home::start().await;
    server.sql(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 120)
         INSERT INTO messages (channel_id, author_id, body, created_at) SELECT 1, 2, i, 1 FROM n",
    ).await;
    let page = |query: String| {
        let (server, ana) = (&server, &ana);
        async move {
            let page = server.must("GET", &format!("{GERAL}{query}"), ana, json!({})).await;
            let ids: Vec<i64> = page["messages"].as_array().unwrap().iter().map(|message| message["id"].as_i64().unwrap()).collect();
            (ids, page["more"].as_bool().unwrap())
        }
    };
    let every: Vec<i64> = (1..=120).collect();
    let (mut back, mut more) = page(String::new()).await;
    while more {
        let (ids, next) = page(format!("?before={}", back[0])).await;
        back.splice(0..0, ids);
        more = next;
    }
    assert_eq!(back, every);
    let (mut forward, mut more) = page("?after=0".into()).await;
    while more {
        let (ids, next) = page(format!("?after={}", forward.last().unwrap())).await;
        forward.extend(ids);
        more = next;
    }
    assert_eq!(forward, every);
    assert_eq!(server.status("GET", &format!("{GERAL}?before=x"), &ana, json!({})).await, 400);
}

#[tokio::test]
async fn only_the_author_edits_moderation_deletes_and_retries_do_not_repeat() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let message = json!({ "body": "oi", "nonce": "n1" });
    let first = server.call("POST", GERAL, ana, message.clone()).await;
    let again = server.call("POST", GERAL, ana, message).await;
    assert_eq!((first.status, again.status), (201, 200));
    assert_eq!(first.body, again.body);

    let mine = format!("/api/messages/{}", first.body["message"]["id"]);
    assert_eq!(server.status("PATCH", &mine, owner, json!({ "body": "x" })).await, 403);
    let edited = server.must("PATCH", &mine, ana, json!({ "body": "olá" })).await;
    assert_eq!(edited["message"]["body"], "olá");
    assert!(edited["message"]["edited_at"].is_i64());

    let other = home.say(owner, "da dona").await;
    assert_eq!(server.status("DELETE", &format!("/api/messages/{other}"), ana, json!({})).await, 403);
    server.must("DELETE", &mine, owner, json!({})).await;
    assert_eq!(server.status("DELETE", &mine, ana, json!({})).await, 404);
}

#[tokio::test]
async fn news_and_private_channels_respect_permissions() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    server.sql("UPDATE channels SET kind = 'news' WHERE id = 1").await;
    assert_eq!(server.status("POST", GERAL, ana, json!({ "body": "oi" })).await, 403);
    let sent = home.say(owner, "aviso").await;
    home.deny("role", 1, 0, VIEW).await;
    assert_eq!(server.status("GET", GERAL, ana, json!({})).await, 404);
    assert_eq!(server.status("POST", GERAL, ana, json!({ "body": "oi" })).await, 404);
    assert_eq!(server.status("DELETE", &format!("/api/messages/{sent}"), ana, json!({})).await, 404);
}

#[tokio::test]
async fn unread_counts_only_messages_from_others_until_read() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let unread = |cookie: String| async move {
        let space = server.must("GET", "/api/spaces/1", &cookie, json!({})).await;
        let list = server.must("GET", "/api/spaces", &cookie, json!({})).await;
        assert_eq!(space["channels"][0]["unread"], list["spaces"][0]["unread"]);
        space["channels"][0]["unread"].as_bool().unwrap()
    };
    let id = home.say(owner, "oi").await;
    assert_eq!((unread(owner.clone()).await, unread(ana.clone()).await), (false, true));
    server.must("POST", "/api/channels/1/read", ana, json!({ "messageId": id + 1000 })).await;
    assert!(!unread(ana.clone()).await);
    home.say(owner, "de novo").await;
    server.must("POST", "/api/channels/1/read", ana, json!({ "messageId": 1 })).await;
    assert!(unread(ana.clone()).await);
    // Ler tudo de uma vez, e voltar atrás numa mensagem.
    let last = home.say(owner, "a última").await;
    server.must("POST", "/api/spaces/1/read", ana, json!({})).await;
    assert!(!unread(ana.clone()).await);
    server.must("POST", "/api/channels/1/read", ana, json!({ "messageId": last, "unread": true })).await;
    assert!(unread(ana.clone()).await);
}

impl Home {
    async fn upload(&self, cookie: &str, name: &str, content: Vec<u8>) -> (u16, Value) {
        let path = format!("/api/channels/1/files?name={name}");
        let req = Call::post(path).header(header::COOKIE, cookie).body(Payload::from(content)).unwrap();
        let reply = self.server.send(req).await;
        (reply.status, reply.body["file"].clone())
    }

    async fn download(&self, cookie: &str, file: &Value) -> (u16, String, Vec<u8>) {
        self.bytes("GET", cookie, &format!("/api/files/{}", file["id"].as_str().unwrap()), Vec::new()).await
    }

    async fn bytes(&self, method: &str, cookie: &str, path: &str, content: Vec<u8>) -> (u16, String, Vec<u8>) {
        let req = Call::builder().method(method).uri(path).header(header::COOKIE, cookie);
        let res = router(self.server.0.clone()).oneshot(req.body(Payload::from(content)).unwrap()).await.unwrap();
        let kind = res.headers()[header::CONTENT_TYPE].to_str().unwrap().to_owned();
        let status = res.status().as_u16();
        (status, kind, to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec())
    }

    async fn count(&self, table: &str) -> i64 {
        let connection = self.server.0.db.lease().await.unwrap();
        int(&one(&connection, &format!("SELECT COUNT(*) AS n FROM {table}"), args![]).await.unwrap().unwrap(), "n")
    }

    /// Texto das mensagens de uma lista ou busca, ou o erro.
    async fn bodies(&self, path: &str, cookie: &str) -> Result<Vec<String>, u16> {
        let reply = self.server.call("GET", path, cookie, json!({})).await;
        let messages = reply.body["messages"].as_array().ok_or(reply.status)?;
        Ok(messages.iter().map(|message| message["body"].as_str().unwrap().to_owned()).collect())
    }
}

#[tokio::test]
async fn a_file_opens_only_for_who_sees_the_channel_and_only_after_it_is_sent() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    // Mais de um pedaço, para conferir a ordem deles.
    let photo: Vec<u8> = b"\x89PNG\r\n\x1a\n".iter().copied().chain((0..1_300_000u32).map(|i| (i % 251) as u8)).collect();
    let (status, file) = home.upload(owner, "foto%2F..%E2%80%AE.png", photo.clone()).await;
    assert_eq!((status, &file["name"], &file["type"]), (201, &json!("foto...png"), &json!("image/png")));
    assert_eq!(home.download(owner, &file).await, (200, "image/png".into(), photo.clone()));
    assert_eq!(home.download(ana, &file).await.0, 404);
    assert_eq!(server.status("POST", GERAL, ana, json!({ "files": [file["id"]] })).await, 400);

    let preview = format!("/api/files/{}/preview", file["id"].as_str().unwrap());
    let small = b"\xff\xd8\xffpequena".to_vec();
    assert_eq!(home.bytes("GET", owner, &preview, Vec::new()).await.0, 404);
    assert_eq!(home.bytes("PUT", ana, &preview, small.clone()).await.0, 404);
    for bad in [b"<svg>".to_vec(), photo.clone()] {
        assert!(home.bytes("PUT", owner, &preview, bad).await.0 >= 400);
    }
    assert_eq!(home.bytes("PUT", owner, &preview, small.clone()).await.0, 200);
    assert_eq!(home.bytes("GET", ana, &preview, Vec::new()).await.0, 404);

    let sent = server.must("POST", GERAL, owner, json!({ "body": "", "files": [file["id"]] })).await;
    assert_eq!((&sent["message"]["files"][0]["id"], &sent["message"]["files"][0]["preview"]), (&file["id"], &json!(true)));
    assert_eq!(home.bytes("GET", ana, &preview, Vec::new()).await, (200, "image/jpeg".into(), small.clone()));
    assert_eq!(home.bytes("PUT", owner, &preview, small).await.0, 404);
    assert_eq!(server.status("POST", GERAL, owner, json!({ "files": [file["id"]] })).await, 400);
    assert_eq!(home.count("messages").await, 1);
    assert_eq!(home.download(ana, &file).await.2, photo);
    home.deny("role", 1, 0, VIEW).await;
    assert_eq!(home.download(ana, &file).await.0, 404);
    assert_eq!(home.upload(ana, "x", b"x".to_vec()).await.0, 404);

    server.must("DELETE", &format!("/api/messages/{}", sent["message"]["id"]), owner, json!({})).await;
    assert_eq!((home.count("files").await, home.count("file_parts").await), (0, 0));
}

#[tokio::test]
async fn refused_and_abandoned_files_leave_nothing_behind() {
    let home = Home::start().await;
    let (_, page) = home.upload(&home.owner, "a.png", b"<script>1</script>".to_vec()).await;
    assert_eq!(page["type"], "application/octet-stream");
    assert_eq!(home.upload(&home.owner, "vazio", Vec::new()).await.0, 400);
    assert_eq!(home.upload(&home.owner, "", b"x".to_vec()).await.0, 400);
    assert_eq!(home.upload(&home.owner, "grande", vec![1; MAX_FILE + 1]).await.0, 413);
    assert_eq!(home.count("files").await, 1);
    assert_eq!(home.upload(&home.owner, "limite", vec![1; MAX_FILE]).await.0, 201);

    home.server.sql("UPDATE files SET created_at = 1, size = 5000000000 WHERE name = 'limite'").await;
    // O envio esquecido some antes da conta do espaço.
    assert_eq!(home.upload(&home.owner, "novo", b"x".to_vec()).await.0, 201);
    assert_eq!(home.count("files").await, 2);
    home.server.sql("UPDATE files SET size = 5000000000 WHERE name = 'novo'").await;
    assert_eq!(home.upload(&home.owner, "outro", b"x".to_vec()).await.0, 507);
}

#[tokio::test]
async fn replies_and_reactions_follow_the_message() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let first = home.say(owner, "primeira").await;
    let reply = server.must("POST", GERAL, ana, json!({ "body": "resposta", "replyTo": first })).await;
    assert_eq!(reply["message"]["reply"], json!({ "id": first, "author_name": "dona", "body": "primeira" }));
    assert_eq!(server.status("POST", GERAL, ana, json!({ "body": "x", "replyTo": 9999 })).await, 400);

    let path = format!("/api/messages/{first}/reactions");
    for bad in [json!("a"), json!("👍👍"), json!(""), json!(5)] {
        assert_eq!(server.status("PUT", &path, ana, json!({ "emoji": bad })).await, 400);
    }
    let thumb = json!({ "emoji": "👍" });
    server.must("PUT", &path, ana, thumb.clone()).await;
    server.must("PUT", &path, ana, thumb.clone()).await;
    let both = server.must("PUT", &path, owner, thumb.clone()).await;
    assert_eq!(both["message"]["reactions"], json!([{ "emoji": "👍", "users": [1, 2] }]));
    let one = server.must("DELETE", &path, ana, thumb.clone()).await;
    assert_eq!(one["message"]["reactions"], json!([{ "emoji": "👍", "users": [1] }]));

    server.sql("UPDATE members SET muted_until = 9999999999999 WHERE user_id = 2").await;
    assert_eq!(server.status("PUT", &path, ana, thumb.clone()).await, 403);
    server.must("DELETE", &format!("/api/messages/{first}"), owner, json!({})).await;
    let page = server.must("GET", GERAL, ana, json!({})).await;
    assert_eq!((page["messages"].as_array().unwrap().len(), &page["messages"][0]["reply"]), (1, &Value::Null));
    home.deny("role", 1, 0, VIEW).await;
    assert_eq!(server.status("PUT", &format!("/api/messages/{}/reactions", reply["message"]["id"]), ana, thumb).await, 404);
}

#[tokio::test]
async fn a_thread_stays_out_of_the_channel_and_goes_away_with_its_first_message() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let address = home.listen().await;
    let mut watcher = Live::open(&address, owner, None).await.unwrap();
    let (root, other) = (home.say(owner, "raiz").await, home.say(owner, "outra").await);
    let inside = server.must("POST", GERAL, ana, json!({ "body": "dentro", "thread": root })).await["message"]["id"].clone();
    watcher.until("message.updated", |event| event["message"]["id"] == root && event["message"]["thread"]["count"] == 1).await;

    assert_eq!(home.bodies(GERAL, ana).await.unwrap(), ["raiz", "outra"]);
    assert_eq!(home.bodies(&format!("{GERAL}?thread={root}"), ana).await.unwrap(), ["raiz", "dentro"]);
    for bad in [
        json!({ "body": "x", "thread": inside }),
        json!({ "body": "x", "thread": root, "replyTo": other }),
        json!({ "body": "x", "replyTo": inside }),
    ] {
        assert_eq!(server.status("POST", GERAL, ana, bad).await, 400);
    }
    server.must("POST", GERAL, ana, json!({ "body": "ok", "thread": root, "replyTo": root })).await;

    server.must("DELETE", &format!("/api/messages/{inside}"), ana, json!({})).await;
    watcher.until("message.updated", |event| event["message"]["thread"]["count"] == 1).await;
    server.must("DELETE", &format!("/api/messages/{root}"), owner, json!({})).await;
    assert_eq!(home.count("messages").await, 1);
}

#[tokio::test]
async fn a_poll_checks_its_options_swaps_votes_and_cannot_be_edited() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let ask = |options: Value, multiple: bool| json!({ "body": "Que dia?", "poll": { "options": options, "multiple": multiple } });
    for bad in [json!(["a"]), json!(vec!["a"; 11]), json!(["a", "a"]), json!(["a", " "]), json!("ab"), json!(null)] {
        assert_eq!(server.status("POST", GERAL, owner, ask(bad, false)).await, 400);
    }
    assert_eq!(server.status("POST", GERAL, owner, json!({ "body": "", "poll": { "options": ["a", "b"] } })).await, 400);

    let single = server.must("POST", GERAL, owner, ask(json!(["sábado", "domingo"]), false)).await["message"].clone();
    let ids = |message: &Value| -> Vec<Value> { message["poll"]["options"].as_array().unwrap().iter().map(|option| option["id"].clone()).collect() };
    let vote = async |message: &Value, options: Value| -> Result<Value, u16> {
        let reply = server.call("PUT", &format!("/api/messages/{}/vote", message["id"]), ana, json!({ "options": options })).await;
        let options = reply.body["message"]["poll"]["options"].as_array().ok_or(reply.status)?;
        Ok(options.iter().map(|option| option["users"].clone()).collect())
    };
    let days = ids(&single);
    assert_eq!(vote(&single, json!([days[0]])).await, Ok(json!([[2], []])));
    assert_eq!(vote(&single, json!([days[1]])).await, Ok(json!([[], [2]])));
    assert_eq!(vote(&single, json!(days)).await, Err(400));
    assert_eq!(vote(&single, json!([9999])).await, Err(400));
    assert_eq!(vote(&single, json!([])).await, Ok(json!([[], []])));
    assert_eq!(server.status("PATCH", &format!("/api/messages/{}", single["id"]), owner, json!({ "body": "x" })).await, 400);

    let many = server.must("POST", GERAL, owner, ask(json!(["x", "y"]), true)).await["message"].clone();
    assert_eq!(vote(&many, json!(ids(&many))).await, Ok(json!([[2], [2]])));
    let plain = json!({ "id": home.say(owner, "oi").await });
    assert_eq!(vote(&plain, json!([])).await, Err(404));
    home.deny("role", 1, 0, VIEW).await;
    assert_eq!(vote(&many, json!([])).await, Err(404));
}

#[tokio::test]
async fn search_ignores_accents_takes_filters_and_hides_private_channels() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    home.say(owner, "Tem PÃO de queijo").await;
    let edited = home.say(ana, "pão francês").await;
    let (_, file) = home.upload(ana, "x", b"x".to_vec()).await;
    server.must("POST", GERAL, ana, json!({ "files": [file["id"]] })).await;
    let search = |query: &str| format!("/api/spaces/1/search?{query}");

    assert_eq!(home.bodies(&search("q=pao"), ana).await.unwrap(), ["pão francês", "Tem PÃO de queijo"]);
    assert_eq!(home.bodies(&search("q=pa&from=1"), ana).await.unwrap(), ["Tem PÃO de queijo"]);
    assert_eq!(home.bodies(&search("has=file"), ana).await.unwrap(), [""]);
    assert_eq!(home.bodies(&search("q=pao&channel=2"), ana).await.unwrap(), Vec::<String>::new());
    assert_eq!(home.bodies(&search("q=%22%20OR%20*%20NEAR("), ana).await.unwrap(), Vec::<String>::new());
    assert_eq!(home.bodies(&search("q="), ana).await, Err(400));
    server.must("PATCH", &format!("/api/messages/{edited}"), ana, json!({ "body": "bolo" })).await;
    assert_eq!(home.bodies(&search("q=frances"), ana).await.unwrap(), Vec::<String>::new());
    assert_eq!(home.bodies(&search("q=bolo"), ana).await.unwrap(), ["bolo"]);

    home.deny("role", 1, 0, VIEW).await;
    assert_eq!(home.bodies(&search("q=pao"), ana).await.unwrap(), Vec::<String>::new());
    assert_eq!(home.bodies(&search("q=pao"), owner).await.unwrap(), ["Tem PÃO de queijo"]);
}

/// Conexão ao vivo de verdade, por uma porta local.
struct Live {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    events: Vec<Value>,
}

impl Live {
    async fn open(address: &str, cookie: &str, origin: Option<&str>) -> Result<Live, Error> {
        let mut request = format!("ws://{address}/ws").into_client_request().unwrap();
        request.headers_mut().insert(credential(cookie), cookie.parse().unwrap());
        if let Some(origin) = origin {
            request.headers_mut().insert("origin", origin.parse().unwrap());
        }
        let mut live = Live { socket: connect_async(request).await?.0, events: Vec::new() };
        live.until("ready", |_| true).await;
        Ok(live)
    }

    async fn until(&mut self, kind: &str, wanted: impl Fn(&Value) -> bool) {
        loop {
            let next = timeout(Duration::from_secs(5), self.socket.next()).await;
            let message = next.unwrap_or_else(|_| panic!("não chegou {kind}: {:?}", self.events)).unwrap().unwrap();
            let Message::Text(text) = message else { continue };
            let event: Value = serde_json::from_str(&text).unwrap();
            self.events.push(event.clone());
            if event["type"] == kind && wanted(&event) {
                return;
            }
        }
    }

    async fn message(&mut self, body: &str) {
        self.until("message.created", |event| event["message"]["body"] == body).await;
    }
}

impl Home {
    async fn listen(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let app = router(self.server.0.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        address
    }
}

#[tokio::test]
async fn live_messages_reach_only_who_sees_the_channel_even_after_losing_access() {
    let home = Home::start().await;
    let address = home.listen().await;
    let mut ana = Live::open(&address, &home.ana, None).await.unwrap();
    let mut owner = Live::open(&address, &home.owner, Some(ORIGIN)).await.unwrap();
    let open = home.server.must("POST", "/api/spaces/1/channels", &home.owner, json!({ "name": "aberto", "kind": "text" })).await;
    let open = format!("/api/channels/{}/messages", open["channel"]["id"]);

    let id = home.say(&home.owner, "antes").await;
    ana.message("antes").await;
    owner.message("antes").await;
    home.server.must("PATCH", &format!("/api/messages/{id}"), &home.owner, json!({ "body": "mudou" })).await;
    ana.until("message.updated", |event| event["message"]["body"] == "mudou").await;

    home.deny("role", 1, 0, VIEW).await;
    ana.until("space.changed", |_| true).await;
    home.say(&home.owner, "segredo").await;
    // Esta sai depois: se ela chegou, a anterior já teria chegado.
    home.server.must("POST", &open, &home.owner, json!({ "body": "marco" })).await;
    ana.message("marco").await;
    assert!(!ana.events.iter().any(|event| event["message"]["body"] == "segredo"));
    owner.message("segredo").await;
}

#[tokio::test]
async fn live_refuses_strangers_and_ends_with_the_session() {
    let home = Home::start().await;
    let address = home.listen().await;
    for (cookie, origin, status) in [("", None, 401), (home.owner.as_str(), Some("http://outro.test"), 403)] {
        match Live::open(&address, cookie, origin).await {
            Err(Error::Http(reply)) => assert_eq!(reply.status().as_u16(), status),
            _ => panic!("a conexão deveria ser recusada com {status}"),
        }
    }
    let mut owner = Live::open(&address, &home.owner, None).await.unwrap();
    home.server.must("POST", "/api/logout", &home.owner, json!({})).await;
    // Antes do fim ainda chega o aviso de que ela mesma está online.
    let closed = loop {
        match timeout(Duration::from_secs(5), owner.socket.next()).await.unwrap().unwrap().unwrap() {
            Message::Close(frame) => break frame,
            _ => continue,
        }
    };
    assert_eq!(closed.map(|frame| u16::from(frame.code)), Some(4001));
}

#[tokio::test]
async fn closing_one_of_two_connections_keeps_the_person_online() {
    let home = Home::start().await;
    let address = home.listen().await;
    let mut owner = Live::open(&address, &home.owner, None).await.unwrap();
    let mut first = Live::open(&address, &home.ana, None).await.unwrap();
    owner.until("presence", |event| event["userId"] == 2 && event["online"] == true).await;
    let mut second = Live::open(&address, &home.ana, None).await.unwrap();
    let mut online: Vec<i64> = second.events[0]["online"].as_array().unwrap().iter().map(|id| id.as_i64().unwrap()).collect();
    online.sort();
    assert_eq!(online, [1, 2]);

    first.socket.close(None).await.unwrap();
    while first.socket.next().await.is_some() {}
    home.server.must("POST", "/api/channels/1/typing", &home.ana, json!({})).await;
    owner.until("typing", |event| event["userId"] == 2 && event["name"] == "ana").await;
    assert!(!owner.events.iter().any(|event| event["online"] == false));

    second.socket.close(None).await.unwrap();
    owner.until("presence", |event| event["userId"] == 2 && event["online"] == false).await;
}

/// Dona, Ana e Leo no mesmo servidor; Bia em nenhum deles. Os números das contas vão de 1 a 4, nessa ordem.
struct Circle {
    home: Home,
    leo: String,
    bia: String,
}

impl Circle {
    async fn start() -> Self {
        Circle::around(Home::start().await).await
    }

    async fn around(home: Home) -> Self {
        let mut cookies = Vec::new();
        for name in ["leo", "bia"] {
            let invite = home.server.must("POST", "/api/spaces/1/invites", &home.owner, json!({})).await;
            cookies.push(home.server.join(name, invite["code"].as_str().unwrap()).await.cookie().to_owned());
        }
        home.server.must("POST", "/api/spaces/1/leave", &cookies[1], json!({})).await;
        let bia = cookies.pop().unwrap();
        Circle { home, leo: cookies.pop().unwrap(), bia }
    }

    async fn status(&self, method: &str, path: &str, cookie: &str, body: Value) -> u16 {
        self.home.server.status(method, path, cookie, body).await
    }

    async fn ask(&self, cookie: &str, username: &str) -> u16 {
        self.status("POST", "/api/friends", cookie, json!({ "username": username })).await
    }

    /// Usuários em um dos grupos da lista de amigos.
    async fn people(&self, cookie: &str, group: &str) -> Vec<String> {
        let people = self.home.server.must("GET", "/api/people", cookie, json!({})).await;
        people[group].as_array().unwrap().iter().map(|person| person["username"].as_str().unwrap().to_owned()).collect()
    }

    /// Cada um pede ao outro: o segundo pedido aceita o primeiro.
    async fn befriend(&self, one: (&str, &str), other: (&str, &str)) {
        assert_eq!((self.ask(one.0, other.1).await, self.ask(other.0, one.1).await), (200, 200));
    }

    async fn open(&self, cookie: &str, people: Value) -> Reply {
        self.home.server.call("POST", "/api/direct", cookie, json!({ "userIds": people, "name": "Viagem" })).await
    }

    async fn list(&self, cookie: &str) -> Vec<Value> {
        self.home.server.must("GET", "/api/direct", cookie, json!({})).await["direct"].as_array().unwrap().clone()
    }

    async fn say(&self, cookie: &str, channel: &Value) -> u16 {
        self.status("POST", &format!("/api/channels/{channel}/messages"), cookie, json!({ "body": "oi" })).await
    }
}

#[tokio::test]
async fn friend_requests_are_sent_accepted_crossed_and_undone() {
    let circle = Circle::start().await;
    let (ana, leo, bia) = (circle.home.ana.as_str(), circle.leo.as_str(), circle.bia.as_str());
    assert_eq!([circle.ask(ana, "ANA").await, circle.ask(ana, "ninguem").await, circle.ask(ana, "Leo").await], [400, 404, 200]);
    assert_eq!((circle.people(ana, "outgoing").await, circle.people(leo, "incoming").await), (vec!["leo".into()], vec!["ana".into()]));
    // Quem pediu não aceita pelo outro, e repetir o pedido não muda nada.
    assert_eq!(circle.status("PUT", "/api/friends/3", ana, json!({})).await, 404);
    assert_eq!((circle.ask(ana, "leo").await, circle.people(ana, "friends").await), (200, vec![]));
    let reply = circle.home.server.must("POST", "/api/friends", leo, json!({ "username": "ana" })).await;
    assert_eq!(reply, json!({ "accepted": true }));
    assert_eq!((circle.people(ana, "friends").await, circle.ask(ana, "leo").await), (vec!["leo".into()], 409));
    circle.home.server.must("DELETE", "/api/friends/2", leo, json!({})).await;
    assert_eq!(circle.people(ana, "friends").await, Vec::<String>::new());
    assert_eq!((circle.ask(bia, "ana").await, circle.status("PUT", "/api/friends/4", ana, json!({})).await), (200, 200));
    assert_eq!(circle.people(bia, "friends").await, ["ana"]);
    assert_eq!(circle.status("GET", "/api/people", "", json!({})).await, 401);
}

#[tokio::test]
async fn a_direct_chat_is_unique_private_and_has_no_owner_powers() {
    let circle = Circle::start().await;
    let (owner, ana, leo) = (circle.home.owner.as_str(), circle.home.ana.as_str(), circle.leo.as_str());
    for (people, status) in [(json!([4]), 403), (json!([2]), 400), (json!([]), 400), (json!(["3"]), 400), (json!([99]), 403)] {
        assert_eq!(circle.open(ana, people.clone()).await.status, status, "{people}");
    }
    let first = circle.open(ana, json!([3])).await;
    assert_eq!((first.status, circle.open(leo, json!([2])).await.body), (200, first.body));

    let chat = circle.list(ana).await.remove(0);
    let names: Vec<_> = chat["members"].as_array().unwrap().iter().map(|person| person["username"].as_str().unwrap()).collect();
    assert_eq!((&chat["group"], &chat["name"], names), (&json!(false), &Value::Null, vec!["ana", "leo"]));
    assert_eq!(circle.say(ana, &chat["channel_id"]).await, 201);
    assert_eq!((&circle.list(leo).await[0]["unread"], &circle.list(ana).await[0]["unread"]), (&json!(true), &json!(false)));
    let spaces = circle.home.server.must("GET", "/api/spaces", leo, json!({})).await;
    assert_eq!((spaces["spaces"].as_array().unwrap().len(), &spaces["spaces"][0]["unread"]), (1, &json!(false)));

    // Quem está fora não lê, não escreve, não busca nem baixa.
    let (space, channel) = (&chat["id"], &chat["channel_id"]);
    let sent = circle.home.server.attach(ana, channel).await;
    assert_eq!(circle.say(owner, channel).await, 404);
    for path in [format!("/api/channels/{channel}/messages"), format!("/api/spaces/{space}/search?q=oi"), format!("/api/files/{sent}")] {
        assert_eq!(circle.status("GET", &path, owner, json!({})).await, 404, "{path}");
    }
    assert_eq!(circle.home.bodies(&format!("/api/spaces/{space}/search?q=oi"), leo).await.unwrap(), ["oi"]);

    // Ter aberto a conversa não dá poder de dono de servidor.
    for route in ["GET ", "DELETE ", "PATCH ", "POST /leave", "POST /transfer", "POST /invites", "POST /channels", "POST /roles"] {
        let (method, path) = route.split_once(' ').unwrap();
        let body = json!({ "name": "x", "kind": "text", "userId": 3 });
        assert_eq!(circle.status(method, &format!("/api/spaces/{space}{path}"), ana, body).await, 404, "{route}");
    }
    let rule = json!({ "target": "user", "targetId": 3, "allow": 0, "deny": VIEW });
    assert_eq!(circle.status("DELETE", &format!("/api/channels/{channel}"), ana, json!({})).await, 403);
    assert_eq!(circle.status("PUT", &format!("/api/channels/{channel}/overrides"), ana, rule).await, 403);
    // Nem para apagar a mensagem do outro, nem para mexer na conversa como se fosse grupo.
    let messages = circle.home.server.must("GET", &format!("/api/channels/{channel}/messages"), leo, json!({})).await;
    let message = &messages["messages"][0]["id"];
    assert_eq!(circle.status("DELETE", &format!("/api/messages/{message}"), leo, json!({})).await, 403);
    assert_eq!(circle.status("DELETE", &format!("/api/direct/{space}/members/2"), ana, json!({})).await, 404);
}

impl Server {
    /// Escreve uma mensagem só com um arquivo e devolve o número dele.
    async fn attach(&self, cookie: &str, channel: &Value) -> String {
        let req = Call::post(format!("/api/channels/{channel}/files?name=a.txt")).header(header::COOKIE, cookie);
        let reply = self.send(req.body(Payload::from("texto")).unwrap()).await;
        let file = reply.body["file"]["id"].as_str().unwrap().to_owned();
        self.must("POST", &format!("/api/channels/{channel}/messages"), cookie, json!({ "files": [file] })).await;
        file
    }
}

#[tokio::test]
async fn a_block_closes_the_chat_for_both_and_keeps_the_history() {
    let circle = Circle::start().await;
    let (ana, leo) = (circle.home.ana.as_str(), circle.leo.as_str());
    circle.befriend((ana, "ana"), (leo, "leo")).await;
    let channel = circle.open(ana, json!([3])).await.body["channelId"].clone();
    assert_eq!(circle.say(leo, &channel).await, 201);
    let path = format!("/api/channels/{channel}/messages");
    let message = circle.home.server.must("GET", &path, ana, json!({})).await["messages"][0]["id"].clone();

    assert_eq!((circle.status("PUT", "/api/blocks/3", ana, json!({})).await, circle.status("PUT", "/api/blocks/2", ana, json!({})).await), (200, 404));
    assert_eq!((circle.people(ana, "friends").await, circle.people(ana, "blocked").await), (vec![], vec!["leo".into()]));
    // Quem foi bloqueado não fica sabendo.
    assert_eq!((circle.people(leo, "blocked").await, circle.ask(leo, "ana").await, circle.ask(ana, "leo").await), (vec![], 404, 404));
    assert_eq!((circle.say(leo, &channel).await, circle.say(ana, &channel).await), (403, 403));
    let react = format!("/api/messages/{message}/reactions");
    assert_eq!(circle.status("PUT", &react, ana, json!({ "emoji": "👍" })).await, 403);
    assert_eq!(circle.status("PATCH", &format!("/api/messages/{message}"), leo, json!({ "body": "mudei" })).await, 403);
    assert_eq!(circle.list(leo).await[0]["perms"], VIEW);
    assert_eq!(circle.home.bodies(&path, ana).await.unwrap(), ["oi"]);

    circle.home.server.must("DELETE", "/api/blocks/3", ana, json!({})).await;
    assert_eq!(circle.say(leo, &channel).await, 201);
}

#[tokio::test]
async fn a_group_takes_only_friends_and_outlives_its_owner() {
    let circle = Circle::start().await;
    let (owner, ana, leo, bia) = (circle.home.owner.as_str(), circle.home.ana.as_str(), circle.leo.as_str(), circle.bia.as_str());
    circle.befriend((ana, "ana"), (leo, "leo")).await;
    assert_eq!(circle.open(ana, json!([3, 4])).await.status, 403);
    circle.befriend((ana, "ana"), (bia, "bia")).await;
    assert_eq!(circle.open(ana, json!([3, 4, 5, 6, 7, 8, 9, 10, 11, 12])).await.status, 400);
    let id = circle.open(ana, json!([3, 4])).await.body["id"].clone();
    let group = circle.list(bia).await.remove(0);
    assert_eq!((&group["name"], &group["group"], group["members"].as_array().unwrap().len()), (&json!("Viagem"), &json!(true), 3));

    let member = |person: i64| format!("/api/direct/{id}/members/{person}");
    let channel = &group["channel_id"];
    assert_eq!(circle.status("PUT", &member(1), ana, json!({})).await, 403);
    assert_eq!(circle.status("PUT", &member(1), owner, json!({})).await, 404);
    circle.befriend((leo, "leo"), (owner, "dona")).await;
    assert_eq!((circle.status("PUT", &member(1), leo, json!({})).await, circle.say(owner, channel).await), (200, 201));
    assert_eq!(circle.status("PATCH", &format!("/api/direct/{id}"), bia, json!({ "name": "Praia" })).await, 200);

    // Só o dono tira alguém. Bloqueio não fecha o grupo.
    assert_eq!((circle.status("DELETE", &member(1), leo, json!({})).await, circle.status("DELETE", &member(1), ana, json!({})).await), (403, 200));
    assert_eq!(circle.say(owner, channel).await, 404);
    circle.home.server.must("PUT", "/api/blocks/4", leo, json!({})).await;
    assert_eq!((circle.say(leo, channel).await, circle.say(bia, channel).await), (201, 201));

    assert_eq!((circle.status("DELETE", &member(2), ana, json!({})).await, circle.say(ana, channel).await), (200, 404));
    assert_eq!((&circle.list(bia).await[0]["owner_id"], &circle.list(bia).await[0]["name"]), (&json!(3), &json!("Praia")));
    for (cookie, person) in [(leo, 3), (bia, 4)] {
        circle.home.server.must("DELETE", &member(person), cookie, json!({})).await;
    }
    // Só resta o servidor da dona; as mensagens do grupo foram junto.
    assert_eq!((circle.home.count("spaces").await, circle.home.count("messages").await), (1, 0));
}

#[tokio::test]
async fn presence_starts_with_the_friendship_and_direct_messages_stay_between_the_two() {
    let circle = Circle::start().await;
    let (ana, bia) = (circle.home.ana.as_str(), circle.bia.as_str());
    let address = circle.home.listen().await;
    let mut hers = Live::open(&address, bia, None).await.unwrap();
    let mut mine = Live::open(&address, ana, None).await.unwrap();
    let mut other = Live::open(&address, &circle.leo, None).await.unwrap();
    circle.ask(ana, "bia").await;
    hers.until("people.changed", |_| true).await;
    assert!(!hers.events.iter().any(|event| event["type"] == "presence" && event["userId"] == 2));
    circle.home.server.must("PUT", "/api/friends/2", bia, json!({})).await;
    hers.until("presence", |event| event["userId"] == 2 && event["online"] == true).await;
    mine.until("presence", |event| event["userId"] == 4 && event["online"] == true).await;

    let channel = circle.open(ana, json!([4])).await.body["channelId"].clone();
    hers.until("direct.changed", |_| true).await;
    circle.say(ana, &channel).await;
    hers.message("oi").await;
    circle.home.say(ana, "para todos").await;
    other.message("para todos").await;
    assert!(!other.events.iter().any(|event| event["message"]["body"] == "oi" || event["type"] == "direct.changed"));
}

const SECRET: &str = "segredo-de-teste";
const SALA: &str = "/api/channels/2/call";

/// LiveKit de mentira: anota o que o servidor pede e o que o passe do pedido permite.
#[derive(Clone, Default)]
struct Media(Arc<std::sync::Mutex<Vec<(String, Value, Value)>>>);

impl Media {
    async fn start() -> (Media, Server) {
        let media = Media::default();
        let notes = media.clone();
        let note = move |req: Request| async move {
            let (parts, body) = req.into_parts();
            let body = serde_json::from_slice(&to_bytes(body, usize::MAX).await.unwrap()).unwrap();
            let grant = claims(parts.headers[header::AUTHORIZATION].to_str().unwrap().strip_prefix("Bearer ").unwrap());
            notes.0.lock().unwrap().push((parts.uri.path().to_owned(), body, grant["video"].clone()));
            "{}"
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, axum::Router::new().fallback(note)).await });
        (media, Server::with(Some(Voice::new(url, "chave".into(), SECRET.into()))).await)
    }

    async fn removed(&self, channel: &Value, person: i64) {
        let room = format!("canal-{channel}");
        let wanted = (
            "/twirp/livekit.RoomService/RemoveParticipant".to_owned(),
            json!({ "room": room, "identity": person.to_string() }),
            json!({ "room": room, "roomAdmin": true }),
        );
        for _ in 0..200 {
            if self.0.lock().unwrap().contains(&wanted) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("ninguém saiu: {:?}", self.0.lock().unwrap());
    }
}

/// Confere a assinatura do passe e devolve o que ele diz.
fn claims(token: &str) -> Value {
    let (text, signature) = token.rsplit_once('.').unwrap();
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(text.as_bytes());
    mac.verify_slice(&URL_SAFE_NO_PAD.decode(signature).unwrap()).unwrap();
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text.split_once('.').unwrap().1).unwrap()).unwrap()
}

impl Live {
    async fn say(&mut self, message: Value) {
        self.socket.send(Message::text(message.to_string())).await.unwrap();
    }

    async fn enter(&mut self, channel: &Value) {
        self.say(json!({ "type": "voice", "state": { "channelId": channel } })).await;
        self.until("voice", |event| event["channelId"] == *channel && !event["state"].is_null()).await;
    }
}

impl Home {
    async fn sala(&self, deny: i64) {
        let everyone = self.space(&self.owner).await["roles"].as_array().unwrap().last().unwrap()["id"].clone();
        let body = json!({ "target": "role", "targetId": everyone, "allow": 0, "deny": deny });
        self.server.must("PUT", "/api/channels/2/overrides", &self.owner, body).await;
    }
}

#[tokio::test]
async fn a_call_pass_is_short_fits_one_channel_and_follows_the_permissions() {
    let (_, server) = Media::start().await;
    let home = Home::on(server).await;
    // A chamada começa direta, sem passe nenhum do LiveKit.
    assert_eq!(home.server.must("POST", SALA, &home.ana, json!({})).await, json!({ "speak": true }));
    let address = home.listen().await;
    let mut owner = Live::open(&address, &home.owner, None).await.unwrap();
    owner.say(json!({ "type": "relay" })).await;
    owner.enter(&json!(2)).await;
    owner.say(json!({ "type": "relay" })).await;
    owner.until("call.relay", |event| event["channelId"] == 2).await;
    let pass = home.server.must("POST", SALA, &home.ana, json!({})).await;
    let says = claims(pass["token"].as_str().unwrap());
    assert_eq!((&says["iss"], &says["sub"], &says["name"]), (&json!("chave"), &json!("2"), &json!("ana")));
    let video = json!({ "room": "canal-2", "roomJoin": true, "canPublish": true, "canSubscribe": true, "canPublishData": false });
    assert_eq!((&says["video"], &pass["speak"]), (&video, &json!(true)));
    assert!(says["exp"].as_i64().unwrap() - crate::auth::now() / 1000 <= 60);
    assert!(!pass.to_string().contains(SECRET));

    // Canal de texto não tem chamada.
    assert_eq!(home.server.status("POST", "/api/channels/1/call", &home.ana, json!({})).await, 403);
    home.sala(SPEAK).await;
    let pass = home.server.must("POST", SALA, &home.ana, json!({})).await;
    assert_eq!((&claims(pass["token"].as_str().unwrap())["video"]["canPublish"], &pass["speak"]), (&json!(false), &json!(false)));
    home.sala(CONNECT).await;
    assert_eq!(home.server.status("POST", SALA, &home.ana, json!({})).await, 403);
    home.sala(VIEW).await;
    assert_eq!(home.server.status("POST", SALA, &home.ana, json!({})).await, 404);

    // Vazia, a chamada volta a ser direta.
    home.sala(0).await;
    owner.say(json!({ "type": "voice", "state": null })).await;
    // Ana também saiu antes, ao perder o acesso: espera a saída da dona.
    owner.until("voice", |event| event["userId"] == 1 && event["state"].is_null()).await;
    assert_eq!(home.server.must("POST", SALA, &home.ana, json!({})).await, json!({ "speak": true }));
}

#[tokio::test]
async fn computers_find_each_other_only_inside_the_same_call_and_without_livekit() {
    let circle = Circle::start().await;
    let home = &circle.home;
    let address = home.listen().await;
    let mut owner = Live::open(&address, &home.owner, None).await.unwrap();
    let mut ana = Live::open(&address, &home.ana, None).await.unwrap();
    let mut leo = Live::open(&address, &circle.leo, None).await.unwrap();
    let signal = |to: i64, text: &str| json!({ "type": "signal", "to": to, "data": { "sdp": text } });
    // Quem está fora da chamada não manda nem recebe.
    leo.say(signal(1, "de fora")).await;
    owner.enter(&json!(2)).await;
    leo.say(signal(1, "ainda de fora")).await;
    owner.say(signal(3, "para fora")).await;
    ana.enter(&json!(2)).await;
    ana.say(signal(1, &"x".repeat(20_000))).await;
    owner.until("signal", |event| event["userId"] == 2 && event["data"]["sdp"].as_str().unwrap().len() == 20_000).await;
    // Sem LiveKit, não há para onde mudar.
    ana.say(json!({ "type": "relay" })).await;
    owner.say(signal(2, "resposta")).await;
    ana.until("signal", |event| event["userId"] == 1 && event["data"]["sdp"] == "resposta").await;
    assert!(!ana.events.iter().any(|event| event["type"] == "call.relay"));
    assert_eq!(owner.events.iter().filter(|event| event["type"] == "signal").count(), 1);
    assert!(!leo.events.iter().any(|event| event["type"] == "signal"));

    // Cair é diferente de sair: quem caiu pode estar voltando.
    drop(ana);
    owner.until("voice", |event| event["userId"] == 2 && event["state"].is_null() && event["dropped"] == true).await;
    leo.enter(&json!(2)).await;
    leo.say(json!({ "type": "voice", "state": null })).await;
    owner.until("voice", |event| event["userId"] == 3 && event["state"].is_null() && event["dropped"] == false).await;
}

#[tokio::test]
async fn who_is_in_a_call_shows_up_for_who_sees_the_channel_and_leaves_with_the_connection() {
    let (_, server) = Media::start().await;
    let home = Home::on(server).await;
    let address = home.listen().await;
    let mut owner = Live::open(&address, &home.owner, None).await.unwrap();
    let mut ana = Live::open(&address, &home.ana, None).await.unwrap();
    // Canal de texto, texto solto e campos a mais não valem.
    ana.say(json!({ "type": "voice", "state": { "channelId": 1 } })).await;
    ana.socket.send(Message::text("isto não é json")).await.unwrap();
    ana.say(json!({ "type": "voice", "state": { "channelId": 2, "camera": true, "extra": "x" } })).await;
    owner.until("voice", |_| true).await;
    let there = json!({ "type": "voice", "userId": 2, "channelId": 2, "state": { "muted": false, "deafened": false, "camera": true, "screen": false } });
    assert_eq!(owner.events.last(), Some(&there));
    // Quem chega depois também vê, pela conexão e pelo servidor.
    let late = Live::open(&address, &home.owner, None).await.unwrap();
    assert_eq!(late.events[0]["voice"], json!([there]));
    assert_eq!(home.space(&home.owner).await["voice"], json!([there]));

    // Em outro lugar, a pessoa sai de onde estava.
    let other = home.server.must("POST", "/api/spaces/1/channels", &home.owner, json!({ "name": "Jogos", "kind": "voice" })).await["channel"]["id"].clone();
    let mut second = Live::open(&address, &home.ana, None).await.unwrap();
    second.enter(&other).await;
    owner.until("voice", |event| event["channelId"] == 2 && event["state"].is_null()).await;
    owner.until("voice", |event| event["channelId"] == other && !event["state"].is_null()).await;
    drop(second);
    owner.until("voice", |event| event["channelId"] == other && event["state"].is_null()).await;
    assert_eq!(home.space(&home.owner).await["voice"], json!([]));
}

#[tokio::test]
async fn losing_access_or_the_session_ends_the_call_in_the_media_server_too() {
    let (media, server) = Media::start().await;
    let home = Home::on(server).await;
    let address = home.listen().await;
    let sala = json!(2);
    let mut ana = Live::open(&address, &home.ana, None).await.unwrap();
    home.server.must("POST", SALA, &home.ana, json!({})).await;
    ana.enter(&sala).await;
    // Sem poder falar, o passe antigo não serve mais.
    home.sala(SPEAK).await;
    ana.until("call.lost", |_| true).await;
    media.removed(&sala, 2).await;

    media.0.lock().unwrap().clear();
    ana.enter(&sala).await;
    assert_eq!(ana.events.last().unwrap()["state"]["muted"], true);
    home.server.must("DELETE", "/api/channels/2", &home.owner, json!({})).await;
    ana.until("call.lost", |_| true).await;
    media.removed(&sala, 2).await;

    let other = home.server.must("POST", "/api/spaces/1/channels", &home.owner, json!({ "name": "Jogos", "kind": "voice" })).await["channel"]["id"].clone();
    ana.enter(&other).await;
    home.server.must("POST", "/api/logout", &home.ana, json!({})).await;
    media.removed(&other, 2).await;
}

#[tokio::test]
async fn a_sound_plays_only_inside_the_call_and_once_a_second() {
    let (_, server) = Media::start().await;
    let home = Home::on(server).await;
    let address = home.listen().await;
    let mut owner = Live::open(&address, &home.owner, None).await.unwrap();
    let mut ana = Live::open(&address, &home.ana, None).await.unwrap();
    let sound = |name: &str| json!({ "type": "sound", "sound": name });
    ana.say(sound("sino")).await;
    ana.enter(&json!(2)).await;
    for name in ["inventado", "grilo", "tambor"] {
        ana.say(sound(name)).await;
    }
    ana.say(json!({ "type": "voice", "state": { "channelId": 2, "muted": true } })).await;
    for live in [&mut ana, &mut owner] {
        live.until("voice", |event| event["state"]["muted"] == true).await;
    }
    let heard = |live: &Live| live.events.iter().filter(|event| event["type"] == "sound").map(|event| event["sound"].clone()).collect::<Vec<_>>();
    assert_eq!((heard(&ana), heard(&owner)), (vec![json!("grilo")], vec![]));
}

#[tokio::test]
async fn direct_chats_take_calls_until_someone_blocks() {
    let (media, server) = Media::start().await;
    let circle = Circle::around(Home::on(server).await).await;
    let (ana, leo) = (circle.home.ana.as_str(), circle.leo.as_str());
    circle.befriend((ana, "ana"), (leo, "leo")).await;
    let channel = circle.open(ana, json!([3])).await.body["channelId"].clone();
    let call = format!("/api/channels/{channel}/call");
    assert_eq!((circle.status("POST", &call, leo, json!({})).await, circle.status("POST", &call, &circle.bia, json!({})).await), (200, 404));
    let address = circle.home.listen().await;
    let mut his = Live::open(&address, leo, None).await.unwrap();
    his.enter(&channel).await;
    circle.home.server.must("PUT", "/api/blocks/3", ana, json!({})).await;
    his.until("call.lost", |_| true).await;
    media.removed(&channel, 3).await;
    assert_eq!(circle.status("POST", &call, leo, json!({})).await, 403);
}

/// Servidor com a dona, Ana moderadora e Leo.
struct Watch {
    circle: Circle,
    role: i64,
}

impl Watch {
    async fn start(perms: i64) -> Self {
        let circle = Circle::start().await;
        let role = circle.home.role("Moderação", perms).await;
        circle.home.server.must("PUT", &format!("/api/roles/{role}/members/2"), &circle.home.owner, json!({})).await;
        Watch { circle, role }
    }

    fn server(&self) -> &Server {
        &self.circle.home.server
    }

    /// Ações do registro, da mais nova para a mais antiga.
    async fn audit(&self) -> Vec<String> {
        let reply = self.server().must("GET", "/api/spaces/1/audit", &self.circle.home.owner, json!({})).await;
        reply["entries"].as_array().unwrap().iter().map(|entry| entry["action"].as_str().unwrap().to_owned()).collect()
    }

    async fn bot(&self, body: Value) -> (i64, String) {
        let bot = self.server().must("POST", "/api/spaces/1/bots", &self.circle.home.owner, body).await;
        (bot["id"].as_i64().unwrap(), bot["token"].as_str().unwrap().to_owned())
    }
}

#[tokio::test]
async fn kicking_needs_the_permission_and_a_higher_role_and_cuts_access_at_once() {
    let watch = Watch::start(0).await;
    let (server, owner, ana, leo) = (watch.server(), &watch.circle.home.owner, &watch.circle.home.ana, &watch.circle.leo);
    assert_eq!(server.status("DELETE", "/api/spaces/1/members/3", ana, json!({})).await, 403);
    server.must("PATCH", &format!("/api/roles/{}", watch.role), owner, json!({ "perms": KICK })).await;
    // Nem a dona, nem a si mesma, nem quem está fora.
    for (target, status) in [(1, 403), (2, 403), (4, 404)] {
        assert_eq!(server.status("DELETE", &format!("/api/spaces/1/members/{target}"), ana, json!({})).await, status);
    }
    let his = server.must("POST", "/api/spaces/1/invites", leo, json!({})).await;
    let address = watch.circle.home.listen().await;
    let mut live = Live::open(&address, leo, None).await.unwrap();
    server.must("DELETE", "/api/spaces/1/members/3", ana, json!({})).await;
    live.until("space.changed", |_| true).await;
    assert_eq!(server.status("GET", "/api/spaces/1", leo, json!({})).await, 404);
    assert_eq!(server.status("POST", GERAL, leo, json!({ "body": "oi" })).await, 404);
    // O convite que ele tinha criado também acabou.
    assert_eq!(server.status("POST", "/api/invites/accept", leo, his).await, 404);
    assert_eq!(server.status("GET", "/api/spaces/1/audit", ana, json!({})).await, 403);
    assert_eq!(watch.audit().await[0], "expulsou leo (leo)");
}

#[tokio::test]
async fn a_ban_holds_against_new_invites_until_it_is_lifted() {
    let watch = Watch::start(BAN).await;
    let (server, owner, ana, leo) = (watch.server(), &watch.circle.home.owner, &watch.circle.home.ana, &watch.circle.leo);
    assert_eq!(server.status("PUT", "/api/spaces/1/bans/3", ana, json!({ "reason": "x".repeat(201) })).await, 400);
    server.must("PUT", "/api/spaces/1/bans/3", ana, json!({ "reason": "briga" })).await;
    let bans = server.must("GET", "/api/spaces/1/bans", ana, json!({})).await;
    assert_eq!((bans["bans"][0]["username"].as_str(), bans["bans"][0]["reason"].as_str()), (Some("leo"), Some("briga")));
    let invite = server.must("POST", "/api/spaces/1/invites", owner, json!({})).await;
    assert_eq!(server.status("POST", "/api/invites/accept", leo, invite.clone()).await, 403);
    assert_eq!(server.status("DELETE", "/api/spaces/1/bans/3", leo, json!({})).await, 404);
    server.must("DELETE", "/api/spaces/1/bans/3", ana, json!({})).await;
    assert_eq!(server.status("DELETE", "/api/spaces/1/bans/3", ana, json!({})).await, 404);
    server.must("POST", "/api/invites/accept", leo, invite).await;
    assert_eq!(watch.audit().await[..2], ["tirou o banimento de leo (leo)", "baniu leo (leo). Motivo: briga"]);
}

#[tokio::test]
async fn silence_allows_reading_only_takes_powers_away_and_ends_alone() {
    let watch = Watch::start(MUTE | MANAGE_CHANNELS).await;
    let (server, owner, ana, leo) = (watch.server(), &watch.circle.home.owner, &watch.circle.home.ana, &watch.circle.leo);
    let id = watch.circle.home.say(owner, "oi").await;
    let mute = async |who: &str, target: i64, minutes: i64| {
        server.status("PUT", &format!("/api/spaces/1/mutes/{target}"), who, json!({ "minutes": minutes })).await
    };
    assert_eq!((mute(ana, 3, 40_321).await, mute(ana, 3, -1).await, mute(ana, 1, 5).await), (400, 400, 403));
    assert_eq!(mute(ana, 3, 1440).await, 200);
    let refused = server.call("POST", GERAL, leo, json!({ "body": "oi" })).await;
    assert!(refused.status == 403 && refused.body["error"].as_str().unwrap().contains("silêncio"));
    assert_eq!(server.status("GET", GERAL, leo, json!({})).await, 200);
    assert_eq!(server.status("PUT", &format!("/api/messages/{id}/reactions"), leo, json!({ "emoji": "👍" })).await, 403);

    assert_eq!(mute(owner, 2, 10).await, 200);
    assert_eq!(server.status("POST", "/api/spaces/1/channels", ana, json!({ "kind": "text", "name": "x" })).await, 403);
    assert_eq!(mute(ana, 3, 0).await, 403);
    server.sql("UPDATE members SET muted_until = 1 WHERE user_id = 3").await;
    assert_eq!(server.status("POST", GERAL, leo, json!({ "body": "voltei" })).await, 201);
    assert_eq!(mute(owner, 2, 0).await, 200);
    assert_eq!(watch.audit().await[..3], ["encerrou o silêncio de ana (ana)", "silenciou ana (ana) por 10 min", "silenciou leo (leo) por 1 dia"]);
}

#[tokio::test]
async fn the_record_comes_in_pages() {
    let home = Home::start().await;
    for number in 0..60 {
        home.server.must("PATCH", "/api/spaces/1", &home.owner, json!({ "name": format!("Quintal {number}") })).await;
    }
    let page = async |rest: &str| home.server.must("GET", &format!("/api/spaces/1/audit{rest}"), &home.owner, json!({})).await;
    let first = page("").await;
    let entries = first["entries"].as_array().unwrap();
    assert_eq!((entries.len(), &first["more"]), (50, &json!(true)));
    let second = page(&format!("?before={}", entries[49]["id"])).await;
    assert_eq!((second["entries"].as_array().unwrap().len(), &second["more"]), (10, &json!(false)));
    assert_eq!(second["entries"][9]["action"], "mudou o nome do servidor para Quintal 0");
}

#[tokio::test]
async fn each_person_sees_their_invites_the_admin_sees_all_and_a_deleted_one_is_worthless() {
    let circle = Circle::start().await;
    let Home { server, owner, ana } = &circle.home;
    let mine = server.must("POST", "/api/spaces/1/invites", ana, json!({})).await["code"].as_str().unwrap().to_owned();
    let codes = async |who: &str| {
        let reply = server.must("GET", "/api/spaces/1/invites", who, json!({})).await;
        reply["invites"].as_array().unwrap().iter().map(|invite| invite["code"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(codes(ana).await, [mine.as_str()]);
    assert!(codes(&circle.leo).await.is_empty() && codes(owner).await.contains(&mine));
    let path = format!("/api/invites/{mine}");
    assert_eq!((server.status("DELETE", &path, &circle.leo, json!({})).await, server.status("DELETE", &path, &circle.bia, json!({})).await), (404, 404));
    server.must("DELETE", &path, owner, json!({})).await;
    assert_eq!(server.status("POST", "/api/invites/accept", &circle.bia, json!({ "code": mine })).await, 404);
}

#[tokio::test]
async fn a_bot_reads_and_writes_in_its_space_and_nothing_else() {
    let watch = Watch::start(0).await;
    let (server, owner, ana) = (watch.server(), &watch.circle.home.owner, &watch.circle.home.ana);
    assert_eq!(server.status("POST", "/api/spaces/1/bots", ana, json!({ "name": "Lembrete" })).await, 403);
    let (id, token) = watch.bot(json!({ "name": "Lembrete" })).await;
    let bot = format!("Bot {token}");
    let address = watch.circle.home.listen().await;
    let mut live = Live::open(&address, &bot, None).await.unwrap();
    watch.circle.home.say(owner, "que horas?").await;
    live.message("que horas?").await;
    let sent = server.must("POST", GERAL, &bot, json!({ "body": "às 18h" })).await;
    assert_eq!((&sent["message"]["author_bot"], &sent["message"]["author_id"]), (&json!(1), &json!(id)));
    for (method, path) in [
        ("POST", "/api/spaces"),
        ("DELETE", "/api/spaces/1"),
        ("POST", "/api/spaces/1/leave"),
        ("POST", "/api/me/password"),
        ("GET", "/api/people"),
        ("POST", "/api/spaces/1/invites"),
        ("GET", "/api/spaces/1/bots"),
        ("POST", "/api/channels/2/call"),
        ("PUT", "/api/alerts"),
    ] {
        assert_eq!(server.status(method, path, &bot, json!({})).await, 403, "{method} {path}");
    }
    // Sem senha, sem amizade, sem servidor para cuidar.
    let space = server.must("GET", "/api/spaces/1", owner, json!({})).await;
    let member = space["members"].as_array().unwrap().iter().find(|member| member["id"] == id).unwrap().clone();
    let username = member["username"].as_str().unwrap();
    assert_eq!((&member["bot"], server.login(username, "").await.status), (&json!(1), 401));
    assert_eq!(server.status("POST", "/api/friends", ana, json!({ "username": username })).await, 404);
    assert_eq!(server.status("POST", "/api/spaces/1/transfer", owner, json!({ "userId": id })).await, 400);
    // A chave não aparece no banco nem na lista.
    let list = server.must("GET", "/api/spaces/1/bots", owner, json!({})).await;
    assert!(list["bots"][0]["display_name"] == "Lembrete" && !list.to_string().contains(&token));

    server.must("DELETE", &format!("/api/spaces/1/bots/{id}"), owner, json!({})).await;
    assert_eq!(server.status("GET", "/api/me", &bot, json!({})).await, 401);
    while let Some(Ok(message)) = timeout(Duration::from_secs(5), live.socket.next()).await.expect("a conexão do robô não caiu") {
        drop(message);
    }
    assert_eq!(watch.audit().await[..2], ["apagou o robô Lembrete", "criou o robô Lembrete"]);
}

#[tokio::test]
async fn a_bot_moderates_only_with_a_role_and_loses_its_key_when_kicked() {
    let watch = Watch::start(KICK).await;
    let (server, owner, ana) = (watch.server(), &watch.circle.home.owner, &watch.circle.home.ana);
    let (id, token) = watch.bot(json!({ "name": "Porteiro" })).await;
    let bot = format!("Bot {token}");
    assert_eq!(server.status("DELETE", "/api/spaces/1/members/3", &bot, json!({})).await, 403);
    let role = watch.circle.home.role("Portaria", KICK).await;
    server.must("PUT", &format!("/api/roles/{role}/members/{id}"), owner, json!({})).await;
    server.must("DELETE", "/api/spaces/1/members/3", &bot, json!({})).await;
    server.must("DELETE", &format!("/api/spaces/1/members/{id}"), ana, json!({})).await;
    assert_eq!(server.status("GET", "/api/me", &bot, json!({})).await, 401);
}

#[tokio::test]
async fn a_webhook_writes_only_text_only_in_its_channel_and_30_times_a_minute() {
    let watch = Watch::start(0).await;
    let (server, owner) = (watch.server(), &watch.circle.home.owner);
    for channel in [2, 99] {
        assert_eq!(server.status("POST", "/api/spaces/1/bots", owner, json!({ "name": "Placar", "channelId": channel })).await, 400);
    }
    let (id, token) = watch.bot(json!({ "name": "Placar", "channelId": 1 })).await;
    let path = format!("/api/webhooks/{token}");
    let sent = server.must("POST", &path, "", json!({ "body": "2 a 1", "poll": { "options": ["a", "b"] } })).await;
    let message = &sent["message"];
    assert_eq!((&message["channel_id"], &message["author_name"], &message["poll"]), (&json!(1), &json!("Placar"), &Value::Null));
    // O endereço não vale como chave de robô, e o webhook não é membro.
    assert_eq!(server.status("GET", "/api/me", &format!("Bot {token}"), json!({})).await, 401);
    let space = server.must("GET", "/api/spaces/1", owner, json!({})).await;
    assert!(space["members"].as_array().unwrap().iter().all(|member| member["id"] != id));
    assert_eq!(server.status("POST", "/api/webhooks/nada", "", json!({ "body": "oi" })).await, 404);
    for _ in 0..29 {
        assert_eq!(server.status("POST", &path, "", json!({ "body": "gol" })).await, 201);
    }
    assert_eq!(server.status("POST", &path, "", json!({ "body": "demais" })).await, 429);
    server.must("DELETE", "/api/channels/1", owner, json!({})).await;
    assert_eq!(server.status("POST", &path, "", json!({ "body": "gol" })).await, 404);
}

#[tokio::test]
async fn alerts_follow_the_channel_then_the_space_and_only_reach_who_sees_it() {
    let watch = Watch::start(0).await;
    let (server, owner, ana, leo) = (watch.server(), &watch.circle.home.owner, &watch.circle.home.ana, &watch.circle.leo);
    let address = watch.circle.home.listen().await;
    let mut hers = Live::open(&address, ana, None).await.unwrap();
    let mut his = Live::open(&address, leo, None).await.unwrap();
    let mut own = Live::open(&address, owner, None).await.unwrap();
    let set = async |who: &str, target: &str, id: i64, level: Value| {
        server.status("PUT", "/api/alerts", who, json!({ "target": target, "targetId": id, "level": level })).await
    };
    watch.circle.home.say(owner, "primeira").await;
    his.until("alert", |event| event["title"] == "dona em geral, Quintal" && event["body"] == "primeira").await;
    hers.until("alert", |_| true).await;

    assert_eq!(set(ana, "space", 1, json!("none")).await, 200);
    assert_eq!(set(leo, "channel", 1, json!("none")).await, 200);
    let space = server.must("GET", "/api/spaces/1", ana, json!({})).await;
    assert_eq!((&space["alert"], &space["channels"][0]["alert"]), (&json!("none"), &Value::Null));
    watch.circle.home.say(owner, "segunda").await;
    // Quem silenciou recebe a mensagem, sem aviso e sem marca de novidade.
    assert_eq!(server.must("GET", "/api/spaces", ana, json!({})).await["spaces"][0]["unread"], false);
    // O canal vale mais que o servidor.
    assert_eq!(set(ana, "channel", 1, json!("all")).await, 200);
    assert_eq!(server.must("GET", "/api/spaces", ana, json!({})).await["spaces"][0]["unread"], true);
    let third = watch.circle.home.say(owner, "terceira").await;
    hers.until("alert", |event| event["body"] == "terceira").await;
    assert!(!hers.events.iter().any(|event| event["type"] == "alert" && event["body"] == "segunda"));

    // Voltou ao padrão. Tópico não avisa, e canal fechado não avisa quem não o vê.
    assert_eq!(set(leo, "channel", 1, Value::Null).await, 200);
    server.must("POST", GERAL, owner, json!({ "body": "no tópico", "thread": third })).await;
    watch.circle.home.deny("user", 3, 0, VIEW).await;
    watch.circle.home.say(owner, "quarta").await;
    watch.circle.home.deny("user", 3, 0, 0).await;
    watch.circle.home.say(owner, "quinta").await;
    his.until("alert", |event| event["body"] == "quinta").await;
    let told: Vec<_> = his.events.iter().filter(|event| event["type"] == "alert").map(|event| event["body"].as_str().unwrap()).collect();
    assert_eq!(told, ["primeira", "quinta"]);
    own.message("quinta").await;
    assert!(!own.events.iter().any(|event| event["type"] == "alert"));

    let refused = [set(&watch.circle.bia, "space", 1, json!("none")).await, set(ana, "channel", 99, json!("none")).await, set(ana, "space", 1, json!("tudo")).await];
    assert_eq!(refused, [404, 404, 400]);
}

#[tokio::test]
async fn a_direct_message_alerts_with_the_name_until_the_chat_is_muted() {
    let circle = Circle::start().await;
    let Home { server, owner, ana } = &circle.home;
    let address = circle.home.listen().await;
    let mut hers = Live::open(&address, ana, None).await.unwrap();
    let chat = server.must("POST", "/api/direct", owner, json!({ "userIds": [2] })).await;
    assert_eq!(circle.say(owner, &chat["channelId"]).await, 201);
    hers.until("alert", |event| event["title"] == "dona" && event["direct"] == true && event["spaceId"] == chat["id"]).await;
    server.must("PUT", "/api/alerts", ana, json!({ "target": "channel", "targetId": chat["channelId"], "level": "none" })).await;
    hers.until("direct.changed", |_| true).await;
    let list = server.must("GET", "/api/direct", ana, json!({})).await;
    assert_eq!((&list["direct"][0]["alert"], &list["direct"][0]["unread"]), (&json!("none"), &json!(false)));
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfoto";

#[tokio::test]
async fn a_new_avatar_reaches_who_knows_the_person_and_the_old_one_is_gone() {
    let circle = Circle::start().await;
    let Home { server, owner, ana } = &circle.home;
    let address = circle.home.listen().await;
    let mut hers = Live::open(&address, ana, None).await.unwrap();
    let mut stranger = Live::open(&address, &circle.bia, None).await.unwrap();
    let put = async |who: &str, path: &str, data: &[u8]| circle.home.bytes("PUT", who, path, data.to_vec()).await.0;
    assert_eq!(put(owner, "/api/me/avatar", b"texto").await, 400);
    assert_eq!(put(owner, "/api/me/avatar", &[PNG, &vec![0; 1_000_000]].concat()).await, 413);
    assert_eq!(put(owner, "/api/me/avatar", PNG).await, 200);
    hers.until("person.changed", |event| event["userId"] == 1 && event["avatar"].is_string()).await;
    let first = server.must("GET", "/api/me", owner, json!({})).await["user"]["avatar"].as_str().unwrap().to_owned();
    let path = format!("/api/images/{first}");
    assert_eq!(circle.home.bytes("GET", ana, &path, Vec::new()).await, (200, "image/png".into(), PNG.to_vec()));
    assert_eq!(server.status("GET", &path, "", json!({})).await, 401);
    let id = circle.home.say(owner, "oi").await;
    let page = server.must("GET", GERAL, ana, json!({})).await;
    assert_eq!((&page["messages"][0]["id"], &page["messages"][0]["author_avatar"]), (&json!(id), &json!(first)));
    let space = circle.home.space(ana).await;
    assert!(space["members"].as_array().unwrap().iter().any(|member| member["avatar"] == json!(first)));

    assert_eq!(put(owner, "/api/me/avatar", PNG).await, 200);
    assert_eq!(server.status("GET", &path, ana, json!({})).await, 404);
    server.must("DELETE", "/api/me/avatar", owner, json!({})).await;
    assert_eq!(circle.home.count("images").await, 0);
    // Quem não divide servidor nem amizade não fica sabendo.
    server.must("POST", "/api/friends", &circle.bia, json!({ "username": "leo" })).await;
    stranger.until("people.changed", |_| true).await;
    assert!(!stranger.events.iter().any(|event| event["type"] == "person.changed"));
}

#[tokio::test]
async fn only_who_runs_the_space_changes_its_icon_cover_and_emojis() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let send = async |method: &str, who: &str, path: &str| home.bytes(method, who, path, PNG.to_vec()).await.0;
    for path in ["/api/spaces/1/icon", "/api/spaces/1/cover"] {
        assert_eq!((send("PUT", ana, path).await, send("PUT", owner, path).await, send("PUT", owner, path).await), (403, 200, 200));
    }
    let space = home.space(ana).await["space"].clone();
    assert!(space["icon"].is_string() && space["cover"].is_string());
    assert_eq!(server.must("GET", "/api/spaces", ana, json!({})).await["spaces"][0]["icon"], space["icon"]);
    let emoji = |name: &str| format!("/api/spaces/1/emojis?name={name}");
    assert_eq!(send("POST", ana, &emoji("gato")).await, 403);
    assert_eq!((send("POST", owner, &emoji("Gato")).await, send("POST", owner, &emoji("gato")).await, send("POST", owner, &emoji("a-b")).await), (200, 409, 400));
    assert_eq!(home.count("images").await, 3);
    assert_eq!(home.space(ana).await["emojis"][0]["name"], "gato");

    // O emoji do servidor também serve para reagir; um que não existe, não.
    let id = home.say(owner, "olha :gato:").await;
    let path = format!("/api/messages/{id}/reactions");
    assert_eq!(server.status("PUT", &path, ana, json!({ "emoji": ":gato:" })).await, 200);
    assert_eq!(server.status("PUT", &path, ana, json!({ "emoji": ":rato:" })).await, 400);
    assert_eq!((send("DELETE", ana, "/api/emojis/1").await, send("DELETE", owner, "/api/emojis/1").await), (403, 200));
    server.must("DELETE", "/api/spaces/1/icon", owner, json!({})).await;
    assert_eq!(home.count("images").await, 1);
    server.must("DELETE", "/api/spaces/1", owner, json!({})).await;
    assert_eq!(home.count("images").await, 0);
}

#[tokio::test]
async fn a_mention_reaches_the_person_the_role_or_everyone_even_when_only_mentions_alert() {
    let watch = Watch::start(0).await;
    let home = &watch.circle.home;
    let (server, owner, ana, leo) = (watch.server(), &home.owner, &home.ana, &watch.circle.leo);
    let address = home.listen().await;
    let mut hers = Live::open(&address, ana, None).await.unwrap();
    server.must("PUT", "/api/alerts", ana, json!({ "target": "space", "targetId": 1, "level": "mentions" })).await;
    let mentions = async |id: i64| {
        let page = server.must("GET", GERAL, owner, json!({})).await;
        let message = page["messages"].as_array().unwrap().iter().find(|message| message["id"] == id).unwrap().clone();
        let mut called: Vec<i64> = message["mentions"].as_array().unwrap().iter().map(|user| user.as_i64().unwrap()).collect();
        called.sort();
        called
    };
    let summary = async |who: &str| {
        let space = server.must("GET", "/api/spaces", who, json!({})).await["spaces"][0].clone();
        (space["unread"] == true, space["mentions"].as_i64().unwrap())
    };
    home.say(owner, "sem ninguém").await;
    assert_eq!(summary(ana).await, (false, 0));
    let first = home.say(owner, "oi @Ana e @dona").await;
    assert_eq!((mentions(first).await, summary(ana).await, summary(leo).await), (vec![2], (true, 1), (true, 0)));
    hers.until("alert", |event| event["title"] == "dona chamou você em geral, Quintal").await;
    assert!(!hers.events.iter().any(|event| event["type"] == "alert" && event["body"] == "sem ninguém"));

    let role = home.role("Festa Junina", 0).await;
    server.must("PUT", &format!("/api/roles/{role}/members/3"), owner, json!({})).await;
    assert_eq!(mentions(home.say(ana, "ajuda, @festa junina").await).await, [3]);
    // Só quem modera chama todo mundo.
    assert!(mentions(home.say(ana, "@todos").await).await.is_empty());
    assert_eq!(mentions(home.say(owner, "@todos").await).await, [2, 3]);
    let reply = server.must("POST", GERAL, leo, json!({ "body": "oi", "replyTo": first })).await;
    assert_eq!(reply["message"]["mentions"], json!([1]));

    // Editar muda o destaque sem avisar de novo; ler limpa a conta, e tópico também chama.
    server.must("PATCH", &format!("/api/messages/{first}"), owner, json!({ "body": "oi @leo" })).await;
    assert_eq!((mentions(first).await, summary(ana).await.1, summary(leo).await.1), (vec![3], 1, 2));
    server.must("POST", GERAL, owner, json!({ "body": "no tópico, @ana", "thread": first })).await;
    hers.until("alert", |event| event["body"] == "no tópico, @ana").await;
    assert_eq!(home.space(ana).await["channels"][0]["mentions"], 2);
    server.must("POST", "/api/channels/1/read", ana, json!({ "messageId": 999 })).await;
    assert_eq!(summary(ana).await, (false, 0));
    // Quem não vê o canal não é chamado.
    home.deny("user", 3, 0, VIEW).await;
    assert!(mentions(home.say(owner, "@leo?").await).await.is_empty());
}

#[tokio::test]
async fn pinning_follows_who_moderates_and_is_free_in_a_direct_chat() {
    let circle = Circle::start().await;
    let Home { server, owner, ana } = &circle.home;
    let id = circle.home.say(ana, "endereço da festa").await;
    let path = format!("/api/messages/{id}/pin");
    assert_eq!(server.status("PUT", &path, ana, json!({})).await, 403);
    assert_eq!(server.must("PUT", &path, owner, json!({})).await["message"]["pinned"], 1);
    circle.home.say(ana, "outra").await;
    assert_eq!(circle.home.bodies("/api/channels/1/pins", ana).await.unwrap(), ["endereço da festa"]);
    assert_eq!(circle.home.bodies("/api/channels/1/pins", &circle.bia).await, Err(404));
    server.must("DELETE", &path, owner, json!({})).await;
    assert!(circle.home.bodies("/api/channels/1/pins", ana).await.unwrap().is_empty());

    let chat = server.must("POST", "/api/direct", owner, json!({ "userIds": [2] })).await;
    let messages = format!("/api/channels/{}/messages", chat["channelId"]);
    let sent = server.must("POST", &messages, owner, json!({ "body": "senha do wi-fi" })).await;
    server.must("PUT", &format!("/api/messages/{}/pin", sent["message"]["id"]), ana, json!({})).await;
    server.must("PUT", "/api/blocks/1", ana, json!({})).await;
    assert_eq!(server.status("DELETE", &format!("/api/messages/{}/pin", sent["message"]["id"]), owner, json!({})).await, 403);
}

#[tokio::test]
async fn an_invisible_person_looks_away_and_do_not_disturb_silences_alerts() {
    let circle = Circle::start().await;
    let Home { server, owner, ana } = &circle.home;
    let address = circle.home.listen().await;
    let mut hers = Live::open(&address, ana, None).await.unwrap();
    let own = Live::open(&address, owner, None).await.unwrap();
    assert!(own.events[0]["online"].as_array().unwrap().contains(&json!(2)));
    hers.until("presence", |event| event["userId"] == 1 && event["online"] == true).await;
    for bad in [json!({ "mode": "sumido" }), json!({ "displayName": "" }), json!({ "bio": "a".repeat(301) })] {
        assert_eq!(server.status("PATCH", "/api/me", owner, bad).await, 400);
    }
    let me = server.must("PATCH", "/api/me", owner, json!({ "status": "de férias", "mode": "invisible" })).await;
    assert_eq!((&me["user"]["mode"], &me["user"]["status_text"]), (&json!("invisible"), &json!("de férias")));
    hers.until("presence", |event| event["userId"] == 1 && event["online"] == false).await;
    // Nada conta a ela que a dona está escondida.
    assert!(!hers.events.iter().any(|event| event.to_string().contains("invisible")));
    assert!(!circle.home.space(ana).await.to_string().contains("invisible"));
    let again = Live::open(&address, ana, None).await.unwrap();
    assert!(!again.events[0]["online"].as_array().unwrap().contains(&json!(1)));

    let me = server.must("PATCH", "/api/me", owner, json!({ "mode": "online", "status": "" })).await;
    assert_eq!((&me["user"]["status_text"], &me["user"]["display_name"]), (&json!(""), &json!("dona")));
    hers.until("presence", |event| event["userId"] == 1 && event["online"] == true).await;
    server.must("PATCH", "/api/me", ana, json!({ "mode": "dnd" })).await;
    circle.home.say(owner, "@ana oi").await;
    server.must("PATCH", "/api/me", ana, json!({ "mode": "away" })).await;
    circle.home.say(owner, "@ana voltou?").await;
    hers.until("alert", |event| event["body"] == "@ana voltou?").await;
    assert_eq!(hers.events.iter().filter(|event| event["type"] == "alert").count(), 1);
}

#[tokio::test]
async fn a_forwarded_message_takes_its_files_and_calls_no_one() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    server.must("POST", "/api/spaces/1/channels", owner, json!({ "name": "cartas", "kind": "text" })).await;
    let photo = b"GIF89a dancando".to_vec();
    let (_, file) = home.upload(owner, "danca.gif", photo.clone()).await;
    let sent = server.must("POST", GERAL, owner, json!({ "body": "olha isso @ana", "files": [file["id"]] })).await["message"].clone();
    let path = format!("/api/messages/{}/forward", sent["id"]);
    let body = json!({ "channelId": 3, "nonce": "um" });
    let copy = server.must("POST", &path, ana, body.clone()).await["message"].clone();
    assert_eq!((&copy["body"], &copy["forwarded"], &copy["mentions"], &copy["author_name"]), (&sent["body"], &json!(1), &json!([]), &json!("ana")));
    // O mesmo pedido de novo não repete a mensagem nem o arquivo.
    assert_eq!(server.must("POST", &path, ana, body).await["message"]["id"], copy["id"]);
    assert_eq!(home.count("files").await, 2);
    let edit = format!("/api/messages/{}", copy["id"]);
    assert_eq!(server.status("PATCH", &edit, ana, json!({ "body": "outra coisa" })).await, 400);
    // A cópia vive sem a original.
    server.must("DELETE", &format!("/api/messages/{}", sent["id"]), owner, json!({})).await;
    assert_eq!(home.download(ana, &copy["files"][0]).await, (200, "image/gif".into(), photo));

    let poll = json!({ "body": "Vamos?", "poll": { "options": ["sim", "não"] } });
    let poll = server.must("POST", GERAL, owner, poll).await["message"]["id"].clone();
    assert_eq!(server.status("POST", &format!("/api/messages/{poll}/forward"), ana, json!({ "channelId": 3 })).await, 400);
    // Quem não vê a mensagem não a leva, e ninguém escreve onde não pode.
    let secret = home.say(owner, "segredo").await;
    let names = async |who: &str| {
        let reply = server.must("GET", "/api/channels", who, json!({})).await;
        reply["channels"].as_array().unwrap().iter().map(|row| row["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(names(ana).await, ["geral", "cartas"]);
    home.deny("role", 1, 0, SEND).await;
    assert_eq!(names(ana).await, ["cartas"]);
    assert_eq!(server.status("POST", &format!("/api/messages/{secret}/forward"), ana, json!({ "channelId": 1 })).await, 403);
    home.deny("role", 1, 0, VIEW).await;
    assert_eq!(server.status("POST", &format!("/api/messages/{secret}/forward"), ana, json!({ "channelId": 3 })).await, 404);
}

#[tokio::test]
async fn kept_gifs_are_private_and_can_be_sent_again() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let send = async |name: &str, data: &[u8]| {
        let file = home.upload(owner, name, data.to_vec()).await.1["id"].clone();
        server.must("POST", GERAL, owner, json!({ "files": [file] })).await;
        file.as_str().unwrap().to_owned()
    };
    let (gif, photo) = (send("a.gif", b"GIF89a oi").await, send("a.png", PNG).await);
    let path = |file: &str| format!("/api/gifs/{file}");
    assert_eq!((server.status("PUT", &path(&gif), ana, json!({})).await, server.status("PUT", &path(&photo), ana, json!({})).await), (200, 400));
    let kept = async |who: &str| server.must("GET", "/api/gifs", who, json!({})).await["gifs"].as_array().unwrap().len();
    assert_eq!((kept(ana).await, kept(owner).await), (1, 0));
    let sent = server.must("POST", GERAL, ana, json!({ "copies": [gif] })).await["message"].clone();
    assert_eq!((&sent["files"][0]["type"], &sent["body"]), (&json!("image/gif"), &json!("")));
    // Perder o acesso ao canal esconde o GIF e impede de mandar de novo.
    home.deny("role", 1, 0, VIEW).await;
    let talk = json!({ "body": "x", "copies": [gif] });
    assert_eq!((kept(ana).await, server.status("POST", GERAL, ana, talk).await), (0, 404));
    server.must("DELETE", &path(&gif), ana, json!({})).await;
    assert_eq!(home.count("gifs").await, 0);
}

#[tokio::test]
async fn a_sticker_shares_the_names_but_does_not_react() {
    let home = Home::start().await;
    let Home { server, owner, .. } = &home;
    let add = async |name: &str, rest: &str, data: &[u8]| home.bytes("POST", owner, &format!("/api/spaces/1/emojis?name={name}{rest}"), data.to_vec()).await.0;
    assert_eq!((add("gato", "", PNG).await, add("gato", "&sticker=1", PNG).await, add("festa", "&sticker=1", b"GIF89a oi").await), (200, 409, 200));
    let emojis = home.space(owner).await["emojis"].clone();
    let flags = |at: usize| (emojis[at]["name"].clone(), emojis[at]["sticker"].clone(), emojis[at]["moves"].clone());
    assert_eq!((flags(0), flags(1)), ((json!("festa"), json!(1), json!(1)), (json!("gato"), json!(0), json!(0))));
    let id = home.say(owner, ":festa:").await;
    assert_eq!(server.status("PUT", &format!("/api/messages/{id}/reactions"), owner, json!({ "emoji": ":festa:" })).await, 400);
}

#[tokio::test]
async fn the_entrance_sound_plays_once_for_who_is_in_the_call() {
    let (_, server) = Media::start().await;
    let home = Home::on(server).await;
    let Home { server, owner, ana } = &home;
    assert_eq!(server.status("PATCH", "/api/me", ana, json!({ "entrance": "inventado" })).await, 400);
    let me = server.must("PATCH", "/api/me", ana, json!({ "entrance": "corneta" })).await;
    assert_eq!(me["user"]["entrance"], "corneta");
    let address = home.listen().await;
    let mut dona = Live::open(&address, owner, None).await.unwrap();
    let mut live = Live::open(&address, ana, None).await.unwrap();
    dona.enter(&json!(2)).await;
    live.enter(&json!(2)).await;
    for one in [&mut dona, &mut live] {
        one.until("sound", |event| event["sound"] == "corneta" && event["entrance"] == true && event["userId"] == 2).await;
    }
    // Sair e voltar em seguida, ou só mudar o microfone, não toca de novo.
    live.say(json!({ "type": "voice", "state": null })).await;
    live.enter(&json!(2)).await;
    live.say(json!({ "type": "voice", "state": { "channelId": 2, "muted": true } })).await;
    dona.until("voice", |event| event["userId"] == 2 && event["state"]["muted"] == true).await;
    assert_eq!(dona.events.iter().filter(|event| event["type"] == "sound").count(), 1);
}

#[tokio::test]
async fn each_computer_shows_up_once_and_can_be_disconnected() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let enter = async |device: &str| {
        let body = json!({ "username": "ana", "password": PASSWORD, "device": device });
        server.call("POST", "/api/login", "", body).await.cookie().to_owned()
    };
    let list = async |who: &str| server.must("GET", "/api/me/sessions", who, json!({})).await["sessions"].as_array().unwrap().clone();
    let names = |rows: &[Value]| rows.iter().map(|row| (row["device"].as_str().unwrap().to_owned(), row["current"] == 1)).collect::<Vec<_>>();
    let old = enter("SALA").await;
    let sala = enter("SALA").await;
    assert_eq!(server.status("GET", "/api/me", &old, json!({})).await, 401);
    let quarto = enter("QUARTO").await;
    let rows = list(&quarto).await;
    assert_eq!(names(&rows), [("QUARTO".to_owned(), true), ("SALA".into(), false), ("".into(), false)]);
    assert!(rows.iter().all(|row| row.get("token_hash").is_none()));

    // Conectada, a sessão não cai quando outro computador de mesmo nome entra; desconectada pela lista, cai na hora.
    let address = home.listen().await;
    let mut live = Live::open(&address, &sala, None).await.unwrap();
    let twin = enter("SALA").await;
    assert_eq!(server.status("GET", "/api/me", &sala, json!({})).await, 200);
    let id = list(&sala).await[0]["id"].clone();
    // Ninguém encerra a sessão de outra pessoa.
    server.must("DELETE", &format!("/api/me/sessions/{id}"), owner, json!({})).await;
    assert_eq!(server.status("GET", "/api/me", &sala, json!({})).await, 200);
    server.must("DELETE", &format!("/api/me/sessions/{id}"), &quarto, json!({})).await;
    loop {
        match timeout(Duration::from_secs(5), live.socket.next()).await.unwrap() {
            Some(Ok(Message::Close(frame))) => break assert_eq!(u16::from(frame.unwrap().code), 4001),
            Some(Ok(_)) => {}
            other => panic!("{other:?}"),
        }
    }
    server.must("DELETE", "/api/me/sessions", &quarto, json!({})).await;
    let mut left = Vec::new();
    for who in [&sala, &twin, ana, &quarto, owner] {
        left.push(server.status("GET", "/api/me", who, json!({})).await);
    }
    assert_eq!(left, [401, 401, 401, 200, 200]);
}

#[tokio::test]
async fn each_person_chooses_who_talks_and_who_asks_for_friendship() {
    let circle = Circle::start().await;
    let server = &circle.home.server;
    let (owner, ana, bia) = (&circle.home.owner, &circle.home.ana, &circle.bia);
    assert_eq!(server.status("PATCH", "/api/me", owner, json!({ "talkFrom": "qualquer" })).await, 400);
    let me = server.must("PATCH", "/api/me", owner, json!({ "talkFrom": "friends", "askFrom": "shared" })).await["user"].clone();
    assert_eq!((&me["talk_from"], &me["ask_from"]), (&json!("friends"), &json!("shared")));
    // Os outros não veem essa escolha.
    let space = circle.home.space(ana).await;
    assert!(space["members"].as_array().unwrap().iter().all(|member| member.get("talk_from").is_none()));
    assert_eq!(circle.open(ana, json!([1])).await.status, 403);
    // Bia não divide servidor com a dona.
    assert_eq!((circle.ask(bia, "dona").await, circle.ask(ana, "dona").await), (403, 200));
    server.must("PUT", "/api/friends/2", owner, json!({})).await;
    assert_eq!(circle.open(ana, json!([1])).await.status, 200);
    server.must("PATCH", "/api/me", ana, json!({ "askFrom": "none" })).await;
    assert_eq!(circle.ask(bia, "ana").await, 403);
}

#[tokio::test]
async fn who_moderates_moves_and_disconnects_people_in_calls() {
    let (_, server) = Media::start().await;
    let home = Home::on(server).await;
    let Home { server, owner, ana } = &home;
    server.must("POST", "/api/spaces/1/channels", owner, json!({ "name": "Varanda", "kind": "voice" })).await;
    let path = |who: i64| format!("/api/spaces/1/voice/{who}");
    let to = json!({ "channelId": 3 });
    assert_eq!(server.status("PUT", &path(2), owner, to.clone()).await, 404);
    let address = home.listen().await;
    let mut dona = Live::open(&address, owner, None).await.unwrap();
    let mut live = Live::open(&address, ana, None).await.unwrap();
    dona.enter(&json!(2)).await;
    live.enter(&json!(2)).await;
    dona.until("voice", |event| event["userId"] == 2 && event["channelId"] == 2).await;
    // Ninguém mexe em quem está acima, nem manda para um canal de texto.
    assert_eq!((server.status("PUT", &path(1), ana, to.clone()).await, server.status("PUT", &path(2), owner, json!({ "channelId": 1 })).await), (403, 400));
    server.must("PUT", &path(2), owner, to).await;
    live.until("call.move", |event| event["channelId"] == 3 && event["name"] == "Varanda" && event["spaceId"] == 1).await;
    live.enter(&json!(3)).await;
    server.must("PUT", &path(2), owner, json!({})).await;
    live.until("call.lost", |_| true).await;
    dona.until("voice", |event| event["userId"] == 2 && event["channelId"] == 3 && event["state"].is_null()).await;
    assert!(!dona.events.iter().any(|event| event["type"] == "call.move"));
}

#[tokio::test]
async fn each_person_dresses_their_own_card_and_the_others_see_it() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let address = home.listen().await;
    let mut live = Live::open(&address, ana, None).await.unwrap();
    let put = async |path: &str, data: &[u8]| home.bytes("PUT", owner, path, data.to_vec()).await.0;
    assert_eq!((put("/api/me/avatar", b"GIF89a rosto").await, put("/api/me/banner", PNG).await), (200, 200));
    let look = json!({ "top": "#FF00AA", "bottom": "", "font": 3, "frame": 2, "effect": 612, "estranho": "<script>" });
    let me = server.must("PATCH", "/api/me", owner, json!({ "look": look })).await["user"].clone();
    let kept: Value = serde_json::from_str(me["look"].as_str().unwrap()).unwrap();
    assert_eq!(kept, json!({ "top": "#ff00aa", "font": 3, "frame": 2, "effect": 612 }));
    live.until("person.changed", |event| event["look"] == me["look"] && event["banner"] == me["banner"] && event["moving"] == me["avatar"]).await;
    let seen = home.space(ana).await["members"].as_array().unwrap().iter().find(|member| member["id"] == 1).unwrap().clone();
    assert_eq!((&seen["look"], &seen["banner"], &seen["moving"]), (&me["look"], &me["banner"], &me["avatar"]));
    for bad in [json!([]), json!({ "font": 99 }), json!({ "ring": 5000 }), json!({ "effect": -1 }), json!({ "top": "red" }), json!({ "ink": "#12345" })] {
        assert_eq!(server.status("PATCH", "/api/me", owner, json!({ "look": bad })).await, 400);
    }
    // A capa trocada ou tirada não fica no banco.
    assert_eq!(put("/api/me/banner", PNG).await, 200);
    assert_eq!(home.count("images").await, 2);
    server.must("DELETE", "/api/me/banner", owner, json!({})).await;
    assert_eq!(home.count("images").await, 1);
}

#[tokio::test]
async fn who_talks_in_the_call_says_what_it_is_about_until_it_empties() {
    let (_, server) = Media::start().await;
    let home = Home::on(server).await;
    let Home { server, owner, ana } = &home;
    let put = async |who: &str, text: Value| server.status("PUT", "/api/channels/2/status", who, json!({ "text": text })).await;
    assert_eq!(put(ana, json!("truco")).await, 403);
    let address = home.listen().await;
    let mut dona = Live::open(&address, owner, None).await.unwrap();
    let mut live = Live::open(&address, ana, None).await.unwrap();
    live.enter(&json!(2)).await;
    assert_eq!((put(ana, json!("  truco  ")).await, put(ana, json!("x".repeat(121))).await, put(ana, json!(7)).await, put(owner, json!("meu")).await), (200, 400, 400, 403));
    dona.until("voice.status", |event| event["channelId"] == 2 && event["text"] == "truco").await;
    let status = async || home.space(owner).await["channels"][1]["status"].clone();
    assert_eq!(status().await, "truco");
    live.say(json!({ "type": "voice", "state": null })).await;
    dona.until("voice", |event| event["userId"] == 2 && event["state"].is_null()).await;
    assert_eq!(status().await, Value::Null);
    live.enter(&json!(2)).await;
    assert_eq!((put(ana, json!("volta")).await, put(ana, json!(" ")).await), (200, 200));
    assert_eq!(status().await, Value::Null);
}

#[tokio::test]
async fn a_scheduled_message_goes_out_once_at_its_time_or_stays_refused() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let hour = now() + 3_600_000;
    let path = "/api/channels/1/scheduled";
    for bad in [json!({ "body": "oi" }), json!({ "body": "oi", "at": 5 }), json!({ "body": "oi", "at": hour * 2 }), json!({ "body": " ", "at": hour })] {
        assert_eq!(server.status("POST", path, ana, bad).await, 400);
    }
    for body in ["bom dia", "apagada", "tarde demais"] {
        server.must("POST", path, ana, json!({ "body": body, "at": hour })).await;
    }
    let waiting = async |who: &str| server.must("GET", "/api/inbox", who, json!({})).await["scheduled"].as_array().unwrap().clone();
    let rows = waiting(ana).await;
    assert_eq!((rows.len(), &rows[0]["place"]["channel"], waiting(owner).await.len()), (3, &json!("geral"), 0));
    // Ninguém apaga a de outra pessoa.
    let second = format!("/api/scheduled/{}", rows[1]["id"]);
    server.must("DELETE", &second, owner, json!({})).await;
    assert_eq!(waiting(ana).await.len(), 3);
    server.must("DELETE", &second, ana, json!({})).await;
    assert_eq!(server.0.due.load(Ordering::SeqCst), 0);
    later::deliver(&server.0).await.unwrap();
    assert!(home.bodies(GERAL, owner).await.unwrap().is_empty());
    // Até a hora dela, o servidor não precisa perguntar nada ao banco.
    assert_eq!(server.0.due.load(Ordering::SeqCst), hour);

    server.sql("UPDATE scheduled SET send_at = 1 WHERE body = 'bom dia'").await;
    later::deliver(&server.0).await.unwrap();
    later::deliver(&server.0).await.unwrap();
    assert_eq!(home.bodies(GERAL, owner).await.unwrap(), ["bom dia"]);
    home.deny("role", 1, 0, SEND).await;
    server.sql("UPDATE scheduled SET send_at = 1").await;
    later::deliver(&server.0).await.unwrap();
    assert_eq!(home.bodies(GERAL, owner).await.unwrap(), ["bom dia"]);
    let rows = waiting(ana).await;
    assert_eq!((rows.len(), &rows[0]["refused"]), (1, &json!(1)));
}

#[tokio::test]
async fn a_reminder_waits_for_the_person_and_favorites_follow_who_sees_the_channel() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    let id = home.say(owner, "a chave fica no vaso").await;
    let path = format!("/api/saved/{id}");
    assert_eq!((server.status("PUT", "/api/saved/99", ana, json!({})).await, server.status("PUT", &path, ana, json!({ "remindAt": 5 })).await), (404, 400));
    server.must("PUT", &path, ana, json!({ "remindAt": now() + 60_000 })).await;
    // Favoritar de novo não desfaz o lembrete.
    server.must("PUT", &path, ana, json!({})).await;
    let saved = async |who: &str| server.must("GET", "/api/inbox", who, json!({})).await["saved"].as_array().unwrap().clone();
    let rows = saved(ana).await;
    assert!(rows.len() == 1 && rows[0]["remind_at"].is_i64() && saved(owner).await.is_empty());
    server.sql("UPDATE saved SET remind_at = 1").await;
    later::deliver(&server.0).await.unwrap();
    assert_eq!(saved(ana).await[0]["remind_at"], 1);
    assert_eq!(server.0.due.load(Ordering::SeqCst), i64::MAX);
    let address = home.listen().await;
    let mut live = Live::open(&address, ana, None).await.unwrap();
    assert_eq!(server.0.due.load(Ordering::SeqCst), 0);
    later::deliver(&server.0).await.unwrap();
    live.until("reminder", |event| event["messageId"] == id && event["author"] == "dona" && event["body"] == "a chave fica no vaso").await;
    assert_eq!(saved(ana).await[0]["remind_at"], Value::Null);

    home.deny("role", 1, 0, VIEW).await;
    assert!(saved(ana).await.is_empty());
    home.deny("role", 1, 0, 0).await;
    server.must("DELETE", &path, ana, json!({})).await;
    assert!(saved(ana).await.is_empty());
}

#[tokio::test]
async fn the_inbox_shows_the_last_unread_of_each_channel_and_every_mention() {
    let home = Home::start().await;
    let Home { server, owner, ana } = &home;
    for number in 1..=5 {
        home.say(owner, &format!("recado {number}")).await;
    }
    server.must("POST", "/api/channels/2/messages", owner, json!({ "body": "@ana entra na sala" })).await;
    home.say(ana, "a minha não conta").await;
    let inbox = async || server.must("GET", "/api/inbox", ana, json!({})).await;
    let bodies = |rows: &Value| rows.as_array().unwrap().iter().map(|row| row["body"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let found = inbox().await;
    assert_eq!(bodies(&found["unread"]), ["@ana entra na sala", "recado 5", "recado 4", "recado 3"]);
    assert_eq!(bodies(&found["mentions"]), ["@ana entra na sala"]);
    assert_eq!(found["unread"][0]["place"], json!({ "spaceId": 1, "space": "Quintal", "channel": "Sala", "direct": false }));
    server.must("POST", "/api/spaces/1/read", ana, json!({})).await;
    let found = inbox().await;
    assert_eq!((bodies(&found["unread"]).len(), bodies(&found["mentions"]).len()), (0, 1));
}

impl Server {
    /// Um pedido como chega pela Cloudflare, que conta de que internet ele veio.
    async fn from(&self, address: &str, method: &str, path: &str, body: Value) -> Reply {
        let req = Call::builder().method(method).uri(path).header("cf-connecting-ip", address);
        self.send(req.body(Payload::from(body.to_string())).unwrap()).await
    }
}

#[tokio::test]
async fn wrong_passwords_from_one_place_do_not_lock_the_person_out_elsewhere() {
    let server = Server::start().await;
    server.owner().await;
    let enter = async |address: &str, password: &str| server.from(address, "POST", "/api/login", json!({ "username": "dona", "password": password })).await.status;
    for _ in 0..10 {
        assert_eq!(enter("203.0.113.5", "errada").await, 401);
    }
    assert_eq!((enter("203.0.113.5", PASSWORD).await, enter("198.51.100.7", PASSWORD).await), (429, 200));
}

#[tokio::test]
async fn who_insists_from_outside_is_stopped_and_the_others_are_not() {
    let server = Server::start().await;
    let owner = server.owner().await;
    let guess = json!({ "code": "chute", "password": "senha-qualquer" });
    for number in 0..40 {
        // Cada pedido de um endereço diferente da mesma casa.
        assert_eq!(server.from(&format!("2001:db8:1:2::{number:x}"), "POST", "/api/reset", guess.clone()).await.status, 404);
    }
    assert_eq!(server.from("2001:db8:1:2:ffff::1", "POST", "/api/reset", guess.clone()).await.status, 429);
    assert_eq!(server.from("2001:db8:1:3::1", "POST", "/api/reset", guess).await.status, 404);
    for number in 0..40 {
        let (method, path, status) = if number % 2 == 0 { ("GET", "/api/me", 401) } else { ("POST", "/api/webhooks/chute", 404) };
        assert_eq!(server.from("203.0.113.9", method, path, json!({ "body": "oi" })).await.status, status);
    }
    assert_eq!(server.from("203.0.113.9", "GET", "/api/health", json!({})).await.status, 429);
    assert_eq!(server.status("GET", "/api/me", owner.cookie(), json!({})).await, 200);
}

#[tokio::test]
async fn an_open_session_cannot_be_used_to_guess_the_password() {
    let server = Server::start().await;
    let owner = server.owner().await;
    let change = json!({ "current": "errada", "password": "outra-senha" });
    for _ in 0..10 {
        assert_eq!(server.status("POST", "/api/me/password", owner.cookie(), change.clone()).await, 403);
    }
    assert_eq!(server.status("POST", "/api/me/password", owner.cookie(), change).await, 429);
}
