//! Menus de botão direito: o que dá para fazer com cada mensagem, pessoa, canal e servidor.

use slint::Model;

use super::*;
use crate::view::{KICK, MUTE};

/// Tipos de item, como a tela os conhece.
const CHECK: i32 = 1;
const VOLUME: i32 = 2;
const BRANCH: i32 = 3;

type Deed = Rc<dyn Fn(&Mesinha)>;

/// Mais que qualquer número de mensagem: o servidor para na última do canal.
pub(super) const ALL_READ: i64 = i64::MAX / 2;

#[derive(Default)]
pub(super) struct Menu {
    items: Vec<DeedItem>,
    deeds: Vec<Deed>,
    /// O que abre ao lado de cada item; quase sempre, nada.
    more: Vec<Menu>,
    /// O submenu aberto e de quem é o volume.
    open: Option<usize>,
    person: i64,
    /// O próximo item começa um grupo.
    gap: bool,
}

impl Menu {
    fn put(&mut self, item: DeedItem, more: Menu, deed: impl Fn(&Mesinha) + 'static) {
        self.items.push(DeedItem { gap: take(&mut self.gap), ..item });
        self.deeds.push(Rc::new(deed));
        self.more.push(more);
    }

    fn add(&mut self, label: &str, deed: impl Fn(&Mesinha) + 'static) {
        self.put(DeedItem { label: label.into(), ..Default::default() }, Menu::default(), deed);
    }

    fn explained(&mut self, label: &str, note: &str, deed: impl Fn(&Mesinha) + 'static) {
        self.put(DeedItem { label: label.into(), note: note.into(), ..Default::default() }, Menu::default(), deed);
    }

    /// Caixinha: o menu continua aberto depois do clique.
    fn check(&mut self, label: &str, on: bool, deed: impl Fn(&Mesinha) + 'static) {
        self.put(DeedItem { label: label.into(), kind: CHECK, on, ..Default::default() }, Menu::default(), deed);
    }

    /// Abre outra lista ao lado. Vazia, nem aparece.
    fn branch(&mut self, label: &str, more: Menu) {
        if !more.items.is_empty() {
            self.put(DeedItem { label: label.into(), kind: BRANCH, ..Default::default() }, more, |_| {});
        }
    }

    fn danger(&mut self, label: &str, deed: impl Fn(&Mesinha) + 'static) {
        self.add(label, deed);
        if let Some(item) = self.items.last_mut() {
            item.danger = true;
        }
    }

    fn split(&mut self) {
        self.gap = !self.items.is_empty();
    }
}

/// Marca ou desmarca a caixinha, no menu e na tela.
fn flip(menu: &mut Menu, index: usize, shown: &VecModel<DeedItem>) {
    let item = &mut menu.items[index];
    item.on = !item.on;
    shown.set_row_data(index, item.clone());
}

impl Mesinha {
    fn message_menu(&self, message: i64, side: bool) -> Menu {
        let mut menu = Menu::default();
        let rows = if side { &self.lists.aside } else { &self.lists.messages };
        let Some(item) = rows.iter().find(|item| i64::from(item.id) == message && message != 0) else { return menu };
        let (may_send, mine) = {
            let state = self.state.borrow();
            (state.may_send(), i64::from(item.author_id) == state.me)
        };
        if may_send {
            menu.add("Responder", move |this| this.reply(side, message));
        }
        if item.can_edit {
            menu.add("Editar mensagem", move |this| this.edit(side, message));
        }
        if !side && (may_send || item.replies > 0) {
            menu.add(if item.replies > 0 { "Abrir tópico" } else { "Criar tópico" }, move |this| this.open_thread(message));
        }
        // Uma figurinha só aparece no servidor dela, e os votos de uma enquete não vão junto.
        if item.sticker == 0 && item.options.row_count() == 0 {
            menu.add("Encaminhar", move |this| this.open_panel(Panel::Forward, message));
        }
        menu.split();
        let saved = self.state.borrow().is_saved(message);
        menu.add(if saved { "Tirar das favoritas" } else { "Favoritar" }, move |this| this.keep_message(message, !saved));
        let mut times = Menu::default();
        for (label, at) in later::presets(Local::now()) {
            times.add(label, move |this| this.remind(message, at));
        }
        times.split();
        times.add("Outro horário", move |this| this.open_panel(Panel::Later, message));
        menu.branch("Lembrar", times);
        if let Some(gif) = self.state.borrow().message(message).and_then(|row| list(row, "files").iter().find(|file| picker::is_gif(file))) {
            let gif = text(gif, "id").to_owned();
            let kept = self.state.borrow().gifs.iter().any(|file| text(file, "id") == gif);
            menu.add(if kept { "Tirar dos GIFs guardados" } else { "Guardar GIF" }, move |this| this.keep_gif(&gif, !kept));
        }
        if !item.body.is_empty() {
            let body = item.body.clone();
            menu.add("Copiar texto", move |this| this.copy(&body));
        }
        if item.can_pin {
            let pinned = item.pinned;
            menu.add(if pinned { "Soltar do canal" } else { "Fixar no canal" }, move |this| {
                this.change(if pinned { Method::DELETE } else { Method::PUT }, format!("/api/messages/{message}/pin"), json!({}));
            });
        }
        if !mine && !side {
            menu.add("Marcar como não lida", move |this| this.unread(message));
        }
        if item.can_delete {
            menu.split();
            menu.danger("Apagar mensagem", move |this| this.ask("message", message));
        }
        menu
    }

    fn person_menu(&self, person: i64) -> Menu {
        let mut menu = Menu { person, ..Menu::default() };
        let state = self.state.borrow();
        if person == state.me {
            menu.add("Perfil", |this| this.open_panel(Panel::Me, 0));
            if let Some(call) = &state.call {
                menu.split();
                menu.check("Desligar microfone", call.quiet().0, |this| this.toggle_microphone());
                menu.check("Parar de ouvir", call.quiet().1, |this| this.toggle_deaf());
                menu.split();
            }
            menu.add("Configurações", |this| this.open_panel(Panel::Looks, 0));
            return menu;
        }
        let Some(row) = state.person(person) else { return menu };
        let settings = self.settings.borrow();
        let (name, bot, tie) = (text(row, "username").to_owned(), int(row, "bot") == 1, state.tie(person));
        let member = !state.direct && find(list(&state.detail, "members"), person).is_some();
        menu.add("Perfil", move |this| this.open_panel(Panel::Person, person));
        if state.may_send() && find(list(&state.detail, "members"), person).is_some() {
            let name = name.clone();
            menu.add("Mencionar", move |this| this.mention(&name));
        }
        if !bot && tie != "blocked" {
            menu.add("Mensagem", move |this| this.with_person("talk", person));
            menu.add("Iniciar chamada", move |this| this.with_person("call", person));
        }
        if state.calls.get(&person).is_some_and(|(channel, _)| *channel == state.channel) {
            let key = Key { person, screen: false };
            menu.add(if state.seating.pinned == Some(key) { "Tirar o destaque" } else { "Destacar na chamada" }, move |this| this.pin(key));
        }
        let noted = settings.notes.contains_key(&person);
        menu.explained(if noted { "Editar nota" } else { "Adicionar nota" }, "Só você vê", move |this| this.open_panel(Panel::Note, person));
        let place = state.calls.get(&person).map(|(channel, _)| *channel);
        if !bot && state.call.as_ref().is_some_and(|call| place == Some(call.channel)) {
            menu.split();
            menu.put(DeedItem { label: "Volume".into(), kind: VOLUME, ..Default::default() }, Menu::default(), |_| {});
            menu.split();
            for (label, mark) in [("Silenciar", "hushed"), ("Silenciar painel de sons", "quiet"), ("Desativar vídeo", "blind")] {
                menu.check(label, settings.marked(mark, person), move |this| this.mark_person(mark, person));
            }
        }
        menu.split();
        if !bot && tie != "blocked" {
            let mut spaces = Menu::default();
            for space in state.spaces.iter().filter(|space| !(member && id(space) == state.space)) {
                let space = (id(space), text(space, "name").to_owned());
                spaces.add(&space.1.clone(), move |this| this.invite_person(person, space.clone()));
            }
            menu.branch("Convidar para o servidor", spaces);
        }
        if !bot {
            match tie {
                "friends" => menu.add("Desfazer amizade", move |this| this.ask_about(person, "unfriend")),
                "incoming" => menu.add("Aceitar amizade", move |this| this.with_person("accept", person)),
                "outgoing" => menu.add("Cancelar pedido", move |this| this.with_person("drop", person)),
                "blocked" => {}
                _ => menu.add("Adicionar amigo", move |this| this.with_person("befriend", person)),
            }
        }
        let ignored = settings.marked("ignored", person);
        menu.add(if ignored { "Parar de ignorar" } else { "Ignorar" }, move |this| {
            this.mark_person("ignored", person);
            this.tell(if ignored { "As mensagens dessa pessoa voltaram a aparecer." } else { "As mensagens dessa pessoa ficam escondidas. Ela não é avisada." });
        });
        match tie {
            _ if bot => {}
            "blocked" => menu.add("Desbloquear", move |this| this.with_person("unblock", person)),
            _ => menu.danger("Bloquear", move |this| this.ask_about(person, "block")),
        }

        let powers = state.powers(person);
        menu.split();
        if member && state.space_perm(MANAGE_ROLES) {
            let mut roles = Menu::default();
            for role in list(&state.detail, "roles").iter().filter(|role| int(role, "everyone") == 0) {
                let role_id = id(role);
                roles.check(text(role, "name"), state.holds_role(role_id, person), move |this| this.toggle_role(role_id, person));
            }
            menu.branch("Cargos", roles);
        }
        if powers & MUTE != 0 && place.is_some_and(|place| state.channel_row(place).is_some()) {
            let mut rooms = Menu::default();
            for room in list(&state.detail, "channels").iter().filter(|row| text(row, "kind") == "voice" && Some(id(row)) != place) {
                let room_id = id(room);
                rooms.add(text(room, "name"), move |this| this.move_person(person, Some(room_id)));
            }
            menu.branch("Mover para", rooms);
            menu.danger("Desconectar da chamada", move |this| this.move_person(person, None));
        }
        if powers & KICK != 0 {
            menu.danger("Expulsar", move |this| this.ask_about(person, "expel"));
        }
        if powers & BAN != 0 {
            menu.danger("Banir", move |this| this.ask_about(person, "ban"));
        }
        if !bot {
            menu.split();
            menu.add("Copiar usuário", move |this| this.copy(&name));
        }
        menu
    }

    /// Como a sala da chamada se arruma.
    fn stage_menu(&self) -> Menu {
        let mut menu = Menu::default();
        let settings = self.settings.borrow();
        for (view, label) in (0..).zip(stage::VIEWS) {
            menu.check(label, settings.stage == view, move |this| {
                this.close_menu();
                this.pick_view(view);
            });
        }
        menu.split();
        menu.check("Mostrar minha própria tela", !settings.has("no-own-screen"), |this| this.flip("no-own-screen"));
        menu.check("Esconder quem está sem vídeo", settings.has("only-video"), |this| this.flip("only-video"));
        menu
    }

    fn toggle_role(&self, role: i64, person: i64) {
        let has = self.state.borrow().holds_role(role, person);
        let method = if has { Method::DELETE } else { Method::PUT };
        self.act(method, format!("/api/roles/{role}/members/{person}"), Value::Null, |_, _| {});
    }

    fn move_person(&self, person: i64, channel: Option<i64>) {
        self.act(Method::PUT, self.space_path(&format!("/voice/{person}")), json!({ "channelId": channel }), |_, _| {});
    }

    pub(super) fn invite_link(&self, code: &str) -> String {
        self.api.url(&format!("/convite/{code}"))
    }

    /// Cria um convite de um uso e manda na conversa a dois.
    fn invite_person(&self, person: i64, (space, name): (i64, String)) {
        let body = json!({ "expiresIn": 604_800, "maxUses": 1 });
        self.act(Method::POST, format!("/api/spaces/{space}/invites"), body, move |this, reply| {
            let body = json!({ "body": format!("Entre no servidor {name} por este convite: {}", this.invite_link(text(&reply, "code"))), "nonce": new_nonce() });
            this.act(Method::POST, "/api/direct".into(), json!({ "userIds": [person] }), move |this, reply| {
                this.act(Method::POST, format!("/api/channels/{}/messages", int(&reply, "channelId")), body, |this, _| this.tell("Convite enviado na conversa de vocês."));
            });
        });
    }

    pub(super) fn save_note(&self, note: &str) {
        let person = self.state.borrow().target;
        {
            let mut settings = self.settings.borrow_mut();
            let note = note.trim();
            if note.is_empty() { settings.notes.remove(&person) } else { settings.notes.insert(person, note.to_owned()) };
            settings.save();
        }
        self.close_panel();
    }

    fn channel_menu(&self, channel: i64) -> Menu {
        let mut menu = Menu::default();
        let state = self.state.borrow();
        let Some(row) = state.channel_row(channel) else { return menu };
        if text(row, "kind") == "voice" {
            if state.call.as_ref().is_some_and(|call| call.channel == channel) {
                menu.add("Mudar o status", move |this| this.open_panel(Panel::Status, channel));
            } else {
                menu.add("Entrar na chamada", move |this| this.join_call(channel));
            }
        }
        menu.add("Marcar como lido", move |this| this.see(channel));
        if text(row, "kind") != "voice" {
            menu.add("Avisos", move |this| {
                this.open_channel(channel);
                this.open_panel(Panel::Alerts, 0);
            });
        }
        if state.space_perm(INVITE) {
            menu.add("Convidar", |this| this.open_panel(Panel::Invite, 0));
        }
        menu.split();
        if state.space_perm(MANAGE_CHANNELS) || state.space_perm(MANAGE_ROLES) {
            menu.add("Configurar canal", move |this| this.open_panel(Panel::Channel, channel));
        }
        if state.space_perm(MANAGE_CHANNELS) {
            menu.danger("Apagar canal", move |this| this.ask_about(channel, "channel"));
        }
        menu
    }

    fn direct_menu(&self, direct: i64) -> Menu {
        let mut menu = Menu::default();
        let state = self.state.borrow();
        let Some(row) = find(&state.directs, direct) else { return menu };
        let channel = int(row, "channel_id");
        menu.add("Marcar como lida", move |this| this.see(channel));
        if row["group"] == true {
            menu.add("Configurar grupo", move |this| this.open_panel(Panel::Group, direct));
            menu.split();
            menu.danger("Sair do grupo", move |this| this.ask("leave-group", direct));
        } else if let Some(person) = list(row, "members").iter().map(id).find(|member| *member != state.me) {
            menu.add("Ver perfil", move |this| this.open_panel(Panel::Person, person));
        }
        menu
    }

    fn space_menu(&self, space: i64) -> Menu {
        let mut menu = Menu::default();
        menu.add("Marcar tudo como lido", move |this| {
            let this = this.clone();
            this.clone().spawn(async move {
                match this.call(Method::POST, format!("/api/spaces/{space}/read"), json!({})).await {
                    Ok(_) => this.reload(),
                    Err(message) => this.tell(&message),
                }
            });
        });
        let state = self.state.borrow();
        // Os outros ainda não disseram o que a pessoa pode fazer neles.
        if state.direct || state.space != space || state.detail.is_null() {
            return menu;
        }
        if state.space_perm(INVITE) {
            menu.add("Convidar", |this| this.open_panel(Panel::Invite, 0));
        }
        if state.space_perm(MANAGE_CHANNELS) {
            menu.add("Criar canal", |this| this.open_panel(Panel::NewChannel, 0));
        }
        menu.add("Ajustes do servidor", |this| this.open_panel(Panel::Space, 0));
        if !state.owner() {
            menu.split();
            menu.danger("Sair do servidor", |this| this.ask("leave", 0));
        }
        menu
    }

    /// `kind`: message, thread, person, channel, direct, stage ou space.
    pub(super) fn open_menu(&self, kind: &str, target: i64, x: f32, y: f32) {
        self.freeze();
        let menu = match kind {
            "message" => self.message_menu(target, false),
            "thread" => self.message_menu(target, true),
            "person" => self.person_menu(target),
            "channel" => self.channel_menu(target),
            "direct" => self.direct_menu(target),
            "stage" => self.stage_menu(),
            _ => self.space_menu(target),
        };
        if menu.items.is_empty() {
            return;
        }
        let react = matches!(kind, "message" | "thread") && {
            let state = self.state.borrow();
            !state.direct || state.may_send()
        };
        self.lists.menu.set_vec(menu.items.clone());
        self.lists.more.set_vec(Vec::new());
        let volume = self.settings.borrow().volumes.get(&menu.person).copied().unwrap_or(100);
        self.home(|home| {
            home.set_menu_message(if react { target as i32 } else { 0 });
            home.set_menu_volume(volume);
            home.set_menu_more(-1);
            home.set_menu_x(x);
            home.set_menu_y(y);
            home.set_menu_open(true);
        });
        *self.menu.borrow_mut() = menu;
    }

    pub(super) fn close_menu(&self) {
        self.home(|home| home.set_menu_open(false));
        *self.menu.borrow_mut() = Menu::default();
    }

    pub(super) fn pick_menu(&self, index: usize) {
        let picked = self.menu.borrow().items.get(index).map(|item| item.kind).zip(self.menu.borrow().deeds.get(index).cloned());
        let Some((kind, deed)) = picked else { return };
        match kind {
            VOLUME => return,
            BRANCH => return self.open_more(index as i32),
            CHECK => flip(&mut self.menu.borrow_mut(), index, &self.lists.menu),
            _ => self.close_menu(),
        }
        deed(self);
    }

    /// Item do submenu aberto.
    pub(super) fn pick_more(&self, index: usize) {
        let deed = {
            let menu = &mut *self.menu.borrow_mut();
            let Some(open) = menu.open else { return };
            let Some(more) = menu.more.get_mut(open) else { return };
            let Some(deed) = more.deeds.get(index).cloned() else { return };
            let stays = more.items[index].kind == CHECK;
            if stays {
                flip(more, index, &self.lists.more);
            }
            (deed, stays)
        };
        if !deed.1 {
            self.close_menu();
        }
        deed.0(self);
    }

    /// -1 fecha o submenu.
    // shortcut: o submenu só abre com o mouse; rever se alguém usar o app só pelo teclado.
    pub(super) fn open_more(&self, index: i32) {
        let items = {
            let mut menu = self.menu.borrow_mut();
            menu.open = usize::try_from(index).ok();
            menu.open.and_then(|open| menu.more.get(open)).map(|more| more.items.clone()).unwrap_or_default()
        };
        self.lists.more.set_vec(items);
        self.home(|home| home.set_menu_more(index));
    }

    pub(super) fn change_menu_volume(&self, volume: i32) {
        let person = self.menu.borrow().person;
        self.home(|home| home.set_menu_volume(volume));
        self.set_volume_of(person, volume);
    }

    /// A confirmação volta para o painel de quem ela fala.
    fn ask_about(&self, target: i64, what: &str) {
        self.state.borrow_mut().target = target;
        self.ask(what, target);
    }

    fn copy(&self, body: &str) {
        if let Some(app) = self.window.upgrade() {
            app.invoke_copy(body.into());
        }
    }

    fn mention(&self, name: &str) {
        self.home(|home| {
            let draft = home.get_draft();
            let gap = if draft.is_empty() || draft.ends_with(' ') { "" } else { " " };
            home.set_draft(format!("{draft}{gap}@{name} ").into());
        });
    }

    /// Dá o canal como lido sem abrir.
    fn see(&self, channel: i64) {
        self.state.borrow_mut().seen(channel);
        self.paint();
        self.tell_read(channel, json!({ "messageId": ALL_READ }));
    }

    /// Daqui para baixo volta a contar como novidade.
    fn unread(&self, message: i64) {
        let channel = {
            let mut state = self.state.borrow_mut();
            let channel = state.channel;
            if let Some(row) = state.row_mut(channel) {
                row["unread"] = true.into();
            }
            channel
        };
        self.paint();
        self.tell("Marcada como não lida.");
        self.tell_read(channel, json!({ "messageId": message, "unread": true }));
    }

    pub(super) fn tell_read(&self, channel: i64, body: Value) {
        let this = self.clone();
        self.spawn(async move {
            // Se falhar, a próxima leitura marca de novo.
            let _ = this.call(Method::POST, format!("/api/channels/{channel}/read"), body).await;
        });
    }
}
