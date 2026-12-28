use std::cell::RefCell;
use std::fs::{File, create_dir_all};
use std::rc::Rc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, WindowAdapter, WindowEvent, set_platform};
use slint::{ComponentHandle, PhysicalSize, PlatformError, Rgb8Pixel, SharedString};

use crate::{AppWindow, Theme};

/// Janela sem monitor: desenha na memória.
struct Headless(Rc<MinimalSoftwareWindow>, Instant);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.1.elapsed()
    }
}

fn press(app: &AppWindow, text: impl Into<SharedString>) {
    let text = text.into();
    app.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window().dispatch_event(WindowEvent::KeyReleased { text });
}

fn write(app: &AppWindow, text: &str) {
    text.chars().for_each(|letter| press(app, letter));
}

/// Salva a tela em `target/telas`, que o GitHub guarda para conferência.
fn photo(window: &MinimalSoftwareWindow, name: &str, width: u32, height: u32) {
    window.set_size(PhysicalSize::new(width, height));
    let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
    // O primeiro desenho começa as trocas de cor (120 ms); a foto vale depois delas.
    for wait in [0, 200] {
        sleep(Duration::from_millis(wait));
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        assert!(window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, width as usize);
        }));
    }
    assert!(pixels.iter().any(|pixel| *pixel != pixels[0]), "a tela {name} saiu vazia");

    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/telas");
    create_dir_all(folder).unwrap();
    let mut encoder = png::Encoder::new(File::create(format!("{folder}/{name}.png")).unwrap(), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let bytes: Vec<u8> = pixels.iter().flat_map(|pixel| [pixel.r, pixel.g, pixel.b]).collect();
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
}

/// Um teste só: a janela pertence à linha de execução que a criou.
#[test]
fn entrance_works_with_the_keyboard() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    set_platform(Box::new(Headless(window.clone(), Instant::now()))).unwrap();
    let app = AppWindow::new().unwrap();
    app.show().unwrap();
    app.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    app.global::<Theme>().set_light(false);
    photo(&window, "entrar", 1100, 720);

    let entered = Rc::new(RefCell::new(Vec::new()));
    let seen = entered.clone();
    app.on_enter(move |username, password| seen.borrow_mut().push((username.to_string(), password.to_string())));
    write(&app, "dona");
    press(&app, Key::Tab);
    write(&app, "senha longa");
    press(&app, Key::Return);
    assert_eq!(*entered.borrow(), [("dona".to_owned(), "senha longa".to_owned())]);

    // Enquanto espera a resposta, Enter não repete o pedido.
    app.set_busy(true);
    press(&app, Key::Return);
    assert_eq!(entered.borrow().len(), 1);
    app.set_busy(false);

    app.set_error("Usuário ou senha incorretos.".into());
    photo(&window, "entrar-erro", 1100, 720);
    app.set_error("".into());

    app.set_creating(true);
    let created = Rc::new(RefCell::new(None));
    let seen = created.clone();
    app.on_create(move |username, name, password, invite| *seen.borrow_mut() = Some([username, name, password, invite].map(|field| field.to_string())));
    photo(&window, "criar-conta", 1100, 720);
    photo(&window, "criar-conta-estreita", 420, 720);
    app.global::<Theme>().set_light(true);
    photo(&window, "criar-conta-clara", 1100, 720);
    press(&app, Key::Tab);
    write(&app, "convite");
    press(&app, Key::Return);
    assert_eq!(created.borrow().as_ref().unwrap(), &["dona", "", "senha longa", "convite"]);

    app.set_person("Dona da casa".into());
    photo(&window, "dentro", 1100, 720);
}
