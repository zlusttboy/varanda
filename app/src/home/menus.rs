//! Menus de botão direito: o que dá para fazer com cada mensagem, pessoa, canal e servidor.

use slint::Model;

use super::*;
use crate::view::KICK;

type Deed = Rc<dyn Fn(&Mesinha)>;

/// Mais que qualquer número de mensagem: o servidor para na última do canal.
const ALL_READ: i64 = i64::MAX / 2;

#[derive(Default)]
pub(super) struct Menu {
    items: Vec<DeedItem>,
    deeds: Vec<Deed>,
    /// O próximo item começa um grupo.
    gap: bool,
}

impl Menu {
    fn add(&mut self, label: &str, deed: impl Fn(&Mesinha) + 'static) {
        self.items.push(DeedItem { label: label.into(), danger: false, gap: take(&mut self.gap) });
        self.deeds.push(Rc::new(deed));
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
        let mut menu = Menu::default();
        let state = self.state.borrow();
        if person == state.me {
            menu.add("Trocar foto de perfil", |this| this.pick_image("avatar"));
            menu.add("Configurações", |this| this.open_panel(Panel::Looks, 0));
            return menu;
        }
        let Some(row) = state.person(person) else { return menu };
        let (name, bot) = (text(row, "username").to_owned(), int(row, "bot") == 1);
        menu.add("Ver perfil", move |this| this.open_panel(Panel::Person, person));
        if state.may_send() && find(list(&state.detail, "members"), person).is_some() {
            menu.add("Chamar com @", move |this| this.mention(&name));
        }
        if !bot {
            menu.add("Conversar", move |this| this.with_person("talk", person));
        }
        let together = state.call.as_ref().is_some_and(|call| state.calls.get(&person).is_some_and(|(channel, _)| *channel == call.channel));
        if together {
            menu.add("Volume", move |this| this.open_panel(Panel::Volume, person));
        }
        if !bot {
            menu.split();
            match state.tie(person) {
                "friends" => menu.add("Desfazer amizade", move |this| this.ask("unfriend", person)),
                "incoming" => menu.add("Aceitar amizade", move |this| this.with_person("accept", person)),
                "outgoing" => menu.add("Cancelar pedido", move |this| this.with_person("drop", person)),
                "blocked" => menu.add("Desbloquear", move |this| this.with_person("unblock", person)),
                _ => menu.add("Pedir amizade", move |this| this.with_person("befriend", person)),
            }
        }
        let powers = state.powers(person);
        menu.split();
        if powers & KICK != 0 {
            menu.danger("Expulsar", move |this| this.ask_about(person, "expel"));
        }
        if powers & BAN != 0 {
            menu.danger("Banir", move |this| this.ask_about(person, "ban"));
        }
        menu
    }

    fn channel_menu(&self, channel: i64) -> Menu {
        let mut menu = Menu::default();
        let state = self.state.borrow();
        let Some(row) = state.channel_row(channel) else { return menu };
        if text(row, "kind") == "voice" {
            menu.add("Entrar na chamada", move |this| this.join_call(channel));
        } else {
            menu.add("Marcar como lido", move |this| this.see(channel));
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

    /// `kind`: message, thread, person, channel, direct ou space.
    pub(super) fn open_menu(&self, kind: &str, target: i64, x: f32, y: f32) {
        let menu = match kind {
            "message" => self.message_menu(target, false),
            "thread" => self.message_menu(target, true),
            "person" => self.person_menu(target),
            "channel" => self.channel_menu(target),
            "direct" => self.direct_menu(target),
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
        self.home(|home| {
            home.set_menu_message(if react { target as i32 } else { 0 });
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
        let deed = self.menu.borrow().deeds.get(index).cloned();
        self.close_menu();
        if let Some(deed) = deed {
            deed(self);
        }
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
