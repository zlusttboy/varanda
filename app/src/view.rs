//! Transforma o que veio do servidor no que a tela mostra.

use enfeites::Kind;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, Local, TimeZone};
use serde_json::{Value, json};
use slint::{Color, Image, Model, ModelRc, SharedString, VecModel};

use crate::files::size_label;
use crate::memo;
use crate::markup::{self, Named};
use crate::mentions::EVERYONE;
use crate::art;
use crate::trims::FONTS;
use crate::{CardItem, ChannelItem, DirectItem, DressItem, FileItem, LedgerItem, MemberItem, MessageItem, OptionItem, Panel, PersonItem, PieceItem, ReactionItem, ResultItem};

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

pub const PERMS: [(i64, &str); 12] = [
    (VIEW, "Ver canais"),
    (SEND, "Escrever mensagens"),
    (CONNECT, "Entrar em canais de voz"),
    (SPEAK, "Falar em canais de voz"),
    (INVITE, "Convidar pessoas"),
    (MANAGE_MESSAGES, "Apagar mensagens dos outros e escrever em avisos"),
    (MANAGE_CHANNELS, "Criar e mudar canais"),
    (MANAGE_ROLES, "Criar e mudar cargos"),
    (KICK, "Expulsar pessoas"),
    (BAN, "Banir pessoas"),
    (MUTE, "Silenciar, mover e desconectar pessoas"),
    (ADMIN, "Administrar tudo"),
];

pub const ROLE_COLORS: [&str; 8] = ["#ff8593", "#f5c04e", "#7cc4b0", "#6fa8c9", "#e08a4f", "#b79ae0", "#9ccc65", "#e57fc0"];
/// Mensagem que acabou de chegar entra com movimento.
const FRESH_MS: i64 = 2000;
const GROUP_MS: i64 = 5 * 60 * 1000;

pub fn channel_perms(kind: &str) -> &'static [i64] {
    match kind {
        "voice" => &[VIEW, CONNECT, SPEAK, SEND, MANAGE_MESSAGES],
        "news" => &[VIEW, MANAGE_MESSAGES],
        _ => &[VIEW, SEND, MANAGE_MESSAGES],
    }
}

pub fn perm_label(perm: i64) -> &'static str {
    PERMS.iter().find(|(bit, _)| *bit == perm).map_or("", |(_, label)| label)
}

pub fn id(row: &Value) -> i64 {
    int(row, "id")
}

pub fn int(row: &Value, field: &str) -> i64 {
    row[field].as_i64().unwrap_or(0)
}

pub fn text<'a>(row: &'a Value, field: &str) -> &'a str {
    row[field].as_str().unwrap_or_default()
}

pub fn list<'a>(row: &'a Value, field: &str) -> &'a [Value] {
    row[field].as_array().map_or(&[], Vec::as_slice)
}

pub fn find(rows: &[Value], wanted: i64) -> Option<&Value> {
    rows.iter().find(|row| id(row) == wanted)
}

pub fn color(hex: &str) -> Color {
    rgb(u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0))
}

fn rgb(value: u32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | value)
}

pub fn initial(name: &str) -> String {
    name.chars().next().map(|letter| letter.to_uppercase().collect()).unwrap_or_default()
}

pub fn when(ms: i64) -> DateTime<Local> {
    Local.timestamp_millis_opt(ms).single().unwrap_or_default()
}

fn day_label(day: DateTime<Local>, today: DateTime<Local>) -> String {
    const DAYS: [&str; 7] = ["segunda-feira", "terça-feira", "quarta-feira", "quinta-feira", "sexta-feira", "sábado", "domingo"];
    const MONTHS: [&str; 12] =
        ["janeiro", "fevereiro", "março", "abril", "maio", "junho", "julho", "agosto", "setembro", "outubro", "novembro", "dezembro"];
    match (today.date_naive() - day.date_naive()).num_days() {
        0 => return "Hoje".into(),
        1 => return "Ontem".into(),
        _ => {}
    }
    let label = format!("{}, {} de {}", DAYS[day.weekday().num_days_from_monday() as usize], day.day(), MONTHS[day.month0() as usize]);
    if day.year() == today.year() { label } else { format!("{label} de {}", day.year()) }
}

/// Cor do cargo mais alto que tem cor. Os cargos já vêm do maior para o menor.
fn name_color(detail: &Value, person: i64) -> Option<Color> {
    let held = list(detail, "memberRoles");
    let has = |role: i64| held.iter().any(|row| int(row, "role_id") == role && int(row, "user_id") == person);
    list(detail, "roles").iter().find(|role| role["color"].is_string() && has(id(role))).map(|role| color(text(role, "color")))
}

/// Em que canal cada pessoa está em chamada, e como.
pub type Calls = HashMap<i64, (i64, Value)>;

/// Canais soltos primeiro, depois cada categoria com os seus. Embaixo do canal de voz vêm o status da chamada e quem está nela.
pub fn channels(detail: &Value, calls: &Calls, speaking: &HashSet<i64>) -> Vec<ChannelItem> {
    let item = |row: &Value, kind: &str| ChannelItem {
        id: id(row) as i32,
        name: text(row, "name").into(),
        kind: kind.into(),
        unread: row["unread"] == true,
        mentions: int(row, "mentions") as i32,
        ..ChannelItem::default()
    };
    let talking = |channel: i64| {
        let there = list(detail, "members").iter().filter_map(move |member| Some((member, calls.get(&id(member)).filter(|(place, _)| *place == channel)?)));
        there.map(|(member, (_, how))| ChannelItem {
            id: id(member) as i32,
            name: text(member, "display_name").into(),
            kind: "person".into(),
            unread: false,
            mentions: 0,
            speaking: speaking.contains(&id(member)),
            muted: how["muted"] == true,
            deafened: how["deafened"] == true,
        })
    };
    let inside = |category: Option<i64>| {
        let rows = list(detail, "channels").iter().filter(move |row| row["category_id"].as_i64() == category);
        let status = |row: &Value| (!text(row, "status").is_empty()).then(|| ChannelItem { name: text(row, "status").into(), ..item(row, "status") });
        rows.flat_map(|row| std::iter::once(item(row, text(row, "kind"))).chain(status(row)).chain(talking(id(row)))).collect::<Vec<_>>()
    };
    let mut items = inside(None);
    for category in list(detail, "categories") {
        items.push(item(category, "category"));
        items.extend(inside(Some(id(category))));
    }
    items
}

/// Outras pessoas da conversa.
fn others(direct: &Value, me: i64) -> impl Iterator<Item = &Value> {
    list(direct, "members").iter().filter(move |member| id(member) != me)
}

/// Nome do grupo ou, sem ele, de quem está na conversa.
pub fn direct_name(direct: &Value, me: i64) -> String {
    let names: Vec<_> = others(direct, me).map(|member| text(member, "display_name")).collect();
    match (text(direct, "name"), names.is_empty()) {
        ("", true) => "Grupo só com você".into(),
        ("", false) => names.join(", "),
        (name, _) => name.into(),
    }
}

/// Conversa direta no formato de um servidor de um canal só, para usar a mesma tela.
pub fn conversation(direct: &Value, me: i64) -> Value {
    let name = direct_name(direct, me);
    let owner = if direct["group"] == true { int(direct, "owner_id") } else { 0 };
    let channel = json!({ "id": direct["channel_id"], "name": name, "kind": "text", "perms": direct["perms"], "unread": false });
    json!({ "space": { "id": id(direct), "name": name, "owner_id": owner }, "direct": true, "channels": [channel], "members": direct["members"] })
}

pub fn directs(rows: &[Value], me: i64, calls: &Calls) -> Vec<DirectItem> {
    let item = |row: &Value| DirectItem {
        id: id(row) as i32,
        name: direct_name(row, me).into(),
        person: others(row, me).next().filter(|_| row["group"] != true).map_or(0, id) as i32,
        unread: row["unread"] == true,
        calling: calls.values().any(|(channel, _)| *channel == int(row, "channel_id")),
    };
    rows.iter().map(item).collect()
}

fn section<'a>(title: &str, tie: &str, people: impl Iterator<Item = &'a Value>, online: impl Fn(i64) -> bool) -> Vec<PersonItem> {
    let mut items: Vec<_> = people
        .map(|person| PersonItem {
            id: id(person) as i32,
            name: text(person, "display_name").into(),
            detail: text(person, "username").into(),
            tie: tie.into(),
            online: online(id(person)),
            heading: SharedString::default(),
        })
        .collect();
    let count = items.len();
    if let Some(first) = items.first_mut() {
        first.heading = format!("{title}, {count}").into();
    }
    items
}

/// Quem é amigo, quem pediu para ser e quem está bloqueado.
pub fn friends(people: &Value, online: &HashSet<i64>) -> Vec<PersonItem> {
    let all = |title: &str, tie: &str| section(title, tie, list(people, tie).iter(), |_| true);
    let friends = |title: &str, here: bool| {
        let rows = list(people, "friends").iter().filter(move |person| online.contains(&id(person)) == here);
        section(title, "friends", rows, move |_| here)
    };
    [
        all("Pedidos recebidos", "incoming"),
        friends("Por aqui", true),
        friends("Fora agora", false),
        all("Pedidos enviados", "outgoing"),
        all("Bloqueados", "blocked"),
    ]
    .concat()
}

/// Participantes do grupo. Só o dono pode tirar alguém.
pub fn group(direct: &Value, me: i64, online: &HashSet<i64>) -> Vec<PersonItem> {
    let owner = int(direct, "owner_id") as i32;
    let mut items = section("Participantes", "", list(direct, "members").iter(), |person| online.contains(&person));
    for item in &mut items {
        if item.id == owner {
            item.detail = "Dono do grupo".into();
        } else if me as i32 == owner {
            item.tie = "member".into();
        }
    }
    items
}

/// Bolinha da foto: 1 está aqui, 2 fora, 3 ausente e 4 não quer ser interrompida.
pub fn presence(person: &Value, online: bool) -> i32 {
    match text(person, "mode") {
        _ if !online => 2,
        "away" => 3,
        "dnd" => 4,
        _ => 1,
    }
}

/// Cargos da pessoa, do maior para o menor.
pub fn roles(detail: &Value, person: i64) -> String {
    let held = list(detail, "memberRoles");
    let has = |role: &&Value| held.iter().any(|row| int(row, "role_id") == id(role) && int(row, "user_id") == person);
    list(detail, "roles").iter().filter(has).map(|role| text(role, "name")).collect::<Vec<_>>().join(", ")
}

/// Usuário que a pessoa digita para entrar; robô não tem um.
pub fn handle(person: &Value) -> &str {
    if int(person, "bot") == 1 { "Robô" } else { text(person, "username") }
}

pub fn members(detail: &Value, online: &HashSet<i64>) -> Vec<MemberItem> {
    let owner = int(&detail["space"], "owner_id");
    let title_of_owner = if detail["direct"] == true { "Dono do grupo" } else { "Dono do servidor" };
    let mut items = Vec::new();
    for (here, title) in [(true, "Por aqui"), (false, "Fora agora")] {
        let group: Vec<_> = list(detail, "members").iter().filter(|member| online.contains(&id(member)) == here).collect();
        for (index, member) in group.iter().enumerate() {
            let shade = name_color(detail, id(member));
            items.push(MemberItem {
                id: id(member) as i32,
                name: text(member, "display_name").into(),
                detail: match text(member, "status_text") {
                    "" if id(member) == owner => title_of_owner,
                    "" => handle(member),
                    status => status,
                }
                .into(),
                presence: presence(member, here),
                bio: text(member, "bio").into(),
                color: shade.unwrap_or_default(),
                colored: shade.is_some(),
                online: here,
                dress: dress(member),
                heading: if index == 0 { format!("{title}, {}", group.len()) } else { String::new() }.into(),
            });
        }
    }
    items
}

/// O visual que a pessoa escolheu. Sem escolha, o cartão usa a cor que sai do número dela.
pub fn dress(person: &Value) -> DressItem {
    let look: Value = serde_json::from_str(text(person, "look")).unwrap_or_default();
    let tint = art::tint(id(person) as i32);
    let chosen = |part: &str| look[part].as_str().map(color);
    let top = chosen("top").unwrap_or(tint);
    let bottom = chosen("bottom").unwrap_or_else(|| chosen("top").unwrap_or(tint).darker(1.2));
    let light = |color: Color| f32::from(color.red()) * 0.3 + f32::from(color.green()) * 0.59 + f32::from(color.blue()) * 0.11;
    let pick = |part: &str, count: usize| look[part].as_u64().map_or(0, |value| (value as usize).min(count - 1));
    let charm = |part: &str, kind: Kind| look[part].as_i64().map_or(0, |code| enfeites::find(kind, code as i32).map_or(0, |(theme, color)| enfeites::code(theme, color)));
    DressItem {
        top,
        bottom,
        // As letras ficam escuras em um cartão claro.
        paper: if light(top).max(light(bottom)) > 150.0 { rgb(0x0b0b0c) } else { rgb(0xffffff) },
        ink: chosen("ink").unwrap_or_default(),
        inked: chosen("ink").is_some(),
        font: FONTS[pick("font", FONTS.len())].1.into(),
        glow: look["glow"] == 1,
        tint: chosen("ink").unwrap_or_else(|| top.brighter(0.6)),
        frame: charm("frame", Kind::Frame),
        ring: charm("ring", Kind::Photo),
        plate: charm("plate", Kind::Plate),
        effect: charm("effect", Kind::Effect),
    }
}

/// O cartão de alguém.
pub fn card(person: &Value, detail: &Value, online: bool) -> CardItem {
    CardItem {
        id: id(person) as i32,
        name: text(person, "display_name").into(),
        handle: handle(person).into(),
        status: text(person, "status_text").into(),
        bio: text(person, "bio").into(),
        roles: roles(detail, id(person)).into(),
        presence: presence(person, online),
        dress: dress(person),
    }
}

/// Quem pode ser chamado com `@`: pessoas, cargos e todos.
pub fn named(detail: &Value) -> Vec<Named> {
    const PLAIN: &str = "#b7a2ff";
    let people = list(detail, "members").iter().map(|member| Named {
        key: text(member, "username").into(),
        shown: text(member, "display_name").into(),
        person: id(member),
        color: PLAIN.into(),
    });
    let roles = list(detail, "roles").iter().filter(|role| int(role, "everyone") == 0).map(|role| Named {
        key: text(role, "name").into(),
        shown: text(role, "name").into(),
        person: 0,
        color: role["color"].as_str().unwrap_or(PLAIN).into(),
    });
    people.chain(roles).chain([Named { key: EVERYONE.into(), shown: EVERYONE.into(), person: 0, color: PLAIN.into() }]).collect()
}

/// Texto e emojis do servidor em pedaços, porque a tela não põe imagem no meio de um texto. Vazio se não há nenhum.
fn pieces(body: &str, named: &[Named], emojis: &[Value], id: i64, open: bool) -> Vec<PieceItem> {
    let mut items = Vec::new();
    if emojis.is_empty() || body.contains('`') {
        return items;
    }
    let words = |items: &mut Vec<PieceItem>, text: &str| {
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                items.push(PieceItem { line: true, ..Default::default() });
            }
            // Um negrito de várias palavras não cabe em pedaços: elas vão sem ele.
            let flat = markup::plain(line, named);
            let apart: Vec<_> = line.split_whitespace().map(|word| markup::plain(word, named)).collect();
            let line = if apart.join(" ") == flat.split_whitespace().collect::<Vec<_>>().join(" ") { line } else { flat.as_str() };
            items.extend(line.split_whitespace().map(|word| PieceItem { text: markup::rich(word, named, id, open), ..Default::default() }));
        }
    };
    let (mut start, mut at, mut found) = (0, 0, false);
    while let Some(open) = body[at..].find(':').map(|found| at + found) {
        let rest = &body[open + 1..];
        let emoji = rest.find(':').and_then(|end| Some((end, emojis.iter().find(|emoji| text(emoji, "name") == &rest[..end])?)));
        at = open + 1;
        if let Some((end, emoji)) = emoji {
            words(&mut items, &body[start..open]);
            items.push(PieceItem { own: self::id(emoji) as i32, ..Default::default() });
            at = open + end + 2;
            start = at;
            found = true;
        }
    }
    if !found {
        return Vec::new();
    }
    words(&mut items, &body[start..]);
    items
}

/// Número do emoji do servidor em `:nome:`, ou 0.
fn own(emoji: &str, emojis: &[Value]) -> i32 {
    let name = emoji.strip_prefix(':').and_then(|name| name.strip_suffix(':'));
    name.and_then(|name| emojis.iter().find(|emoji| text(emoji, "name") == name)).map_or(0, |emoji| id(emoji) as i32)
}

/// O que as mensagens precisam saber de fora delas.
pub struct Scene<'a> {
    pub detail: &'a Value,
    pub me: i64,
    pub perms: i64,
    pub may_send: bool,
    pub pictures: &'a HashMap<String, Option<Image>>,
    pub today: DateTime<Local>,
    /// Pessoas que a dona da conta ignora.
    pub ignored: &'a HashSet<i64>,
    /// Mensagens com o spoiler à vista.
    pub revealed: &'a HashSet<i64>,
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    if items.is_empty() { ModelRc::default() } else { ModelRc::new(VecModel::from(items)) }
}

pub fn holds(users: &Value, person: i64) -> bool {
    users.as_array().is_some_and(|users| users.iter().any(|user| user.as_i64() == Some(person)))
}

/// "Ana, Beto e Caio", ou só os primeiros quando é muita gente.
fn people(detail: &Value, users: &[Value]) -> String {
    let name = |user: &Value| match find(list(detail, "members"), user.as_i64().unwrap_or(0)) {
        Some(member) => text(member, "display_name").to_owned(),
        None => "quem já saiu".into(),
    };
    let shown = if users.len() > 6 { 5 } else { users.len().saturating_sub(1) };
    let first = users[..shown].iter().map(name).collect::<Vec<_>>().join(", ");
    let last = match users.len() - shown {
        0 => return String::new(),
        1 => name(&users[shown]),
        rest => format!("mais {rest} pessoas"),
    };
    if first.is_empty() { last } else { format!("{first} e {last}") }
}

/// Tamanho até onde um GIF anda sozinho; um maior só ao abrir.
const MOVES: i64 = 10 * 1024 * 1024;

/// Uma linha só, para citar a mensagem.
pub fn summary(message: &Value, named: &[Named]) -> String {
    let body = markup::plain(text(message, "body"), named);
    let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if body.is_empty() { "Arquivo".into() } else { body }
}

fn file(row: &Value, sent: bool, pictures: &HashMap<String, Option<Image>>) -> FileItem {
    let id = if sent { text(row, "id") } else { "" };
    let size = int(row, "size").unsigned_abs();
    let spoken = sent && text(row, "type") == "audio/wav";
    FileItem {
        spoken,
        // Só a gravada aqui diz a duração pelo tamanho.
        length: if text(row, "name") == memo::NAME { memo::length(size as usize) } else { String::new() }.into(),
        id: id.into(),
        name: text(row, "name").into(),
        size: size_label(size).into(),
        photo: sent && !spoken && row["preview"] == true,
        moves: sent && text(row, "type") == "image/gif" && int(row, "size") <= MOVES,
        picture: pictures.get(id).cloned().flatten().unwrap_or_default(),
    }
}

/// Opções da enquete e a linha de baixo, com quantas pessoas votaram.
fn poll(row: &Value, me: i64) -> (Vec<OptionItem>, String) {
    let options = list(row, "options");
    let voters: HashSet<_> = options.iter().flat_map(|option| list(option, "users")).filter_map(Value::as_i64).collect();
    let items = options.iter().map(|option| OptionItem {
        id: id(option) as i32,
        label: text(option, "label").into(),
        votes: list(option, "users").len() as i32,
        share: list(option, "users").len() as f32 / voters.len().max(1) as f32,
        mine: holds(&option["users"], me),
    });
    let count = match voters.len() {
        0 => "Ninguém votou ainda.".into(),
        1 => "1 pessoa votou.".into(),
        many => format!("{many} pessoas votaram."),
    };
    (items.collect(), if row["multiple"] == true { format!("{count} Dá para marcar mais de uma.") } else { count })
}

/// A mensagem de quem é ignorado, sem nada do que ela dizia.
fn masked(row: &Value) -> Value {
    let mut row = row.clone();
    row["body"] = "Mensagem escondida, de alguém que você ignora.".into();
    for field in ["files", "reactions", "poll", "reply"] {
        row[field] = Value::Null;
    }
    row
}

/// Mensagens na ordem em que aparecem. `state` só existe nas que ainda não chegaram ao servidor.
pub fn messages<'a>(rows: impl Iterator<Item = &'a Value>, scene: &Scene) -> Vec<MessageItem> {
    let Scene { detail, me, .. } = *scene;
    let mut items = Vec::new();
    let named = named(detail);
    let (stickers, emojis): (Vec<Value>, Vec<Value>) = list(detail, "emojis").iter().cloned().partition(|emoji| int(emoji, "sticker") == 1);
    let mut last: Option<(i64, i64)> = None;
    for row in rows {
        let hidden = scene.ignored.contains(&int(row, "author_id")).then(|| masked(row));
        let row = hidden.as_ref().unwrap_or(row);
        let (author, at) = (int(row, "author_id"), int(row, "created_at"));
        let new_day = last.is_none_or(|(_, before)| when(before).date_naive() != when(at).date_naive());
        let shade = name_color(detail, author);
        let mine = author == me;
        let sent = int(row, "state") == 0;
        let (options, poll_note) = if row["poll"].is_object() { poll(&row["poll"], me) } else { Default::default() };
        let reactions = list(row, "reactions").iter().map(|reaction| ReactionItem {
            emoji: text(reaction, "emoji").into(),
            own: own(text(reaction, "emoji"), &emojis),
            count: list(reaction, "users").len() as i32,
            mine: holds(&reaction["users"], me),
            who: people(detail, list(reaction, "users")).into(),
        });
        let open = scene.revealed.contains(&id(row));
        let pieces = pieces(text(row, "body"), &named, &emojis, id(row), open);
        let sticker = stickers.iter().find(|emoji| i64::from(own(text(row, "body").trim(), &stickers)) == id(emoji));
        items.push(MessageItem {
            id: id(row) as i32,
            nonce: text(row, "nonce").into(),
            author_id: author as i32,
            author: text(row, "author_name").into(),
            bot: int(row, "author_bot") == 1,
            color: shade.unwrap_or_default(),
            colored: shade.is_some(),
            time: when(at).format("%H:%M").to_string().into(),
            day: if new_day { day_label(when(at), scene.today) } else { String::new() }.into(),
            body: text(row, "body").into(),
            rich: markup::rich(text(row, "body"), &named, id(row), open),
            called: holds(&row["mentions"], me),
            // Só emojis: ficam grandes.
            big: pieces.len() <= 10 && pieces.iter().all(|piece| piece.own != 0),
            pieces: model(pieces),
            sticker: sticker.map_or(0, id) as i32,
            sticker_moves: sent && sticker.is_some_and(|emoji| int(emoji, "moves") == 1),
            forwarded: int(row, "forwarded") == 1,
            grouped: !new_day && row["reply"].is_null() && last.is_some_and(|(before, time)| before == author && at - time < GROUP_MS),
            edited: row["edited_at"].is_i64(),
            can_edit: mine && scene.may_send && options.is_empty() && int(row, "forwarded") == 0,
            can_delete: mine || scene.perms & MANAGE_MESSAGES != 0,
            pinned: int(row, "pinned") == 1,
            can_pin: sent && (scene.perms & MANAGE_MESSAGES != 0 || detail["direct"] == true && scene.may_send),
            state: int(row, "state") as i32,
            reply_id: id(&row["reply"]) as i32,
            reply_author: text(&row["reply"], "author_name").into(),
            reply_body: summary(&row["reply"], &named).into(),
            files: model(list(row, "files").iter().map(|row| file(row, sent, scene.pictures)).collect()),
            reactions: model(reactions.collect()),
            options: model(options),
            multiple: row["poll"]["multiple"] == true,
            poll_note: poll_note.into(),
            replies: int(&row["thread"], "count") as i32,
            fresh: !sent || scene.today.timestamp_millis() - at < FRESH_MS,
        });
        last = Some((author, at));
    }
    items
}

pub fn result(row: &Value, detail: &Value) -> ResultItem {
    let channel = find(list(detail, "channels"), int(row, "channel_id")).map_or("", |channel| text(channel, "name"));
    let files: Vec<_> = list(row, "files").iter().map(|file| text(file, "name")).collect();
    ResultItem {
        author: text(row, "author_name").into(),
        // Conversa direta tem um canal só, com o nome que já está no topo da tela.
        place: match (int(row, "thread_id") != 0, detail["direct"] == true) {
            (false, true) => String::new(),
            (true, true) => "tópico".into(),
            (false, false) => channel.to_owned(),
            (true, false) => format!("tópico em {channel}"),
        }
        .into(),
        time: when(int(row, "created_at")).format("%d/%m/%Y às %H:%M").to_string().into(),
        body: markup::plain(text(row, "body"), &named(detail)).chars().take(300).collect::<String>().into(),
        files: files.join(", ").into(),
    }
}

/// Linha das listas de moderação: o que é e, embaixo, os detalhes.
pub fn ledger(panel: Panel, row: &Value, detail: &Value) -> LedgerItem {
    let moment = |field: &str| when(int(row, field)).format("%d/%m/%Y às %H:%M");
    let (title, note) = match panel {
        Panel::Bans => {
            let (username, reason) = (text(row, "username"), text(row, "reason"));
            (text(row, "display_name").into(), if reason.is_empty() { username.into() } else { format!("{username}. Motivo: {reason}") })
        }
        Panel::Invites => {
            let uses = match (int(row, "uses"), int(row, "max_uses")) {
                (1, 0) => "usado 1 vez".into(),
                (uses, 0) => format!("usado {uses} vezes"),
                (uses, most) => format!("usado {uses} de {most} vezes"),
            };
            let until = if row["expires_at"].is_null() { "sem prazo".into() } else { format!("vale até {}", moment("expires_at")) };
            (text(row, "code").to_owned(), format!("De {}, {uses}, {until}", text(row, "author_name")))
        }
        Panel::Audit => (format!("{} {}", text(row, "actor_name"), text(row, "action")), moment("created_at").to_string()),
        _ => {
            let channel = find(list(detail, "channels"), int(row, "channel_id")).map(|channel| text(channel, "name"));
            (text(row, "display_name").into(), channel.map_or("Robô".into(), |channel| format!("Webhook em {channel}")))
        }
    };
    LedgerItem { title: title.into(), note: note.into() }
}

pub fn typing_line(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("{one} está digitando…"),
        [one, two] => format!("{one} e {two} estão digitando…"),
        _ => "Várias pessoas estão digitando…".into(),
    }
}

/// Troca só as linhas que mudaram, para a tela não redesenhar nem perder o foco no resto.
pub fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, items: Vec<T>) {
    let old: Vec<T> = model.iter().collect();
    let start = old.iter().zip(&items).take_while(|(a, b)| a == b).count();
    let same_end = old[start..].iter().rev().zip(items[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (old_end, new_end) = (old.len() - same_end, items.len() - same_end);
    for (index, item) in items.into_iter().enumerate().take(new_end).skip(start) {
        if index < old_end {
            model.set_row_data(index, item);
        } else {
            model.insert(index, item);
        }
    }
    for index in (new_end..old_end).rev() {
        model.remove(index);
    }
}

/// Atualiza a lista que já está na tela em vez de trocar por outra igual, que a tela veria como mudança.
fn reuse<T: Clone + PartialEq + 'static>(old: &ModelRc<T>, new: &mut ModelRc<T>) {
    if let Some(rows) = old.as_any().downcast_ref::<VecModel<T>>() {
        sync(rows, new.iter().collect());
        *new = old.clone();
    }
}

pub fn sync_messages(model: &VecModel<MessageItem>, mut items: Vec<MessageItem>) {
    let key = |item: &MessageItem| (item.id, if item.id == 0 { item.nonce.clone() } else { SharedString::default() });
    let old: HashMap<_, _> = model.iter().map(|item| (key(&item), item)).collect();
    for item in &mut items {
        if let Some(old) = old.get(&key(item)) {
            reuse(&old.files, &mut item.files);
            reuse(&old.pieces, &mut item.pieces);
            reuse(&old.reactions, &mut item.reactions);
            reuse(&old.options, &mut item.options);
        }
    }
    sync(model, items);
}
