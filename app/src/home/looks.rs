//! A aparência: tema, fundo da entrada, barra de título e o caminho de volta.

use slint::winit_030::winit::window::ResizeDirection;
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};

use super::*;
use crate::art;
use crate::glass;

/// Sem saber a velocidade da tela, e a maior que se acompanha.
const FRAMES: u32 = 500;
/// O que se vê pelo vidro é borrado: 60 vezes por segundo bastam, mesmo em uma tela mais rápida.
const FROST: Duration = Duration::from_millis(16);
/// Quadros entre uma pergunta e outra da velocidade da tela: a janela pode ir para outro monitor.
const ASK: u32 = 256;
/// Lugares lembrados pelas setas da barra de título.
const STEPS: usize = 50;
/// O primeiro servidor não sai com a mesma arte da primeira pessoa.
pub(super) const SPACES: i32 = 6;

/// Por onde a pessoa passou: conversa direta ou não, servidor e canal.
#[derive(Default)]
pub(super) struct Trail {
    places: Vec<(bool, i64, i64)>,
    at: usize,
    /// Para onde uma seta está levando: o que aparece no caminho não conta.
    going: Option<(bool, i64, i64)>,
}

impl Trail {
    pub fn pass(&mut self, place: (bool, i64, i64)) {
        if place.2 == 0 || self.places.get(self.at) == Some(&place) {
            self.going = self.going.filter(|going| *going != place);
            return;
        }
        if self.going.is_some() {
            return;
        }
        self.places.truncate(self.at + 1);
        self.places.push(place);
        if self.places.len() > STEPS {
            self.places.remove(0);
        }
        self.at = self.places.len() - 1;
    }

    pub fn has(&self, step: isize) -> bool {
        self.at.checked_add_signed(step).is_some_and(|at| at < self.places.len())
    }

    pub fn step(&mut self, step: isize) -> Option<(bool, i64, i64)> {
        if !self.has(step) {
            return None;
        }
        self.at = self.at.checked_add_signed(step)?;
        self.going = self.places.get(self.at).copied();
        self.going
    }
}

/// Para onde vai o tempo dos quadros da entrada, somado, em milésimos de segundo.
#[derive(Clone, Copy, Default)]
pub(super) struct Gauge {
    made: f32,
    waited: f32,
    shown: f32,
    count: f32,
}

/// O Windows pediu menos movimento.
pub(super) fn still() -> bool {
    let mut moves = 1i32;
    let asked = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut moves).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
    };
    asked.is_ok() && moves == 0
}

impl Mesinha {
    pub(super) fn bind_looks(&self, app: &AppWindow) {
        let home = app.global::<Home>();
        home.set_scale(app.window().scale_factor());
        home.set_version(env!("MESINHA_LABEL").into());
        home.set_scenes(ModelRc::new(art::SCENES.iter().map(|name| SharedString::from(*name)).collect::<VecModel<_>>()));
        self.bind_faces(&home);
        home.on_thumb(|scene, width, height, radius| art::thumb(scene, width, height, radius));
        home.on_card(|scene, shape, x, y, _| art::card(scene.max(0) as usize, &shape, (x, y)));
        home.on_stir(art::stir);
        home.on_ambience(art::ambience);
        home.on_pane(|shape, _| glass::pane(&shape));
        home.on_flow(|shape| glass::flow(&shape));
        let this = self.clone();
        home.on_freeze(move || this.freeze());
        home.on_tint(art::tint);
        home.on_spark(|width, height, strand, beat| art::spark(width, height, strand, beat).into());
        self.show_looks();
        self.show_tuning();
        self.bind_options(&home);

        let this = self.clone();
        home.on_pick_look(move |look| this.change_looks(|settings| settings.look = look));
        let this = self.clone();
        home.on_pick_scene(move |scene| this.change_looks(|settings| settings.scene = scene));
        let this = self.clone();
        home.on_toggle_overlay(move || this.change_looks(|settings| settings.no_overlay = !settings.no_overlay));
        let this = self.clone();
        home.on_walk(move |step| this.walk(step as isize));
        let this = self.clone();
        home.on_window(move |what| this.window_do(&what));
        self.paint_backdrop();
    }

    fn show_looks(&self) {
        let Some(app) = self.window.upgrade() else { return };
        let settings = self.settings.borrow();
        app.global::<crate::Theme>().set_look(settings.look);
        app.global::<Home>().set_scene(settings.scene);
        app.global::<Home>().set_overlay(!settings.no_overlay);
    }

    fn change_looks(&self, change: impl FnOnce(&mut Settings)) {
        {
            let mut settings = self.settings.borrow_mut();
            change(&mut settings);
            settings.save();
        }
        self.show_looks();
        self.draw_backdrop();
        self.ready_overlay();
    }

    /// Anima o fundo enquanto a entrada aparece, na velocidade da tela.
    pub(super) fn paint_backdrop(&self) {
        self.next_backdrop(Instant::now(), self.pace(), 1);
    }

    /// Tempo de um quadro no monitor em que a janela está.
    fn pace(&self) -> Duration {
        let rate = self.window.upgrade().and_then(|app| app.window().with_winit_window(|window| window.current_monitor()?.refresh_rate_millihertz()).flatten());
        Duration::from_secs_f32(1000.0 / rate.filter(|_| self.rush.get() != 2).unwrap_or(FRAMES * 1000).clamp(30_000, FRAMES * 1000) as f32)
    }

    /// `due` é a hora em que este quadro devia sair: o tempo gasto desenhando não atrasa os seguintes.
    fn next_backdrop(&self, due: Instant, pace: Duration, count: u32) {
        let Some(app) = self.window.upgrade() else { return };
        if !app.get_person().is_empty() {
            // Dentro do app ela não aparece: devolve a memória.
            app.set_backdrop(Image::default());
            art::rest();
            self.painter.take();
            self.backdrop.set(false);
            return;
        }
        self.backdrop.set(true);
        let (drawn, size) = (app.get_backdrop().size(), app.window().size());
        let resized = (drawn.width, drawn.height) != (size.width, size.height);
        let moving = self.rush.get() != 0 || self.awake.get() && !app.global::<Home>().get_still();
        let mut gauge = self.gauge.get();
        if let Some(at) = self.painting.take() {
            gauge.shown += at.elapsed().as_secs_f32() * 1000.0;
        }
        if moving && size.width > 1 && size.height > 1 && !app.window().is_minimized() {
            let mut painter = self.painter.borrow_mut();
            let painter = painter.get_or_insert_with(art::Painter::start);
            let (start, order) = (Instant::now(), self.backdrop_order(&app, pace));
            let ready = painter.take().filter(|ready| (ready.order.scene, ready.order.width, ready.order.height) == (order.scene, order.width, order.height));
            gauge.waited += start.elapsed().as_secs_f32() * 1000.0;
            match ready {
                Some(ready) => {
                    gauge.made += ready.spent;
                    gauge.count += 1.0;
                    self.show_drawing(&app, ready);
                }
                // O primeiro, ou a janela mudou de tamanho: este sai daqui mesmo.
                None => self.draw_backdrop(),
            }
            painter.ask(order);
            // Direto: a biblioteca só redesenha em passos de milésimos inteiros, que se desencontram da tela e perdem quadros.
            app.window().with_winit_window(|window| window.request_redraw());
        } else if resized {
            self.draw_backdrop();
        }
        self.gauge.set(gauge);
        // Parado, basta perceber se a janela mudou de tamanho.
        let pace = if count % ASK == 0 || self.rush.get() != 0 { self.pace() } else { pace };
        let step = if moving { pace } else { Duration::from_millis(100) };
        let (this, now) = (self.clone(), Instant::now());
        let next = (due + step).max(now);
        Timer::single_shot(next - now, move || this.next_backdrop(next, pace, count.wrapping_add(1)));
    }

    /// Conta os quadros que a janela de verdade põe na tela e fecha: `mesinha --fps`. O resultado fica na pasta temporária.
    pub fn measure(&self) {
        const ROUNDS: [(u32, i32, u32, u32); 6] = [(2, 0, 1200, 700), (2, 6, 1200, 700), (2, 5, 1200, 700), (2, 0, 1920, 1080), (2, 6, 1920, 1080), (1, 6, 1200, 700)];
        let this = self.clone();
        self.spawn(async move {
            let wait = async |time: Duration| drop(this.run(async move { Ok(tokio::time::sleep(time).await) }).await);
            let mut report = String::new();
            for (rush, scene, width, height) in ROUNDS {
                this.rush.set(rush);
                // Só na memória: a escolha da pessoa não muda.
                this.settings.borrow_mut().scene = scene;
                if let Some(app) = this.window.upgrade() {
                    app.window().set_size(slint::PhysicalSize::new(width, height));
                }
                wait(Duration::from_secs(2)).await;
                let (start, before) = (Instant::now(), this.drawn.get());
                this.gauge.set(Gauge::default());
                wait(Duration::from_secs(3)).await;
                let rate = this.drawn.get().wrapping_sub(before) as f32 / start.elapsed().as_secs_f32();
                let Gauge { made, waited, shown, count } = this.gauge.get();
                let count = count.max(1.0);
                // Só o desenho das telas, sem entregar ao Windows: o resto de `shown` é ele.
                let drawn = (0..10).filter_map(|_| {
                    let start = Instant::now();
                    this.window.upgrade()?.window().take_snapshot().ok()?;
                    Some(start.elapsed().as_secs_f32() * 1000.0)
                }).fold(f32::MAX, f32::min);
                let size = this.window.upgrade().map(|app| app.window().size()).unwrap_or_default();
                let way = if rush == 1 { format!("no ritmo da tela, {:.0} Hz", 1.0 / this.pace().as_secs_f32()) } else { "sem limite".into() };
                report += &format!("{}, {}x{}, {way}: {rate:.0} fps. Calcular {:.1} ms, esperar {:.1} ms, mostrar {:.1} ms, desenhar {drawn:.1} ms\n", art::SCENES[scene as usize], size.width, size.height, made / count, waited / count, shown / count);
            }
            report += &format!("{} linhas de execução\n", rayon::current_num_threads());
            let _ = std::fs::write(std::env::temp_dir().join("mesinha-fps.txt"), report);
            let _ = slint::quit_event_loop();
        });
    }

    pub(super) fn show_backdrop(&self) {
        if !self.backdrop.get() {
            self.paint_backdrop();
        }
    }

    /// O quadro que vai aparecer daqui a `ahead`.
    fn backdrop_order(&self, app: &AppWindow, ahead: Duration) -> art::Order {
        let size = app.window().size();
        let drawn = app.get_backdrop().size();
        let resized = (drawn.width, drawn.height) != (size.width, size.height);
        let frost = resized || self.frosted.get().is_none_or(|at| at.elapsed() >= FROST);
        if frost {
            self.frosted.set(Some(Instant::now()));
        }
        art::Order {
            scene: self.settings.borrow().scene.max(0) as usize,
            width: size.width,
            height: size.height,
            scale: app.window().scale_factor(),
            time: 20.0 + (self.opened.elapsed() + ahead).as_secs_f32(),
            frost,
        }
    }

    fn show_drawing(&self, app: &AppWindow, drawing: art::Drawing) {
        app.set_backdrop(Image::from_rgb8(drawing.frame));
        if let Some(frost) = drawing.frost {
            glass::freeze(frost);
            let home = app.global::<Home>();
            home.set_frost(home.get_frost().wrapping_add(1));
        }
    }

    fn draw_backdrop(&self) {
        let Some(app) = self.window.upgrade().filter(|app| app.get_person().is_empty()) else { return };
        let size = app.window().size();
        if size.width < 2 || size.height < 2 || app.window().is_minimized() {
            return;
        }
        let order = art::Order { frost: true, ..self.backdrop_order(&app, Duration::ZERO) };
        self.show_drawing(&app, art::paint(order));
    }

    /// Guarda, borrado, o que está na tela agora: é o que o próximo painel de vidro mostra atrás.
    pub(super) fn freeze(&self) {
        let Some(app) = self.window.upgrade() else { return };
        let home = app.global::<Home>();
        if !home.get_glass() {
            return;
        }
        // Se a tela não puder ser copiada, fica o vidro de antes.
        if let Ok(picture) = app.window().take_snapshot() {
            glass::freeze(glass::Frost::of(&picture));
            home.set_frost(home.get_frost().wrapping_add(1));
        }
    }

    /// Volta ou avança pelos lugares visitados.
    fn walk(&self, step: isize) {
        let Some((direct, space, channel)) = self.state.borrow_mut().trail.step(step) else { return };
        self.close_panel();
        self.go_to(direct, space, channel);
        self.paint();
    }

    /// O que a barra de título do Windows faria.
    fn window_do(&self, what: &str) {
        let Some(app) = self.window.upgrade() else { return };
        let window = app.window();
        let edge = match what {
            "minimize" => return window.set_minimized(true),
            "maximize" => return window.set_maximized(!window.is_maximized()),
            "close" => return window.dispatch_event(slint::platform::WindowEvent::CloseRequested),
            "move" => {
                window.with_winit_window(|window| drop(window.drag_window()));
                return;
            }
            "n" => ResizeDirection::North,
            "s" => ResizeDirection::South,
            "e" => ResizeDirection::East,
            "w" => ResizeDirection::West,
            "ne" => ResizeDirection::NorthEast,
            "nw" => ResizeDirection::NorthWest,
            "se" => ResizeDirection::SouthEast,
            "sw" => ResizeDirection::SouthWest,
            _ => return,
        };
        window.with_winit_window(|window| drop(window.drag_resize_window(edge)));
    }

    pub(super) fn resized(&self) {
        let Some(app) = self.window.upgrade() else { return };
        app.global::<Home>().set_maximized(app.window().is_maximized());
        app.global::<Home>().set_scale(app.window().scale_factor());
        self.show_wall();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrows_walk_back_and_a_new_place_forgets_the_way_forward() {
        let mut trail = Trail::default();
        let place = |channel: i64| (false, 1, channel);
        [1, 1, 0, 2, 3].into_iter().for_each(|channel| trail.pass(place(channel)));
        assert!(trail.has(-1) && !trail.has(1));
        assert_eq!(trail.step(-1), Some(place(2)));
        // No caminho, a tela passa por outro canal: não conta.
        trail.pass(place(9));
        trail.pass(place(2));
        assert_eq!(trail.step(1), Some(place(3)));
        trail.pass(place(3));
        assert_eq!((trail.step(-1), trail.going), (Some(place(2)), Some(place(2))));
        trail.pass(place(2));
        trail.pass(place(7));
        assert!(!trail.has(1));
        assert_eq!(trail.step(-1), Some(place(2)));
    }
}
