use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use libsql::Connection;
use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::db::{Db, Row, all, args, begin, number, one, run};
use crate::errors::{Result, fail, internal, text};
use crate::realtime::SOUNDS;

const USER: &str = "u.id, u.username, u.display_name, u.avatar, u.bio, u.status_text, u.bot, u.admin, u.mode, u.entrance, u.talk_from, u.ask_from, u.banner, u.look,
  (SELECT group_concat(id) FROM images WHERE id IN (u.avatar, u.banner) AND type = 'image/gif') AS moving";
pub const VALID_INVITE: &str = "(max_uses IS NULL OR uses < max_uses) AND (expires_at IS NULL OR expires_at > ?)";
/// O que os outros veem do perfil. Quem está invisível só parece estar fora.
/// `moving` traz as imagens que são GIF, separadas por vírgula.
pub const PROFILE: &str = "u.avatar, u.bio, u.status_text, iif(u.mode = 'invisible', 'online', u.mode) AS mode, u.banner, u.look,
  (SELECT group_concat(id) FROM images WHERE id IN (u.avatar, u.banner) AND type = 'image/gif') AS moving";
/// Partes do visual do perfil que são um número, e o maior valor de cada uma. Os desenhos ficam no app.
/// Os enfeites são números que só o app entende: com folga, uma coleção maior não pede servidor novo.
const LOOKS: [(&str, i64); 6] = [("font", 7), ("glow", 1), ("frame", CHARMS), ("ring", CHARMS), ("plate", CHARMS), ("effect", CHARMS)];
const CHARMS: i64 = 4095;
const LOOK_COLORS: [&str; 3] = ["top", "bottom", "ink"];
/// Quem pode começar uma conversa a dois com a pessoa, e quem pode pedir amizade a ela.
const TALK_FROM: [&str; 2] = ["all", "friends"];
const ASK_FROM: [&str; 3] = ["all", "shared", "none"];
const MODES: [&str; 4] = ["online", "away", "dnd", "invisible"];
const COOKIE: &str = "varanda_sid";
const SESSION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const RESET_MS: i64 = 24 * 60 * 60 * 1000;

/// Cada cálculo de senha usa 16 MB; o servidor grátis tem 512 MB.
static HASHING: Semaphore = Semaphore::const_new(2);
/// Quem pode esperar por esse cálculo. Sem um teto, uma enxurrada de tentativas travaria o servidor para todos.
pub const ENTERING: usize = 20;

fn enter(places: &Semaphore) -> Result<SemaphorePermit<'_>> {
    places.try_acquire().map_err(|_| fail(StatusCode::TOO_MANY_REQUESTS, "Muita gente entrando agora. Espere um pouco e tente de novo."))
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(internal)?;
    Ok(bytes)
}

pub fn new_token() -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random::<32>()?))
}

/// Código de convite: curto o bastante para copiar à mão.
pub fn new_code() -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random::<9>()?))
}

async fn derive(password: String, salt: Vec<u8>) -> Result<[u8; 64]> {
    let _permit = HASHING.acquire().await.map_err(internal)?;
    tokio::task::spawn_blocking(move || -> Result<[u8; 64]> {
        let mut hash = [0; 64];
        let params = scrypt::Params::new(14, 8, 1).map_err(internal)?;
        scrypt::scrypt(password.as_bytes(), &salt, &params, &mut hash).map_err(internal)?;
        Ok(hash)
    })
    .await
    .map_err(internal)?
}

async fn hash_password(password: String) -> Result<String> {
    let salt = random::<16>()?;
    Ok(format!("{}:{}", hex::encode(salt), hex::encode(derive(password, salt.to_vec()).await?)))
}

async fn check_password(password: String, stored: &str) -> Result<bool> {
    let (salt, hash) = stored.split_once(':').ok_or_else(|| internal("senha guardada em formato desconhecido"))?;
    let expected = hex::decode(hash).map_err(internal)?;
    let actual = derive(password, hex::decode(salt).map_err(internal)?).await?;
    // Compara tudo sempre, para o tempo não revelar quanto acertou.
    let difference = actual.iter().zip(&expected).fold(0, |sum, (a, b)| sum | (a ^ b));
    Ok(expected.len() == actual.len() && difference == 0)
}

fn password_from(value: Option<&Json>) -> Result<String> {
    let password = value.and_then(Json::as_str).unwrap_or_default();
    if password.chars().count() > 200 {
        return Err(fail(StatusCode::BAD_REQUEST, "A senha aceita até 200 caracteres."));
    }
    Ok(password.to_owned())
}

fn new_password_from(value: Option<&Json>) -> Result<String> {
    let password = password_from(value)?;
    if password.chars().count() < 8 {
        return Err(fail(StatusCode::BAD_REQUEST, "A senha precisa ter pelo menos 8 caracteres."));
    }
    Ok(password)
}

pub async fn user_by_id(connection: &Connection, id: i64) -> Result<Row> {
    one(connection, &format!("SELECT {USER} FROM users u WHERE u.id = ?"), args![id])
        .await?
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Pessoa não encontrada."))
}

/// Confere o visual e devolve só o que se conhece, para ninguém guardar outra coisa ali.
fn look_from(look: &Json) -> Result<String> {
    let refuse = || fail(StatusCode::BAD_REQUEST, "Esse visual não é válido.");
    let look = look.as_object().ok_or_else(refuse)?;
    let mut clean = Row::new();
    for (part, most) in LOOKS {
        if let Some(value) = look.get(part) {
            let value = value.as_i64().filter(|value| (0..=most).contains(value)).ok_or_else(refuse)?;
            clean.insert(part.into(), value.into());
        }
    }
    for part in LOOK_COLORS {
        let Some(value) = look.get(part).filter(|value| *value != "") else { continue };
        let color = value.as_str().and_then(|color| color.strip_prefix('#')).filter(|color| color.len() == 6 && color.bytes().all(|byte| byte.is_ascii_hexdigit()));
        clean.insert(part.into(), format!("#{}", color.ok_or_else(refuse)?.to_lowercase()).into());
    }
    Ok(Json::from(clean).to_string())
}

/// Muda só o que veio: nome, frase, sobre, situação, som de entrada e privacidade. Devolve a conta como ficou.
pub async fn change_me(connection: &Connection, user: i64, body: &Row) -> Result<Row> {
    let name = match body.get("displayName") {
        None => None,
        name => Some(text(name, "nome", 40)?),
    };
    let line = |field: &str, label: &str, max: usize| match body.get(field) {
        None => Ok(None),
        Some(Json::String(value)) if value.trim().is_empty() => Ok(Some(String::new())),
        value => text(value, label, max).map(Some),
    };
    let (status, bio) = (line("status", "frase", 100)?, line("bio", "sobre você", 300)?);
    let mode = body.get("mode").map(|mode| mode.as_str().filter(|mode| MODES.contains(mode)).map(str::to_owned));
    if mode == Some(None) {
        return Err(fail(StatusCode::BAD_REQUEST, "Escolha uma situação válida."));
    }
    let entrance = body.get("entrance").map(|sound| sound.as_str().filter(|sound| sound.is_empty() || SOUNDS.contains(sound)).map(str::to_owned));
    if entrance == Some(None) {
        return Err(fail(StatusCode::BAD_REQUEST, "Escolha um som do painel."));
    }
    let entrance = entrance.flatten();
    let choice = |field: &str, known: &[&str]| match body.get(field).map(|choice| choice.as_str().filter(|choice| known.contains(choice))) {
        None => Ok(None),
        Some(Some(choice)) => Ok(Some(choice.to_owned())),
        Some(None) => Err(fail(StatusCode::BAD_REQUEST, "Escolha uma das opções.")),
    };
    let (talk_from, ask_from) = (choice("talkFrom", &TALK_FROM)?, choice("askFrom", &ASK_FROM)?);
    let look = body.get("look").map(look_from).transpose()?;
    let sql = "UPDATE users SET display_name = COALESCE(?, display_name), status_text = COALESCE(?, status_text), bio = COALESCE(?, bio), mode = COALESCE(?, mode), entrance = COALESCE(?, entrance),
         talk_from = COALESCE(?, talk_from), ask_from = COALESCE(?, ask_from), look = COALESCE(?, look)
       WHERE id = ?";
    run(connection, sql, args![name, status, bio, mode.flatten(), entrance, talk_from, ask_from, look, user]).await?;
    user_by_id(connection, user).await
}

async fn may_register(connection: &Connection, invite: &str, first_invite: Option<&str>) -> Result<bool> {
    if one(connection, "SELECT 1 FROM users LIMIT 1", args![]).await?.is_none() {
        return Ok(first_invite.is_none_or(|code| code == invite));
    }
    let sql = format!("SELECT 1 FROM invites WHERE code = ? AND {VALID_INVITE}");
    Ok(one(connection, &sql, args![invite, now()]).await?.is_some())
}

/// A primeira conta administra a instalação e usa o código definido por quem hospeda; as outras precisam de convite.
pub async fn register(db: &Db, places: &Semaphore, first_invite: Option<&str>, body: &Row) -> Result<Row> {
    let _place = enter(places)?;
    let username = text(body.get("username"), "usuário", 24)?.to_lowercase();
    let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.';
    if username.len() < 3 || !username.chars().all(valid) {
        return Err(fail(StatusCode::BAD_REQUEST, "O usuário precisa ter de 3 a 24 letras sem acento, números, ponto ou _."));
    }
    let password = new_password_from(body.get("password"))?;
    let display_name = match body.get("displayName") {
        None | Some(Json::Null) => username.clone(),
        Some(Json::String(name)) if name.is_empty() => username.clone(),
        name => text(name, "nome", 40)?,
    };
    let invite = body.get("invite").and_then(Json::as_str).unwrap_or_default().trim();
    let refuse = || fail(StatusCode::FORBIDDEN, "Este convite não vale mais. Peça outro a quem convidou você.");

    // Confere antes de calcular a senha, que é caro; a decisão final fica na transação.
    if !may_register(&*db.lease().await?, invite, first_invite).await? {
        return Err(refuse());
    }
    let hash = hash_password(password).await?;

    let connection = db.lease().await?;
    let tx = begin(&connection).await?;
    let first = one(&tx, "SELECT 1 FROM users LIMIT 1", args![]).await?.is_none();
    let sql = format!("UPDATE invites SET uses = uses + 1 WHERE code = ? AND {VALID_INVITE} RETURNING space_id");
    let used = one(&tx, &sql, args![invite, now()]).await?;
    if !first && used.is_none() {
        return Err(refuse());
    }
    if one(&tx, "SELECT 1 FROM users WHERE username = ?", args![username.as_str()]).await?.is_some() {
        return Err(fail(StatusCode::CONFLICT, "Esse usuário já existe. Escolha outro."));
    }
    let created = one(
        &tx,
        "INSERT INTO users (username, display_name, password, admin, created_at) VALUES (?, ?, ?, ?, ?) RETURNING id",
        args![username, display_name, hash, i64::from(first), now()],
    )
    .await?;
    let id = number(&created, "id");
    if used.is_some() {
        let sql = "INSERT INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)";
        run(&tx, sql, args![number(&used, "space_id"), id, now()]).await?;
    }
    let user = user_by_id(&tx, id).await?;
    tx.commit().await?;
    Ok(user)
}

/// Quantas vezes algo pode ser feito em um período, por usuário ou webhook.
// shortcut: em memória, zera ao reiniciar; levar ao banco se houver mais de um servidor.
pub struct Limit {
    most: u32,
    window: Duration,
    refusal: &'static str,
    used: Mutex<HashMap<String, (u32, Instant)>>,
}

impl Limit {
    pub fn logins() -> Self {
        let refusal = "Muitas tentativas. Espere 10 minutos e tente de novo.";
        Limit { most: 10, window: Duration::from_secs(10 * 60), refusal, used: Mutex::default() }
    }

    /// Por usuário, somando todas as internets: quem tenta de muitos lugares também para.
    pub fn sieges() -> Self {
        Limit { most: 100, ..Limit::logins() }
    }

    /// Por internet: tentativas de entrar, criar conta ou trocar senha, e pedidos sem conta válida.
    pub fn strangers() -> Self {
        let refusal = "Muitas tentativas desta internet. Espere 10 minutos e tente de novo.";
        Limit { most: 40, refusal, ..Limit::logins() }
    }

    pub fn hooks() -> Self {
        let refusal = "Um webhook publica até 30 mensagens por minuto.";
        Limit { most: 30, window: Duration::from_secs(60), refusal, used: Mutex::default() }
    }

    /// Recusa quem já passou do limite, sem contar.
    pub fn check(&self, who: &str) -> Result<()> {
        let used = self.used.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match used.get(who) {
            Some((count, start)) if *count >= self.most && start.elapsed() < self.window => Err(fail(StatusCode::TOO_MANY_REQUESTS, self.refusal)),
            _ => Ok(()),
        }
    }

    /// Conta antes de fazer, para pedidos simultâneos não passarem do limite.
    pub fn count(&self, who: &str) -> Result<()> {
        let mut used = self.used.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        used.retain(|_, (_, start)| start.elapsed() < self.window);
        let (count, _) = used.entry(who.to_owned()).or_insert_with(|| (0, Instant::now()));
        if *count >= self.most {
            return Err(fail(StatusCode::TOO_MANY_REQUESTS, self.refusal));
        }
        *count += 1;
        Ok(())
    }

    fn clear(&self, who: &str) {
        self.used.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(who);
    }
}

/// Internet de quem pede. A Cloudflare, que fica na frente do Render, escreve este cabeçalho por cima do que vier de fora.
/// Sem ela, não há como saber. Em IPv6, uma casa tem bilhões de endereços: vale a parte que é dela toda.
pub fn caller(headers: &HeaderMap) -> Option<String> {
    Some(match headers.get("cf-connecting-ip")?.to_str().ok()?.parse().ok()? {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("{:x?}", &address.segments()[..4]),
    })
}

/// `from` é a internet de quem tenta: errar de um lugar não tranca a conta para quem está em outro.
pub async fn login(db: &Db, places: &Semaphore, attempts: &Limit, sieges: &Limit, from: &str, body: &Row) -> Result<Row> {
    let _place = enter(places)?;
    let username = text(body.get("username"), "usuário", 24)?.to_lowercase();
    let password = password_from(body.get("password"))?;
    let who = format!("{username} {from}");
    attempts.count(&who)?;
    sieges.count(&username)?;
    let sql = "SELECT id, password FROM users WHERE username = ? AND bot = 0";
    let found = one(&*db.lease().await?, sql, args![username.as_str()]).await?;
    // Sem o usuário, confere contra uma senha impossível: o tempo de resposta não revela que ele não existe.
    let impossible = format!("{}:{}", "00".repeat(16), "00".repeat(64));
    let stored = found.as_ref().and_then(|row| row.get("password")).and_then(Json::as_str).unwrap_or(&impossible);
    if !check_password(password, stored).await? || found.is_none() {
        return Err(fail(StatusCode::UNAUTHORIZED, "Usuário ou senha incorretos."));
    }
    attempts.clear(&who);
    sieges.clear(&username);
    user_by_id(&*db.lease().await?, number(&found, "id")).await
}

/// Identifica a sessão sem expor o token. Um robô manda a chave dele em `Authorization: Bot <chave>`.
pub fn session_key(headers: &HeaderMap) -> Option<String> {
    if let Some(key) = headers.get(header::AUTHORIZATION) {
        return key.to_str().ok()?.strip_prefix("Bot ").map(hash_token);
    }
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|part| part.trim().strip_prefix(COOKIE)?.strip_prefix('=')).map(hash_token)
}

fn cookie(value: &str, seconds: i64, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={seconds}{secure}")
}

/// `device` é o nome do computador. Entrar de novo por ele encerra as sessões antigas dali, menos as de `connected`, que estão em uso.
pub async fn start_session(db: &Db, user_id: i64, device: &str, connected: &[String], secure: bool) -> Result<String> {
    let token = new_token()?;
    let connection = db.lease().await?;
    run(&connection, "DELETE FROM sessions WHERE expires_at <= ?", args![now()]).await?;
    let device: String = device.trim().chars().filter(|letter| !letter.is_control()).take(40).collect();
    let sql = "DELETE FROM sessions WHERE user_id = ? AND device = ? AND device <> '' AND token_hash NOT IN (SELECT value FROM json_each(?))";
    run(&connection, sql, args![user_id, device.as_str(), serde_json::json!(connected).to_string()]).await?;
    let sql = "INSERT INTO sessions (token_hash, user_id, expires_at, device, seen_at) VALUES (?, ?, ?, ?, ?)";
    run(&connection, sql, args![hash_token(&token), user_id, now() + SESSION_MS, device, now()]).await?;
    Ok(cookie(&token, SESSION_MS / 1000, secure))
}

pub async fn end_session(db: &Db, headers: &HeaderMap, secure: bool) -> Result<String> {
    if let Some(key) = session_key(headers) {
        run(&*db.lease().await?, "DELETE FROM sessions WHERE token_hash = ?", args![key]).await?;
    }
    Ok(cookie("", 0, secure))
}

/// Onde a conta está aberta, do uso mais recente para o mais antigo. A chave da sessão nunca sai daqui.
pub async fn list_sessions(connection: &Connection, user: i64, headers: &HeaderMap) -> Result<Vec<Row>> {
    let sql = "SELECT rowid AS id, device, seen_at, token_hash = ? AS current FROM sessions WHERE user_id = ? AND expires_at > ? ORDER BY current DESC, seen_at DESC, rowid DESC";
    Ok(all(connection, sql, args![session_key(headers), user, now()]).await?)
}

/// Sem `id`, encerra todas menos a de quem pediu.
pub async fn drop_sessions(connection: &Connection, user: i64, headers: &HeaderMap, id: Option<i64>) -> Result<()> {
    let sql = "DELETE FROM sessions WHERE user_id = ?1 AND iif(?2 IS NULL, token_hash IS NOT ?3, rowid = ?2)";
    run(connection, sql, args![user, id, session_key(headers)]).await?;
    Ok(())
}

pub async fn touch_session(connection: &Connection, key: &str) -> Result<()> {
    run(connection, "UPDATE sessions SET seen_at = ? WHERE token_hash = ?", args![now(), key]).await?;
    Ok(())
}

/// Pessoa que fez o pedido, ou 401.
pub async fn require_user(db: &Db, headers: &HeaderMap) -> Result<Row> {
    let refuse = || fail(StatusCode::UNAUTHORIZED, "Entre na sua conta para continuar.");
    let key = session_key(headers).ok_or_else(refuse)?;
    session_user(db, &key).await?.ok_or_else(refuse)
}

/// Dono de uma sessão que ainda vale, ou o robô dono da chave. O endereço de um webhook não entra por aqui.
pub async fn session_user(db: &Db, key: &str) -> Result<Option<Row>> {
    let sql = format!(
        "SELECT {USER} FROM users u WHERE u.id = (SELECT user_id FROM sessions WHERE token_hash = ?1 AND expires_at > ?2
         UNION ALL SELECT user_id FROM bots WHERE token_hash = ?1 AND channel_id IS NULL)"
    );
    Ok(one(&*db.lease().await?, &sql, args![key, now()]).await?)
}

/// Troca a senha e encerra todas as sessões, menos `keep`.
async fn set_password(db: &Db, user_id: i64, password: String, keep: Option<String>) -> Result<()> {
    let hash = hash_password(password).await?;
    let connection = db.lease().await?;
    let tx = begin(&connection).await?;
    run(&tx, "UPDATE users SET password = ? WHERE id = ?", args![hash, user_id]).await?;
    run(&tx, "DELETE FROM sessions WHERE user_id = ? AND token_hash IS NOT ?", args![user_id, keep]).await?;
    run(&tx, "DELETE FROM resets WHERE user_id = ?", args![user_id]).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn change_password(db: &Db, attempts: &Limit, user: &Row, headers: &HeaderMap, body: &Row) -> Result<()> {
    let current = password_from(body.get("current"))?;
    let password = new_password_from(body.get("password"))?;
    let id = user.get("id").and_then(Json::as_i64).unwrap_or(0);
    // Quem achou uma sessão aberta não pode adivinhar a senha por aqui. Nenhum usuário tem espaço no nome.
    let who = format!("conta {id}");
    attempts.count(&who)?;
    let found = one(&*db.lease().await?, "SELECT password FROM users WHERE id = ?", args![id]).await?;
    let stored = found.as_ref().and_then(|row| row.get("password")).and_then(Json::as_str).unwrap_or_default();
    if !check_password(current, stored).await? {
        return Err(fail(StatusCode::FORBIDDEN, "A senha atual está incorreta."));
    }
    attempts.clear(&who);
    set_password(db, id, password, session_key(headers)).await
}

/// Só quem administra a instalação cria o código; ele vale um dia e um uso.
pub async fn create_reset(db: &Db, user: &Row, target: i64) -> Result<String> {
    if user.get("admin").and_then(Json::as_i64) != Some(1) {
        return Err(fail(StatusCode::FORBIDDEN, "Só quem administra a Mesinha pode fazer isso."));
    }
    let connection = db.lease().await?;
    if user_by_id(&connection, target).await?.get("bot").and_then(Json::as_i64) != Some(0) {
        return Err(fail(StatusCode::NOT_FOUND, "Pessoa não encontrada."));
    }
    let code = new_token()?;
    run(&connection, "DELETE FROM resets WHERE user_id = ? OR expires_at <= ?", args![target, now()]).await?;
    run(&connection, "INSERT INTO resets VALUES (?, ?, ?)", args![hash_token(&code), target, now() + RESET_MS]).await?;
    Ok(code)
}

/// Devolve quem trocou a senha.
pub async fn reset_password(db: &Db, body: &Row) -> Result<i64> {
    let password = new_password_from(body.get("password"))?;
    let code = body.get("code").and_then(Json::as_str).unwrap_or_default().trim();
    let sql = "DELETE FROM resets WHERE token_hash = ? AND expires_at > ? RETURNING user_id";
    let found = one(&*db.lease().await?, sql, args![hash_token(code), now()]).await?;
    if found.is_none() {
        return Err(fail(StatusCode::NOT_FOUND, "Este código não vale mais. Peça outro a quem administra a Mesinha."));
    }
    let id = number(&found, "user_id");
    set_password(db, id, password, None).await?;
    Ok(id)
}
