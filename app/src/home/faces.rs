//! Fotos que as pessoas e os servidores escolheram, no lugar da arte que sai do número deles.

use image::RgbaImage;

use super::*;
use crate::{RingItem, art};

/// De quem é a imagem. A tela usa a posição.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Person,
    Icon,
    Cover,
    Emoji,
    Banner,
}

#[derive(Default)]
pub(super) struct Faces {
    /// Endereço da imagem de cada pessoa, ícone, capa e emoji.
    chosen: [HashMap<i64, String>; 5],
    /// Endereços das que são GIF.
    moving: HashSet<String>,
    /// O enfeite da foto de quem tem um.
    rings: HashMap<i64, RingItem>,
    /// Vazias enquanto não chegam.
    images: HashMap<String, Option<Rc<RgbaImage>>>,
    /// Já no tamanho da tela.
    ready: HashMap<(String, u32, u32), Image>,
    /// Muda quando a tela precisa desenhar as fotos de novo.
    version: i32,
}

impl Faces {
    fn image(&self, kind: Kind, id: i64) -> Option<(&String, &Rc<RgbaImage>)> {
        let address = self.chosen[kind as usize].get(&id)?;
        Some((address, self.images.get(address)?.as_ref()?))
    }

    pub fn has(&self, kind: Kind, id: i64) -> bool {
        self.image(kind, id).is_some()
    }

    fn cut(&mut self, kind: Kind, id: i64, width: f32, height: f32, radius: f32) -> Option<Image> {
        let side = |size: f32| (size.round() as u32).clamp(1, 1024);
        let (width, height) = (side(width), side(height));
        let (address, picture) = self.image(kind, id)?;
        let (key, picture) = ((address.clone(), width, height), picture.clone());
        if let Some(ready) = self.ready.get(&key) {
            return Some(ready.clone());
        }
        let image = match kind {
            Kind::Cover => art::photo_cover(&picture, width, height, radius),
            Kind::Emoji => art::sticker(&picture, width),
            Kind::Banner => art::photo_banner(&picture, width, height, radius),
            _ => art::photo(&picture, width, height, radius),
        };
        // shortcut: esvazia tudo quando enche; rever se houver centenas de fotos na mesma tela.
        if self.ready.len() > 400 {
            self.ready.clear();
        }
        self.ready.insert(key, image.clone());
        Some(image)
    }

    /// Endereço da foto ou da capa de alguém, se ela se mexe.
    pub fn moving(&self, kind: Kind, id: i64) -> Option<&String> {
        self.chosen[kind as usize].get(&id).filter(|address| self.moving.contains(*address))
    }

    pub fn portrait(&mut self, person: i32, size: f32) -> Image {
        self.cut(Kind::Person, person.into(), size, size, size / 2.0).unwrap_or_else(|| art::portrait(person, size, true))
    }

    pub fn badge(&mut self, space: i32, size: f32) -> Image {
        self.cut(Kind::Icon, space.into(), size, size, size * 0.3).unwrap_or_else(|| art::portrait(space + looks::SPACES, size, false))
    }

    pub fn cover(&mut self, space: i32, width: f32, height: f32, radius: f32) -> Image {
        self.cut(Kind::Cover, space.into(), width, height, radius)
            .unwrap_or_else(|| art::cover(space + looks::SPACES, width, height, radius, false))
    }
}

/// O que muda no perfil de alguém.
const PROFILE: [&str; 11] = ["banner", "look", "moving", "avatar", "display_name", "bio", "status_text", "mode", "entrance", "talk_from", "ask_from"];

/// Atualiza o perfil da pessoa em tudo o que já veio do servidor. `news` traz só o que mudou.
pub(super) fn wear(value: &mut Value, person: i64, news: &Value) {
    match value {
        Value::Array(rows) => rows.iter_mut().for_each(|row| wear(row, person, news)),
        Value::Object(row) => {
            let is = |field: &str| row.get(field).and_then(Value::as_i64) == Some(person);
            let (same, wrote) = (row.contains_key("username") && is("id"), is("author_id"));
            if same {
                for field in PROFILE {
                    if let Some(value) = news.get(field) {
                        row.insert(field.into(), value.clone());
                    }
                }
            }
            if wrote {
                for (field, from) in [("author_avatar", "avatar"), ("author_name", "display_name")] {
                    if let Some(value) = news.get(from) {
                        row.insert(field.into(), value.clone());
                    }
                }
            }
            row.values_mut().for_each(|inside| wear(inside, person, news));
        }
        _ => {}
    }
}

impl State {
    pub(super) fn wear(&mut self, person: i64, news: &Value) {
        let State { mine, detail, people, directs, main, aside, .. } = self;
        [mine, detail, people].into_iter().for_each(|value| wear(value, person, news));
        directs.iter_mut().chain(&mut main.messages).chain(&mut aside.messages).for_each(|value| wear(value, person, news));
    }

    /// `cards`: de quem o cartão está à vista. As capas são pesadas, e só essas são baixadas.
    fn chosen(&self, cards: &[i64]) -> ([HashMap<i64, String>; 5], HashSet<String>, HashMap<i64, RingItem>) {
        let (mut people, mut banners, mut moving) = (HashMap::new(), HashMap::new(), HashSet::new());
        let mut rings = HashMap::new();
        // Quem escreveu e já saiu só está na mensagem; as listas são mais novas.
        for message in self.main.messages.iter().chain(&self.aside.messages) {
            if let Some(avatar) = message["author_avatar"].as_str() {
                people.insert(int(message, "author_id"), avatar.to_owned());
            }
        }
        let circle = TIES.iter().flat_map(|tie| list(&self.people, tie));
        let talking = self.directs.iter().flat_map(|direct| list(direct, "members"));
        for person in circle.chain(talking).chain(list(&self.detail, "members")).chain([&self.mine]) {
            match person["avatar"].as_str() {
                Some(avatar) => people.insert(id(person), avatar.to_owned()),
                None => people.remove(&id(person)),
            };
            if !text(person, "look").is_empty() {
                let dress = view::dress(person);
                rings.insert(id(person), RingItem { code: dress.ring, tint: dress.tint });
            }
            if let Some(banner) = person["banner"].as_str().filter(|_| cards.contains(&id(person))) {
                banners.insert(id(person), banner.to_owned());
            }
            moving.extend(text(person, "moving").split(',').filter(|address| !address.is_empty()).map(str::to_owned));
        }
        let space = &self.detail["space"];
        let named = |rows: &[&Value], field: &str| -> HashMap<i64, String> {
            rows.iter().filter_map(|row| Some((id(row), row[field].as_str()?.to_owned()))).collect()
        };
        let icons = named(&self.spaces.iter().collect::<Vec<_>>(), "icon");
        let emojis = named(&list(&self.detail, "emojis").iter().collect::<Vec<_>>(), "image");
        ([people, icons, named(&[space], "cover"), emojis, banners], moving, rings)
    }
}

impl Mesinha {
    pub(super) fn bind_faces(&self, home: &Home) {
        let faces = self.faces.clone();
        home.on_portrait(move |person, size, _| faces.borrow_mut().portrait(person, size));
        let faces = self.faces.clone();
        home.on_badge(move |space, size, _| faces.borrow_mut().badge(space, size));
        let faces = self.faces.clone();
        home.on_cover(move |seed, width, height, radius, both, _| {
            if both { art::cover(seed, width, height, radius, true) } else { faces.borrow_mut().cover(seed, width, height, radius) }
        });
        let faces = self.faces.clone();
        home.on_sticker(move |emoji, size, _| faces.borrow_mut().cut(Kind::Emoji, emoji.into(), size, size, 0.0).unwrap_or_default());
        let faces = self.faces.clone();
        home.on_pictured(move |kind, id, _| {
            let kind = [Kind::Person, Kind::Icon, Kind::Cover, Kind::Banner][kind.clamp(0, 3) as usize];
            faces.borrow().has(kind, id.into())
        });
        let faces = self.faces.clone();
        home.on_banner(move |person, width, height, radius, _| faces.borrow_mut().cut(Kind::Banner, person.into(), width, height, radius).unwrap_or_default());
        let faces = self.faces.clone();
        home.on_lively(move |banner, person, _| faces.borrow().moving(if banner { Kind::Banner } else { Kind::Person }, person.into()).is_some());
        let faces = self.faces.clone();
        home.on_ring(move |person, _| faces.borrow().rings.get(&person.into()).cloned().unwrap_or_default());
    }

    /// Confere quem trocou de foto e busca as que faltam.
    pub(super) fn fetch_faces(&self) {
        let mut cards = Vec::new();
        self.home(|home| {
            match home.get_panel() {
                Panel::Person => cards.push(home.get_target().into()),
                Panel::Me | Panel::Outfit => cards.push(home.get_me().into()),
                _ => {}
            }
            if home.get_with_peer() {
                cards.push(home.get_peer().id.into());
            }
        });
        let missing: Vec<String> = {
            let (state, mut faces) = (self.state.borrow(), self.faces.borrow_mut());
            let (chosen, moving, rings) = state.chosen(&cards);
            if faces.chosen != chosen || faces.moving != moving || faces.rings != rings {
                faces.rings = rings;
                faces.chosen = chosen;
                faces.moving = moving;
                faces.version += 1;
            }
            let Faces { chosen, images, ready, .. } = &mut *faces;
            let used: HashSet<&String> = chosen.iter().flat_map(HashMap::values).collect();
            images.retain(|address, _| used.contains(address));
            ready.retain(|(address, ..), _| used.contains(address));
            let missing: Vec<String> = used.into_iter().filter(|address| !images.contains_key(*address)).cloned().collect();
            missing.iter().for_each(|address| drop(images.insert(address.clone(), None)));
            missing
        };
        self.show_faces();
        for address in missing {
            let (this, api) = (self.clone(), self.api.clone());
            self.spawn(async move {
                let path = format!("/api/images/{address}");
                let picture = this.run(async move {
                    let data = api.download(&path).await?;
                    heavy(move || files::pixels(&data)).await
                });
                // Sem a foto, fica a arte.
                let Ok(Some(picture)) = picture.await else { return };
                {
                    let mut faces = this.faces.borrow_mut();
                    let Some(place) = faces.images.get_mut(&address) else { return };
                    *place = Some(Rc::new(picture));
                    faces.version += 1;
                }
                this.show_faces();
            });
        }
    }

    fn show_faces(&self) {
        let version = self.faces.borrow().version;
        self.home(|home| home.set_faces(version));
        if let Some(over) = self.over.borrow().as_ref() {
            over.show_faces(version);
        }
    }

    /// Ao reconectar, tenta de novo as que não chegaram.
    pub(super) fn retry_faces(&self) {
        self.faces.borrow_mut().images.retain(|_, picture| picture.is_some());
    }

    fn image_path(&self, what: &str) -> String {
        match what {
            "avatar" | "banner" => format!("/api/me/{what}"),
            _ => self.space_path(&format!("/{what}")),
        }
    }

    /// `what`: avatar, icon, cover, ou `emoji:` ou `sticker:` e o nome.
    pub(super) fn pick_image(&self, what: &str) {
        let Some(app) = self.window.upgrade() else { return };
        let dialog = app.window().with_winit_window(|window| rfd::AsyncFileDialog::new().set_parent(window));
        let dialog = dialog.unwrap_or_else(rfd::AsyncFileDialog::new).set_title("Escolher imagem");
        let choice = dialog.add_filter("Imagens", &["png", "jpg", "jpeg", "gif", "webp"]).pick_file();
        let (this, what) = (self.clone(), what.to_owned());
        self.spawn(async move {
            if let Some(file) = choice.await {
                this.use_image(&what, file.path());
            }
        });
    }

    pub fn use_image(&self, what: &str, path: &Path) {
        // O emoji leva o nome junto: `emoji:gato`.
        let (method, address, kind) = match what.split_once(':') {
            Some((kind, name)) => {
                let mut pairs = vec![("name", name.to_owned())];
                if kind == "sticker" {
                    pairs.push((kind, "1".into()));
                }
                (Method::POST, self.space_path(&format!("/emojis?{}", query(&pairs))), kind)
            }
            None => (Method::PUT, self.image_path(what), what),
        };
        let (api, kind) = (self.api.clone(), kind.to_owned());
        let file = Attachment::open(path);
        let this = self.clone();
        let work = async move {
            let file = file?;
            let ready = heavy(move || file.read().and_then(|data| files::emblem(&data, &kind))).await??;
            api.upload(method, &address, ready).await
        };
        self.work(async move { this.run(work).await }, |this, reply| this.wore(&reply));
    }

    pub(super) fn drop_image(&self, what: &str) {
        self.act(Method::DELETE, self.image_path(what), Value::Null, |this, reply| this.wore(&reply));
    }

    /// A própria foto muda já com a resposta; o resto vem pelo aviso do servidor.
    fn wore(&self, reply: &Value) {
        let mut state = self.state.borrow_mut();
        let me = state.me;
        state.wear(me, reply);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_photo_replaces_the_old_one_everywhere() {
        let mut value = json!([{ "id": 2, "username": "ana", "avatar": "a" }, { "id": 2, "author_id": 3, "reactions": [] }, { "members": [{ "id": 3, "username": "leo" }] }]);
        wear(&mut value, 2, &json!({ "avatar": "b" }));
        wear(&mut value, 3, &json!({ "avatar": "c", "spaceId": 1 }));
        assert_eq!(value, json!([
            { "id": 2, "username": "ana", "avatar": "b" },
            { "id": 2, "author_id": 3, "author_avatar": "c", "reactions": [] },
            { "members": [{ "id": 3, "username": "leo", "avatar": "c" }] },
        ]));
    }
}
