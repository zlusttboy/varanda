use std::collections::{HashMap, HashSet};

use axum::http::StatusCode;
use libsql::Connection;
use serde_json::Value as Json;

use crate::auth::now;
use crate::db::{args, int, one};
use crate::errors::{Result, fail, internal};

pub const VIEW: i64 = 1;
pub const SEND: i64 = 2;
pub const MANAGE_MESSAGES: i64 = 4;
pub const MANAGE_CHANNELS: i64 = 8;
pub const MANAGE_ROLES: i64 = 16;
pub const INVITE: i64 = 32;
pub const KICK: i64 = 64;
pub const BAN: i64 = 128;
pub const MUTE: i64 = 256;
pub const CONNECT: i64 = 512;
pub const SPEAK: i64 = 1024;
pub const ADMIN: i64 = 2048;
pub const ALL: i64 = 4095;
pub const DEFAULT: i64 = VIEW | SEND | INVITE | CONNECT | SPEAK;
/// Numa conversa direta todos podem o mesmo, e ninguém administra.
pub const DIRECT: i64 = VIEW | SEND | CONNECT | SPEAK;
/// Conversa a dois em que alguém bloqueou alguém. `s` é a linha de `spaces`.
pub const BLOCKED: &str = "(s.pair_key IS NOT NULL AND EXISTS (SELECT 1 FROM blocks
  WHERE user_id IN (SELECT user_id FROM members WHERE space_id = s.id) AND blocked_id IN (SELECT user_id FROM members WHERE space_id = s.id)))";

struct Role {
    id: i64,
    perms: i64,
    everyone: bool,
    position: i64,
}

struct Override {
    channel: i64,
    for_role: bool,
    target: i64,
    allow: i64,
    deny: i64,
}

/// Quem está no servidor e o que cada pessoa pode. Lido de uma vez, porque no Turso cada consulta é uma ida e volta.
pub struct Access {
    pub id: i64,
    pub owner: i64,
    /// Conversa a dois ou em grupo, fora dos servidores.
    pub direct: bool,
    pub group: bool,
    blocked: bool,
    /// Pessoa e até quando está em silêncio.
    members: HashMap<i64, i64>,
    roles: Vec<Role>,
    held: HashSet<(i64, i64)>,
    overrides: Vec<Override>,
}

impl Access {
    async fn load(connection: &Connection, space: &str, id: i64) -> Result<Option<Access>> {
        let sql = format!(
            "SELECT s.id, s.owner_id, s.direct, s.direct AND s.pair_key IS NULL AS grouped, {BLOCKED} AS blocked,
               (SELECT json_group_array(json_array(user_id, COALESCE(muted_until, 0))) FROM members WHERE space_id = s.id) AS members,
               (SELECT json_group_array(json_array(id, perms, everyone, position)) FROM roles WHERE space_id = s.id) AS roles,
               (SELECT json_group_array(json_array(role_id, user_id)) FROM member_roles WHERE space_id = s.id) AS held,
               (SELECT json_group_array(json_array(o.channel_id, o.target = 'role', o.target_id, o.allow, o.deny))
                  FROM overrides o JOIN channels c ON c.id = o.channel_id WHERE c.space_id = s.id) AS overrides
             FROM spaces s WHERE s.id = {space}"
        );
        let Some(row) = one(connection, &sql, args![id]).await? else { return Ok(None) };
        let list = |column: &str| row.get(column).and_then(Json::as_str).unwrap_or("[]");
        let members: Vec<(i64, i64)> = serde_json::from_str(list("members")).map_err(internal)?;
        let roles: Vec<(i64, i64, i64, i64)> = serde_json::from_str(list("roles")).map_err(internal)?;
        let held: Vec<(i64, i64)> = serde_json::from_str(list("held")).map_err(internal)?;
        let overrides: Vec<(i64, i64, i64, i64, i64)> = serde_json::from_str(list("overrides")).map_err(internal)?;
        Ok(Some(Access {
            id: int(&row, "id"),
            owner: int(&row, "owner_id"),
            direct: int(&row, "direct") == 1,
            group: int(&row, "grouped") == 1,
            blocked: int(&row, "blocked") == 1,
            members: members.into_iter().collect(),
            roles: roles.into_iter().map(|(id, perms, everyone, position)| Role { id, perms, everyone: everyone == 1, position }).collect(),
            held: held.into_iter().collect(),
            overrides: overrides
                .into_iter()
                .map(|(channel, for_role, target, allow, deny)| Override { channel, for_role: for_role == 1, target, allow, deny })
                .collect(),
        }))
    }

    /// Quem não é membro recebe 404, para não revelar que o servidor existe.
    pub async fn of_space(connection: &Connection, user: i64, space: i64) -> Result<Access> {
        Access::load(connection, "?", space)
            .await?
            .filter(|access| !access.direct && access.is_member(user))
            .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Servidor não encontrado."))
    }

    /// Servidor ou conversa direta.
    pub async fn of_place(connection: &Connection, user: i64, space: i64) -> Result<Access> {
        Access::load(connection, "?", space)
            .await?
            .filter(|access| access.is_member(user))
            .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Conversa não encontrada."))
    }

    /// Servidor ou conversa do canal, sem conferir ninguém. Nulo se o canal não existe mais.
    pub async fn around(connection: &Connection, channel: i64) -> Result<Option<Access>> {
        Access::load(connection, "(SELECT space_id FROM channels WHERE id = ?)", channel).await
    }

    /// Servidor de um canal que a pessoa pode ver. Sem acesso, a resposta é igual à de canal inexistente.
    pub async fn of_channel(connection: &Connection, user: i64, channel: i64) -> Result<Access> {
        Access::around(connection, channel)
            .await?
            .filter(|access| access.can(user, channel, VIEW))
            .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Canal não encontrado."))
    }

    pub fn is_member(&self, user: i64) -> bool {
        self.members.contains_key(&user)
    }

    pub fn members(&self) -> Vec<i64> {
        self.members.keys().copied().collect()
    }

    fn roles_of(&self, user: i64) -> impl Iterator<Item = &Role> {
        self.roles.iter().filter(move |role| role.everyone || self.held.contains(&(role.id, user)))
    }

    /// Até quando a pessoa está em silêncio. Não vale para o dono.
    pub fn muted_until(&self, user: i64) -> Option<i64> {
        self.members.get(&user).copied().filter(|until| user != self.owner && *until > now())
    }

    pub fn in_space(&self, user: i64) -> i64 {
        if !self.is_member(user) {
            return 0;
        }
        if self.direct {
            // Com bloqueio de qualquer lado, sobra só o histórico.
            return if self.blocked { VIEW } else { DIRECT };
        }
        if user == self.owner {
            return ALL;
        }
        let perms = self.roles_of(user).fold(0, |sum, role| sum | role.perms);
        match (self.muted_until(user), perms & ADMIN != 0) {
            (Some(_), true) => VIEW,
            (Some(_), false) => perms & VIEW,
            (None, true) => ALL,
            (None, false) => perms,
        }
    }

    /// Ordem: dono, cargos, exceção de Todos, exceção dos cargos, exceção da pessoa.
    pub fn in_channel(&self, user: i64, channel: i64) -> i64 {
        let mut perms = self.in_space(user);
        // Sem "ver" no servidor, uma exceção do canal ainda pode liberar; quem não é membro para aqui.
        if perms & ADMIN != 0 || !self.is_member(user) {
            return perms;
        }
        let mine: HashMap<i64, bool> = self.roles_of(user).map(|role| (role.id, role.everyone)).collect();
        let level = |item: &Override| match item.for_role {
            true => mine.get(&item.target).map(|everyone| if *everyone { 0 } else { 1 }),
            false => (item.target == user).then_some(2),
        };
        for step in 0..3 {
            let (mut allow, mut deny) = (0, 0);
            for item in self.overrides.iter().filter(|item| item.channel == channel && level(item) == Some(step)) {
                allow |= item.allow;
                deny |= item.deny;
            }
            perms = (perms & !deny) | allow;
        }
        if self.muted_until(user).is_some() {
            perms &= VIEW;
        }
        if perms & VIEW != 0 { perms } else { 0 }
    }

    pub fn can(&self, user: i64, channel: i64, perm: i64) -> bool {
        self.in_channel(user, channel) & perm == perm
    }

    pub fn require(&self, user: i64, perm: i64) -> Result<()> {
        if self.in_space(user) & perm == perm {
            return Ok(());
        }
        Err(fail(StatusCode::FORBIDDEN, "Você não tem permissão para fazer isso."))
    }

    pub fn viewers(&self, channel: i64) -> Vec<i64> {
        self.members.keys().copied().filter(|user| self.can(*user, channel, VIEW)).collect()
    }

    /// Posição do cargo mais alto da pessoa. Ninguém mexe em cargo igual ou acima do seu.
    pub fn rank(&self, user: i64) -> i64 {
        if user == self.owner {
            return i64::MAX;
        }
        self.roles_of(user).map(|role| role.position).max().unwrap_or(0)
    }
}
