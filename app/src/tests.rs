use std::fs::{File, create_dir_all};
use std::net::TcpListener;
use std::process::{Child, Command};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use reqwest::Method;
use serde_json::{Value, json};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{EventLoopProxy, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent, set_platform};
use slint::{ComponentHandle, EventLoopError, Global, LogicalPosition, Model, PhysicalSize, PlatformError, Rgb8Pixel, SharedString, VecModel};
use tokio::runtime::Runtime;

use crate::api::Api;
use crate::home::Varanda;
use crate::{AppWindow, Home, Panel, Theme, view};

type Task = Box<dyn FnOnce() + Send>;

/// Fila do que outras linhas de execução pedem para a janela.
#[derive(Clone, Default)]
struct Queue(Arc<Mutex<Vec<Task>>>);

impl EventLoopProxy for Queue {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }
    fn invoke_from_event_loop(&self, task: Task) -> Result<(), EventLoopError> {
        self.0.lock().unwrap().push(task);
        Ok(())
    }
}

/// Janela sem monitor: desenha na memória.
struct Headless(Rc<MinimalSoftwareWindow>, Instant, Queue);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.1.elapsed()
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(self.2.clone()))
    }
}

struct Screen {
    app: AppWindow,
    window: Rc<MinimalSoftwareWindow>,
    queue: Queue,
}

impl Screen {
    fn home(&self) -> Home<'_> {
        Home::get(&self.app)
    }

    /// Uma volta do que o Windows faria: pedidos, animações e desenho.
    fn turn(&self) {
        let tasks: Vec<Task> = self.queue.0.lock().unwrap().drain(..).collect();
        tasks.into_iter().for_each(|task| task());
        slint::platform::update_timers_and_animations();
    }

    fn until(&self, what: &str, done: impl Fn(&Home) -> bool) {
        let start = Instant::now();
        while !done(&self.home()) {
            let (entrance, panel) = (self.app.get_error(), self.home().get_error());
            assert!(start.elapsed() < Duration::from_secs(15), "não aconteceu: {what} ({entrance}{panel})");
            self.turn();
            sleep(Duration::from_millis(5));
        }
        // Deixa a tela se ajeitar depois da mudança.
        (0..3).for_each(|_| self.turn());
    }

    fn press(&self, text: impl Into<SharedString>) {
        let text = text.into();
        self.app.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        self.app.window().dispatch_event(WindowEvent::KeyReleased { text });
        self.turn();
    }

    fn write(&self, text: &str) {
        text.chars().for_each(|letter| self.press(letter));
    }

    fn point(&self, x: f32, y: f32) {
        self.app.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
        self.turn();
    }

    fn click(&self, x: f32, y: f32) {
        self.point(x, y);
        let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
        self.app.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        self.app.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        self.turn();
    }

    /// Salva a tela em `target/telas`, que o GitHub guarda para conferência.
    fn photo(&self, name: &str, width: u32, height: u32) {
        self.window.set_size(PhysicalSize::new(width, height));
        let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
        // O primeiro desenho começa as trocas de cor (120 ms); a foto vale depois delas.
        for wait in [0, 200, 20] {
            sleep(Duration::from_millis(wait));
            self.turn();
            self.window.request_redraw();
            assert!(self.window.draw_if_needed(|renderer| {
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
}

/// O servidor de verdade, com o banco na memória, só durante o teste.
struct Server(Child, String);

impl Server {
    fn start() -> Self {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let file = format!("{}/../target/release/varanda-servidor{}", env!("CARGO_MANIFEST_DIR"), std::env::consts::EXE_SUFFIX);
        let child = Command::new(&file).env("PORT", port.to_string()).env("ORIGIN", &base).spawn();
        Server(child.expect("compile antes o servidor: cargo build --release -p varanda-servidor"), base)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

/// Uma amiga, que fala direto com o servidor.
struct Friend<'a>(Api, &'a Runtime);

impl Friend<'_> {
    fn ask(&self, method: Method, path: &str, body: Value) -> Value {
        self.1.block_on(self.0.call(method, path, body)).unwrap_or_else(|error| panic!("{path}: {error}"))
    }

    fn say(&self, channel: i32, body: &str) {
        self.ask(Method::POST, &format!("/api/channels/{channel}/messages"), json!({ "body": body }));
    }
}

fn last_message(home: &Home) -> String {
    let messages = home.get_messages();
    messages.row_count().checked_sub(1).and_then(|last| messages.row_data(last)).map(|message| message.body.into()).unwrap_or_default()
}

fn channel(home: &Home, name: &str) -> Option<crate::ChannelItem> {
    home.get_channels().iter().find(|item| item.name == name)
}

/// Um teste só: a janela pertence à linha de execução que a criou.
#[test]
fn two_friends_use_the_app_from_sign_up_to_roles() {
    let tasks = Runtime::new().unwrap();
    let mut server = Server::start();
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let queue = Queue::default();
    set_platform(Box::new(Headless(window.clone(), Instant::now(), queue.clone()))).unwrap();
    let app = AppWindow::new().unwrap();
    app.show().unwrap();
    app.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    app.global::<Theme>().set_light(false);
    Varanda::connect(&app, Api::new(&server.1).unwrap(), tasks.handle().clone());
    let screen = Screen { app, window, queue };
    let app = &screen.app;
    // O servidor leva um instante para abrir.
    let probe = Friend(Api::new(&server.1).unwrap(), &tasks);
    while tasks.block_on(probe.0.call(Method::GET, "/api/health", Value::Null)).is_err() {
        sleep(Duration::from_millis(50));
    }

    // Entrada, só com o teclado.
    screen.photo("entrar", 1100, 720);
    screen.write("dona");
    screen.press(Key::Tab);
    screen.write("senha longa");
    screen.press(Key::Return);
    screen.until("recusar quem não tem conta", |_| app.get_error() != "");
    screen.photo("entrar-erro", 1100, 720);
    app.set_creating(true);
    screen.turn();
    assert_eq!(app.get_error(), "");
    screen.photo("criar-conta", 1100, 720);
    screen.photo("criar-conta-estreita", 420, 720);
    app.global::<Theme>().set_light(true);
    screen.photo("criar-conta-clara", 1100, 720);
    app.global::<Theme>().set_light(false);
    // O foco está na senha; Tab leva ao convite, que a primeira conta dispensa.
    screen.press(Key::Tab);
    screen.press(Key::Return);
    screen.until("criar a primeira conta", |home| app.get_person() == "dona" && home.get_loaded());
    screen.photo("sem-servidor", 1100, 720);

    // Primeiro servidor.
    screen.home().invoke_open_panel(Panel::NewSpace, 0);
    screen.turn();
    screen.write("Quintal da Rua");
    screen.photo("criar-servidor", 1100, 720);
    screen.press(Key::Return);
    screen.until("abrir o servidor criado", |home| home.get_channel_name() == "geral" && home.get_loaded());
    assert_eq!((screen.home().get_panel(), screen.home().get_owner()), (Panel::None, true));
    screen.photo("canal-vazio", 1100, 720);

    // Escrever, editar pelo teclado e desistir de uma edição.
    screen.write("Chegou quem faltva?");
    screen.press(Key::Return);
    screen.until("enviar", |home| home.get_messages().iter().any(|message| message.id > 0 && message.state == 0));
    assert_eq!(screen.home().get_draft(), "");
    screen.write("rascunho");
    screen.home().invoke_edit_last();
    screen.turn();
    assert_eq!(screen.home().get_draft(), "Chegou quem faltva?");
    screen.write("!");
    assert_eq!(screen.home().get_draft(), "Chegou quem faltva?!");
    screen.press(Key::Escape);
    assert_eq!(screen.home().get_draft(), "rascunho");
    screen.home().set_draft("".into());
    screen.turn();
    screen.press(Key::UpArrow);
    screen.home().set_draft("Chegou quem faltava?".into());
    screen.press(Key::Return);
    screen.until("editar", |home| home.get_messages().row_data(0).is_some_and(|message| message.edited) && home.get_editing() == 0);
    assert_eq!(last_message(&screen.home()), "Chegou quem faltava?");

    // Convite, e a amiga entra por ele.
    screen.home().invoke_open_panel(Panel::Invite, 0);
    screen.home().invoke_create_invite(2, 0);
    screen.until("criar o convite", |home| home.get_invite_code() != "");
    screen.photo("convidar", 1100, 720);
    let invite = screen.home().get_invite_code().to_string();
    screen.press(Key::Escape);
    assert_eq!(screen.home().get_panel(), Panel::None);
    let ana = Friend(Api::new(&server.1).unwrap(), &tasks);
    ana.ask(Method::POST, "/api/register", json!({ "username": "ana", "displayName": "Ana Clara", "password": "senha longa", "invite": invite }));
    screen.until("ver a amiga entrar", |home| home.get_members().row_count() == 2);

    // Conversa ao vivo, com quebra de linha e texto comprido.
    let geral = screen.home().get_channel();
    ana.ask(Method::POST, &format!("/api/channels/{geral}/typing"), json!({}));
    screen.until("ver que ela digita", |home| home.get_typing() == "Ana Clara está digitando…");
    ana.say(geral, "Cheguei! Trouxe a lista:\n- pão\n- queijo\n- café");
    ana.say(geral, &"Quem quiser vir no sábado avisa aqui, que eu separo as cadeiras e vejo quem consegue trazer gelo. ".repeat(3));
    screen.until("receber a mensagem dela", |home| last_message(home).starts_with("Quem quiser") && home.get_typing() == "");
    let grouped: Vec<bool> = screen.home().get_messages().iter().map(|message| message.grouped).collect();
    assert_eq!(grouped, [false, false, true]);
    screen.home().set_draft("Eu levo o gelo".into());
    screen.photo("conversa", 1100, 720);
    // Ferramentas da mensagem com o mouse em cima, e a lista de servidores aberta.
    screen.point(500.0, 340.0);
    screen.photo("mensagem-mouse", 1100, 720);
    screen.click(128.0, 30.0);
    screen.photo("lista-servidores", 1100, 720);
    screen.click(128.0, 30.0);
    screen.photo("conversa-estreita", 720, 660);
    screen.click(690.0, 30.0);
    screen.photo("membros-estreita", 720, 660);
    screen.click(690.0, 30.0);
    app.global::<Theme>().set_light(true);
    screen.photo("conversa-clara", 1100, 720);
    app.global::<Theme>().set_light(false);

    // Outros canais: rascunho por canal e aviso de mensagem nova.
    screen.home().invoke_create_channel("Jogos".into(), 3, 0);
    screen.until("criar a categoria", |home| channel(home, "Jogos").is_some());
    screen.home().invoke_create_channel("cartas".into(), 0, 1);
    screen.until("criar o canal", |home| channel(home, "cartas").is_some());
    let cartas = channel(&screen.home(), "cartas").unwrap().id;
    screen.home().invoke_open_channel(cartas);
    screen.until("abrir o canal novo", |home| home.get_channel() == cartas && home.get_loaded());
    assert_eq!(screen.home().get_draft(), "");
    ana.say(geral, "Alguém viu o baralho?");
    screen.until("avisar de mensagem nova", |home| channel(home, "geral").unwrap().unread);
    screen.photo("canais", 1100, 720);
    screen.home().invoke_open_channel(geral);
    screen.until("voltar e ler", |home| last_message(home) == "Alguém viu o baralho?" && !channel(home, "geral").unwrap().unread);
    assert_eq!(screen.home().get_draft(), "Eu levo o gelo");

    // Histórico longo: a segunda página entra em cima.
    (1..=60).for_each(|number| ana.say(geral, &format!("Rodada {number}")));
    screen.until("receber tudo ao vivo", |home| last_message(home) == "Rodada 60");
    screen.home().invoke_open_channel(cartas);
    screen.home().invoke_open_channel(geral);
    screen.until("abrir a última página", |home| home.get_messages().row_count() == 50 && home.get_more());
    screen.photo("historico", 1100, 720);
    assert!(screen.home().get_at_end());
    screen.home().invoke_older();
    screen.until("carregar as anteriores", |home| home.get_messages().row_count() == 64 && !home.get_more());

    // Cargos: criar, dar cor e permissão, entregar à amiga.
    screen.home().invoke_open_panel(Panel::Roles, 0);
    screen.home().invoke_create_role();
    screen.until("criar o cargo", |home| home.get_role_names().row_count() == 2 && !home.get_role_everyone());
    screen.home().invoke_pick_color(2);
    screen.home().invoke_toggle_perm(5);
    screen.home().invoke_save_role("Anfitriã".into());
    screen.until("salvar o cargo", |home| home.get_role_names().row_data(0).unwrap() == "Anfitriã");
    let person = screen.home().get_role_members().iter().position(|member| member.label == "Ana Clara").unwrap();
    screen.home().invoke_toggle_member(person as i32);
    screen.until("dar o cargo", |home| home.get_members().iter().any(|member| member.name == "Ana Clara" && member.colored));
    screen.photo("cargos", 1100, 1000);
    screen.photo("cargos-baixa", 1100, 660);
    screen.home().invoke_ask("role".into(), 0);
    screen.photo("confirmar", 1100, 720);
    screen.home().invoke_close_panel();

    // Canal privado: some para a amiga.
    screen.home().invoke_open_panel(Panel::NewChannel, 0);
    screen.photo("criar-canal", 1100, 720);
    screen.home().invoke_close_panel();
    screen.home().invoke_open_panel(Panel::Channel, cartas);
    screen.turn();
    assert_eq!(screen.home().get_rule_targets().row_data(screen.home().get_rule_target() as usize).unwrap(), "Todos");
    screen.home().invoke_set_rule(0, 2);
    screen.until("negar o canal", |home| home.get_rules().row_data(0).is_some_and(|rule| rule.value == 2));
    screen.photo("canal-ajustes", 1100, 1000);
    let seen = ana.ask(Method::GET, "/api/spaces/1", Value::Null);
    assert!(!seen["channels"].as_array().unwrap().iter().any(|channel| channel["name"] == "cartas"));

    // Outra pessoa apaga o canal: o painel dele fecha sozinho.
    screen.home().invoke_close_panel();
    screen.home().invoke_open_panel(Panel::Space, 0);
    screen.photo("servidor-ajustes", 1100, 720);
    screen.home().invoke_ask("transfer".into(), 1);
    screen.home().invoke_confirm();
    screen.until("transferir", |home| !home.get_owner() && home.get_panel() == Panel::None);
    assert!(!screen.home().get_may_channels());
    screen.home().invoke_ask("leave".into(), 0);
    screen.home().invoke_confirm();
    screen.until("sair do servidor", |home| home.get_spaces().row_count() == 0 && home.get_loaded() && !home.get_space_ready());

    // A sessão acaba em outro lugar: volta para a entrada com o motivo.
    let other = Friend(Api::new(&server.1).unwrap(), &tasks);
    other.ask(Method::POST, "/api/login", json!({ "username": "dona", "password": "senha longa" }));
    other.ask(Method::POST, "/api/me/password", json!({ "current": "senha longa", "password": "outra senha" }));
    screen.until("voltar para a entrada", |_| app.get_person() == "");
    assert_eq!(app.get_error(), "Sua sessão terminou. Entre de novo.");

    // O servidor cai: o que foi escrito fica na tela, com como tentar de novo.
    app.invoke_enter("dona".into(), "outra senha".into());
    screen.until("entrar com a senha nova", |home| app.get_person() == "dona" && home.get_loaded());
    screen.home().invoke_create_space("Casa".into());
    screen.until("abrir o outro servidor", |home| home.get_channel_name() == "geral" && home.get_loaded());
    server.0.kill().unwrap();
    screen.until("perceber a queda", |home| !home.get_connected());
    screen.write("Alguém aí?");
    screen.press(Key::Return);
    screen.until("mostrar que não foi", |home| home.get_messages().row_data(0).is_some_and(|message| message.state == 2));
    screen.photo("sem-conexao", 1100, 720);
}

#[test]
fn lists_change_only_where_needed() {
    for (before, after) in [("abc", "abc"), ("abc", "xabc"), ("abc", "abcx"), ("abcd", "ad"), ("abc", "axc"), ("", "ab"), ("ab", ""), ("abab", "ab")] {
        let model = VecModel::from(before.chars().collect::<Vec<_>>());
        view::sync(&model, after.chars().collect());
        assert_eq!(model.iter().collect::<String>(), after);
    }
}

#[test]
fn tiles_repeat_for_the_same_space_and_turn_inside_the_square() {
    assert_eq!(view::tile(1), view::tile(1));
    assert_ne!(view::tile(1), view::tile(2));
    let numbers = view::tile(3).center.split_whitespace().filter_map(|word| word.parse::<f32>().ok()).collect::<Vec<_>>();
    assert!(numbers.iter().all(|number| (0.0..=64.0).contains(number)));
}
