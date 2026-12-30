//! Transforma o que veio do servidor no que a tela mostra.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, Local, TimeZone};
use serde_json::{Value, json};
use slint::{Color, Image, Model, ModelRc, SharedString, VecModel};

use crate::files::size_label;
use crate::{ChannelItem, DirectItem, FileItem, LedgerItem, MemberItem, MessageItem, OptionItem, Panel, PersonItem, ReactionItem, ResultItem, Tile};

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
    (MUTE, "Silenciar pessoas"),
    (ADMIN, "Administrar tudo"),
];

pub const ROLE_COLORS: [&str; 8] = ["#ff8593", "#f5c04e", "#7cc4b0", "#6fa8c9", "#e08a4f", "#b79ae0", "#9ccc65", "#e57fc0"];
const GLAZES: [u32; 6] = [0xff8593, 0xf5c04e, 0x7cc4b0, 0xeaf3ec, 0x6fa8c9, 0xe08a4f];
const GROUP_MS: i64 = 5 * 60 * 1000;

pub fn channel_perms(kind: &str) -> &'static [i64] {
    match kind {
        "voice" => &[VIEW, CONNECT, SPEAK],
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

pub fn glaze(person: i32) -> Color {
    rgb(GLAZES[person.unsigned_abs() as usize % GLAZES.len()])
}

pub fn initial(name: &str) -> String {
    name.chars().next().map(|letter| letter.to_uppercase().collect()).unwrap_or_default()
}

/// Gira um desenho de 64×64 em quartos de volta. Os comandos só têm coordenadas absolutas.
fn turn(commands: &str, quarters: usize) -> String {
    let mut out = String::new();
    let mut words = commands.split_whitespace();
    while let Some(word) = words.next() {
        if let Ok(x) = word.parse::<f32>() {
            let y = words.next().and_then(|word| word.parse::<f32>().ok()).unwrap_or(0.0);
            let (x, y) = (0..quarters).fold((x, y), |(x, y), _| (64.0 - y, x));
            out += &format!("{x} {y} ");
        } else {
            out += &format!("{word} ");
            // Raios e sinais do arco não mudam ao girar.
            if word == "A" {
                words.by_ref().take(5).for_each(|word| out += &format!("{word} "));
            }
        }
    }
    out
}

/// Ladrilho hidráulico do servidor: um canto sorteado pelo número e girado quatro vezes.
pub fn tile(space: i32) -> Tile {
    const CORNERS: [&str; 3] = ["M 0 0 L 32 0 A 32 32 0 0 1 0 32 Z", "M 0 0 L 32 0 L 0 32 Z", "M 0 0 L 20 0 A 20 20 0 0 1 0 20 Z"];
    const CENTERS: [&str; 4] = [
        "M 32 14 A 18 18 0 0 0 14 32 L 32 32 Z",
        "M 32 16 L 16 32 L 32 32 Z",
        "M 32 22 L 22 22 L 22 32 L 32 32 Z",
        "M 32 12 Q 30 30 12 32 L 32 32 Z",
    ];
    const EDGES: [&str; 3] = ["M 32 0 L 26 8 L 32 14 Z", "M 32 0 A 8 8 0 0 0 32 14 Z", ""];
    let mut seed = (space as u32).wrapping_add(7).wrapping_mul(2_654_435_761);
    let mut pick = |options: usize| {
        seed = (seed ^ (seed >> 15)).wrapping_mul(2_246_822_519).wrapping_add(0x9e37_79b9);
        (seed >> 8) as usize % options
    };
    let first = pick(GLAZES.len());
    let second = (first + 1 + pick(GLAZES.len() - 1)) % GLAZES.len();
    let corner = CORNERS[pick(CORNERS.len())];
    let center = CENTERS[pick(CENTERS.len())];
    let corner = format!("{corner} {}", EDGES[pick(EDGES.len())]);
    let around = |shape: &str| (0..4).map(|quarters| turn(shape, quarters)).collect::<String>();
    Tile { first: rgb(GLAZES[first]), second: rgb(GLAZES[second]), corners: around(&corner).into(), center: around(center).into() }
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

/// Canais soltos primeiro, depois cada categoria com os seus. Embaixo do canal de voz vem quem está nele.
pub fn channels(detail: &Value, calls: &Calls, speaking: &HashSet<i64>) -> Vec<ChannelItem> {
    let item = |row: &Value, kind: &str| ChannelItem {
        id: id(row) as i32,
        name: text(row, "name").into(),
        kind: kind.into(),
        unread: row["unread"] == true,
        ..ChannelItem::default()
    };
    let talking = |channel: i64| {
        let there = list(detail, "members").iter().filter_map(move |member| Some((member, calls.get(&id(member)).filter(|(place, _)| *place == channel)?)));
        there.map(|(member, (_, how))| ChannelItem {
            id: id(member) as i32,
            name: text(member, "display_name").into(),
            kind: "person".into(),
            unread: false,
            speaking: speaking.contains(&id(member)),
            muted: how["muted"] == true,
            deafened: how["deafened"] == true,
        })
    };
    let inside = |category: Option<i64>| {
        let rows = list(detail, "channels").iter().filter(move |row| row["category_id"].as_i64() == category);
        rows.flat_map(|row| std::iter::once(item(row, text(row, "kind"))).chain(talking(id(row)))).collect::<Vec<_>>()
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
        first.heading = format!("{title} ({count})").into();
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
        friends("Na varanda", true),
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

/// Usuário que a pessoa digita para entrar; robô não tem um.
pub fn handle(person: &Value) -> &str {
    if int(person, "bot") == 1 { "Robô" } else { text(person, "username") }
}

pub fn members(detail: &Value, online: &HashSet<i64>) -> Vec<MemberItem> {
    let owner = int(&detail["space"], "owner_id");
    let title_of_owner = if detail["direct"] == true { "Dono do grupo" } else { "Dono do servidor" };
    let mut items = Vec::new();
    for (here, title) in [(true, "Na varanda"), (false, "Fora agora")] {
        let group: Vec<_> = list(detail, "members").iter().filter(|member| online.contains(&id(member)) == here).collect();
        for (index, member) in group.iter().enumerate() {
            let shade = name_color(detail, id(member));
            items.push(MemberItem {
                id: id(member) as i32,
                name: text(member, "display_name").into(),
                detail: if id(member) == owner { title_of_owner } else { handle(member) }.into(),
                color: shade.unwrap_or_default(),
                colored: shade.is_some(),
                online: here,
                heading: if index == 0 { format!("{title} ({})", group.len()) } else { String::new() }.into(),
            });
        }
    }
    items
}

/// O que as mensagens precisam saber de fora delas.
pub struct Scene<'a> {
    pub detail: &'a Value,
    pub me: i64,
    pub perms: i64,
    pub may_send: bool,
    pub pictures: &'a HashMap<String, Option<Image>>,
    pub today: DateTime<Local>,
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

/// Uma linha só, para citar a mensagem.
fn summary(message: &Value) -> String {
    let body = text(message, "body").split_whitespace().collect::<Vec<_>>().join(" ");
    if body.is_empty() { "Arquivo".into() } else { body }
}

fn file(row: &Value, sent: bool, pictures: &HashMap<String, Option<Image>>) -> FileItem {
    let id = if sent { text(row, "id") } else { "" };
    FileItem {
        id: id.into(),
        name: text(row, "name").into(),
        size: size_label(int(row, "size").unsigned_abs()).into(),
        photo: sent && row["preview"] == true,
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

/// Mensagens na ordem em que aparecem. `state` só existe nas que ainda não chegaram ao servidor.
pub fn messages<'a>(rows: impl Iterator<Item = &'a Value>, scene: &Scene) -> Vec<MessageItem> {
    let Scene { detail, me, .. } = *scene;
    let mut items = Vec::new();
    let mut last: Option<(i64, i64)> = None;
    for row in rows {
        let (author, at) = (int(row, "author_id"), int(row, "created_at"));
        let new_day = last.is_none_or(|(_, before)| when(before).date_naive() != when(at).date_naive());
        let shade = name_color(detail, author);
        let mine = author == me;
        let sent = int(row, "state") == 0;
        let (options, poll_note) = if row["poll"].is_object() { poll(&row["poll"], me) } else { Default::default() };
        let reactions = list(row, "reactions").iter().map(|reaction| ReactionItem {
            emoji: text(reaction, "emoji").into(),
            count: list(reaction, "users").len() as i32,
            mine: holds(&reaction["users"], me),
            who: people(detail, list(reaction, "users")).into(),
        });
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
            grouped: !new_day && row["reply"].is_null() && last.is_some_and(|(before, time)| before == author && at - time < GROUP_MS),
            edited: row["edited_at"].is_i64(),
            can_edit: mine && scene.may_send && options.is_empty(),
            can_delete: mine || scene.perms & MANAGE_MESSAGES != 0,
            state: int(row, "state") as i32,
            reply_id: id(&row["reply"]) as i32,
            reply_author: text(&row["reply"], "author_name").into(),
            reply_body: summary(&row["reply"]).into(),
            files: model(list(row, "files").iter().map(|row| file(row, sent, scene.pictures)).collect()),
            reactions: model(reactions.collect()),
            options: model(options),
            multiple: row["poll"]["multiple"] == true,
            poll_note: poll_note.into(),
            replies: int(&row["thread"], "count") as i32,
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
        body: text(row, "body").chars().take(300).collect::<String>().into(),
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
            reuse(&old.reactions, &mut item.reactions);
            reuse(&old.options, &mut item.options);
        }
    }
    sync(model, items);
}
