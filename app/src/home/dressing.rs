//! Personalização: o cartão e o nome de cada um, e o fundo do app, que só a própria pessoa vê.

use image::RgbaImage;

use super::*;
use crate::settings::wallpaper;
use crate::trims::{FONTS, TONES, TRIMS};
use crate::art;

/// Espera o tamanho da janela assentar antes de refazer o fundo.
const SETTLE: Duration = Duration::from_millis(180);
/// Fundo guardado: maior que isto só ocuparia memória.
const LARGEST: (u32, u32) = (2560, 1440);

/// O que está pintado de fundo e a imagem de onde ele sai.
#[derive(Default)]
pub(super) struct Wall {
    source: Option<Rc<RgbaImage>>,
    painted: (i32, i32, bool, u32, u32),
    turn: u64,
}

impl Mesinha {
    pub(super) fn bind_dressing(&self, home: &Home) {
        let names = |rows: &mut dyn Iterator<Item = &'static str>| ModelRc::new(rows.map(SharedString::from).collect::<VecModel<_>>());
        home.set_fonts(names(&mut FONTS.iter().map(|(label, _)| *label)));
        home.set_trims(names(&mut TRIMS.iter().copied()));
        home.set_plates(names(&mut ["Nenhuma"].into_iter().chain(art::SCENES)));
        home.set_walls(names(&mut ["Nenhum"].into_iter().chain(art::SCENES).chain(["Sua imagem"])));
        home.set_tones(ModelRc::new(TONES.iter().map(|hex| view::color(hex)).collect::<VecModel<_>>()));
        let this = self.clone();
        home.on_wear(move |part, value| this.wear_part(&part, value));
        let this = self.clone();
        home.on_pick_wall(move |index| this.pick_wall(index));
        let this = self.clone();
        home.on_dim_wall(move |value| {
            {
                let mut settings = this.settings.borrow_mut();
                settings.dim = value.clamp(0, 90);
                settings.save();
            }
            this.show_wall();
        });
        let this = self.clone();
        home.on_choose_wall(move || this.choose_wall());
        let this = self.clone();
        home.on_say_to(move |person, body| this.say_to(person.into(), &body));
    }

    /// Muda uma parte do visual. Nas cores, 0 é a de sempre.
    fn wear_part(&self, part: &str, value: i32) {
        let mut look: Value = {
            let state = self.state.borrow();
            serde_json::from_str(text(&state.mine, "look")).unwrap_or_else(|_| json!({}))
        };
        look[part] = if ["top", "bottom", "ink"].contains(&part) {
            (value as usize).checked_sub(1).and_then(|index| TONES.get(index)).copied().unwrap_or_default().into()
        } else {
            value.into()
        };
        self.change_me(json!({ "look": look }), false);
    }

    /// Posição de cada escolha da própria pessoa, para os ajustes.
    pub(super) fn show_look(&self, home: &Home, mine: &Value) {
        let look: Value = serde_json::from_str(text(mine, "look")).unwrap_or_default();
        let tone = |part: &str| look[part].as_str().and_then(|hex| TONES.iter().position(|tone| *tone == hex)).map_or(0, |index| index as i32 + 1);
        let pick = |part: &str| look[part].as_i64().unwrap_or(0) as i32;
        home.set_look(LookItem {
            top: tone("top"),
            bottom: tone("bottom"),
            ink: tone("ink"),
            font: pick("font"),
            glow: pick("glow") == 1,
            frame: pick("frame"),
            ring: pick("ring"),
            plate: pick("plate"),
        });
        home.set_my_card(view::card(mine, &Value::Null, true));
    }

    /// Recado mandado direto do cartão.
    fn say_to(&self, person: i64, body: &str) {
        let body = body.trim().to_owned();
        if body.is_empty() {
            return;
        }
        self.act(Method::POST, "/api/direct".into(), json!({ "userIds": [person] }), move |this, reply| {
            let direct = id(&reply);
            let path = format!("/api/channels/{}/messages", int(&reply, "channelId"));
            this.act(Method::POST, path, json!({ "body": body, "nonce": new_nonce() }), move |this, _| {
                this.close_panel();
                this.open_direct(direct);
            });
        });
    }

    // Fundo do app

    fn own_wall(&self) -> i32 {
        art::SCENES.len() as i32 + 1
    }

    fn pick_wall(&self, index: i32) {
        // Sem imagem guardada, escolher "Sua imagem" pede uma.
        if index == self.own_wall() && !wallpaper().is_some_and(|file| file.exists()) {
            return self.choose_wall();
        }
        {
            let mut settings = self.settings.borrow_mut();
            settings.wall = index.clamp(0, self.own_wall());
            settings.save();
        }
        self.wall.borrow_mut().source = None;
        self.show_wall();
    }

    fn choose_wall(&self) {
        let Some(app) = self.window.upgrade() else { return };
        let dialog = app.window().with_winit_window(|window| rfd::AsyncFileDialog::new().set_parent(window));
        let dialog = dialog.unwrap_or_else(rfd::AsyncFileDialog::new).set_title("Escolher o fundo");
        let choice = dialog.add_filter("Imagens", &["png", "jpg", "jpeg", "gif", "webp"]).pick_file();
        let this = self.clone();
        self.spawn(async move {
            if let Some(file) = choice.await {
                this.use_wall(file.path());
            }
        });
    }

    /// Guarda uma cópia: apagar ou mover a original não tira o fundo.
    pub fn use_wall(&self, path: &Path) {
        let (this, file) = (self.clone(), Attachment::open(path));
        self.spawn(async move {
            let kept = heavy(move || {
                let data = files::backdrop(&file?.read()?, LARGEST).ok_or("Não foi possível abrir essa imagem. Escolha outra.")?;
                let place = wallpaper().ok_or("O Windows não informou onde guardar o fundo.")?;
                let _ = place.parent().map(std::fs::create_dir_all);
                std::fs::write(place, data).map_err(|_| "Não foi possível guardar o fundo. Veja se há espaço no disco.".to_owned())
            });
            match this.run(async move { kept.await? }).await {
                Ok(()) => this.pick_wall(this.own_wall()),
                Err(message) => this.tell(&message),
            }
        });
    }

    /// Refaz o fundo se algo dele mudou. Chamadas seguidas viram uma só.
    pub(super) fn show_wall(&self) {
        let turn = {
            let mut wall = self.wall.borrow_mut();
            wall.turn += 1;
            wall.turn
        };
        let this = self.clone();
        Timer::single_shot(SETTLE, move || {
            if this.wall.borrow().turn == turn {
                this.paint_wall(turn);
            }
        });
    }

    fn paint_wall(&self, turn: u64) {
        let Some(app) = self.window.upgrade() else { return };
        let size = app.window().size();
        let (kind, dim, soft) = {
            let settings = self.settings.borrow();
            (settings.wall, settings.dim, settings.has("soft-wall"))
        };
        let home = app.global::<Home>();
        home.set_wall(kind);
        home.set_wall_dim(dim);
        home.set_wall_soft(soft);
        if kind == 0 {
            app.global::<crate::Theme>().set_pictured(false);
            home.set_wallpaper(Image::default());
            *self.wall.borrow_mut() = Wall { turn, ..Wall::default() };
            return;
        }
        let wanted = (kind, dim, soft, size.width, size.height);
        if size.width < 2 || size.height < 2 || (self.wall.borrow().painted == wanted && self.wall.borrow().source.is_some()) {
            return;
        }
        let own = kind == self.own_wall();
        let ready = self.wall.borrow().source.clone();
        let this = self.clone();
        self.spawn(async move {
            let source = match ready {
                Some(source) => source,
                None => {
                    let opened = heavy(move || {
                        if own {
                            return files::pixels(&std::fs::read(wallpaper()?).ok()?);
                        }
                        let picture = art::still(kind as usize - 1, 1280, 720, 14.0);
                        Some(image::DynamicImage::from(image::RgbImage::from_raw(1280, 720, picture.as_bytes().to_vec())?).into_rgba8())
                    });
                    let Ok(Some(source)) = this.run(async move { opened.await }).await else {
                        return this.tell("Não foi possível abrir o fundo guardado. Escolha outro em Aparência.");
                    };
                    Rc::new(source)
                }
            };
            // Escolheu outro enquanto este abria.
            if this.wall.borrow().turn != turn {
                return;
            }
            let picture = art::wallpaper(&source, size.width, size.height, dim, soft);
            *this.wall.borrow_mut() = Wall { source: Some(source), painted: wanted, turn };
            if let Some(app) = this.window.upgrade() {
                app.global::<Home>().set_wallpaper(picture);
                app.global::<crate::Theme>().set_pictured(true);
            }
        });
    }
}
