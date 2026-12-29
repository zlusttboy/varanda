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
use crate::{AppWindow, Home, MessageItem, Panel, Theme, files, view};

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
            let shown = [self.app.get_error(), self.home().get_error(), self.home().get_notice(), self.home().get_told()];
            assert!(start.elapsed() < Duration::from_secs(15), "não aconteceu: {what} {shown:?}");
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

/// Última mensagem, se já chegou ao servidor.
fn last(home: &Home) -> Option<MessageItem> {
    home.get_messages().iter().last().filter(|message| message.id > 0)
}

fn channel(home: &Home, name: &str) -> Option<crate::ChannelItem> {
    home.get_channels().iter().find(|item| item.name == name)
}

/// Como cada pessoa aparece no painel aberto.
fn ties(home: &Home) -> Vec<(String, String)> {
    home.get_persons().iter().map(|person| (person.name.into(), person.tie.into())).collect()
}

fn tie(name: &str, tie: &str) -> (String, String) {
    (name.into(), tie.into())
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
    let varanda = Varanda::connect(&app, Api::new(&server.1).unwrap(), tasks.handle().clone());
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
    screen.home().invoke_edit_last(false);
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
    screen.home().invoke_older(false);
    screen.until("carregar as anteriores", |home| home.get_messages().row_count() == 64 && !home.get_more());

    // Resposta citada e reações, no canal novo.
    screen.home().invoke_open_channel(cartas);
    screen.until("abrir o canal vazio", |home| home.get_channel() == cartas && home.get_loaded());
    ana.say(cartas, "Quem topa truco no sábado?");
    screen.until("receber a pergunta", |home| last(home).is_some());
    let question = last(&screen.home()).unwrap().id;
    screen.home().invoke_reply(false, question);
    screen.turn();
    assert_eq!(screen.home().get_reply_name(), "Ana Clara");
    screen.photo("respondendo", 1100, 720);
    screen.write("Eu topo, levo o baralho");
    screen.press(Key::Return);
    screen.until("responder", |home| last(home).is_some_and(|message| message.reply_id == question));
    assert_eq!(last(&screen.home()).unwrap().reply_body, "Quem topa truco no sábado?");
    assert_eq!(screen.home().get_reply_name(), "");
    let reactions = format!("/api/messages/{question}/reactions");
    ana.ask(Method::PUT, &reactions, json!({ "emoji": "❤️" }));
    ana.ask(Method::PUT, &reactions, json!({ "emoji": "👍" }));
    screen.home().invoke_react(question, "👍".into());
    let first = |home: &Home| home.get_messages().row_data(0).unwrap();
    screen.until("somar as reações", |home| {
        first(home).reactions.iter().map(|reaction| (reaction.count, reaction.mine)).eq([(1, false), (2, true)])
    });
    assert_eq!(first(&screen.home()).reactions.row_data(1).unwrap().who, "dona e Ana Clara");

    // Foto e arquivo: anexar, enviar, abrir e baixar.
    let folder = std::env::temp_dir().join(format!("varanda-{}", std::process::id()));
    create_dir_all(&folder).unwrap();
    let (photo, score) = (folder.join("quintal.png"), folder.join(format!("placar-{}.txt", std::process::id())));
    let sky = |x: u32, y: u32| image::Rgb([(x / 6) as u8, (120 + y / 8) as u8, (200 - y / 6) as u8]);
    image::RgbImage::from_fn(1200, 900, sky).save(&photo).unwrap();
    std::fs::write(&score, "nós 12, eles 9").unwrap();
    varanda.add_paths(false, &[&photo, &score]);
    varanda.add_paths(false, &[&folder]);
    assert!(screen.home().get_notice().contains("é uma pasta"));
    assert_eq!(screen.home().get_files().row_count(), 2);
    screen.photo("anexos", 1100, 720);
    screen.write("A mesa já está pronta");
    screen.press(Key::Return);
    assert_eq!(screen.home().get_files().row_count(), 0);
    let shown = |home: &Home| last(home).and_then(|message| message.files.row_data(0)).is_some_and(|file| file.picture.size().width == 480);
    screen.until("enviar a foto e o arquivo", shown);
    let sent: Vec<_> = last(&screen.home()).unwrap().files.iter().collect();
    assert_eq!((sent[0].photo, sent[1].photo, sent[1].size.as_str()), (true, false, "15 B"));
    screen.home().invoke_open_picture(sent[0].id.clone(), sent[0].name.clone());
    screen.until("abrir a foto inteira", |home| home.get_picture().size().width == 1200);
    screen.photo("foto", 1100, 720);
    screen.press(Key::Escape);
    assert_eq!(screen.home().get_panel(), Panel::None);
    screen.home().invoke_save_file(sent[1].id.clone(), sent[1].name.clone());
    screen.until("baixar", |home| home.get_told().contains("foi salvo em Downloads"));
    let saved = std::env::home_dir().unwrap().join("Downloads").join(sent[1].name.as_str());
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), "nós 12, eles 9");
    std::fs::remove_file(saved).unwrap();
    std::fs::remove_dir_all(folder).unwrap();

    // Enquete, escrita só com o teclado.
    screen.home().invoke_open_panel(Panel::Poll, 0);
    screen.turn();
    for line in ["Que horas começa?", "Às 15h", "Às 18h"] {
        screen.write(line);
        screen.press(Key::Tab);
    }
    screen.photo("criar-enquete", 1100, 720);
    screen.home().invoke_create_poll("Que horas começa?".into(), false);
    screen.until("publicar a enquete", |home| last(home).is_some_and(|message| message.options.row_count() == 2));
    let poll = last(&screen.home()).unwrap();
    let option = |index: usize| poll.options.row_data(index).unwrap().id;
    assert_eq!((poll.can_edit, poll.options.row_data(1).unwrap().label.as_str()), (false, "Às 18h"));
    ana.ask(Method::PUT, &format!("/api/messages/{}/vote", poll.id), json!({ "options": [option(0)] }));
    screen.home().invoke_vote(poll.id, option(1));
    let votes = |home: &Home, id: i32| {
        let message = home.get_messages().iter().find(|message| message.id == id).unwrap();
        message.options.iter().map(|option| (option.votes, option.mine)).collect::<Vec<_>>()
    };
    screen.until("contar os votos", |home| votes(home, poll.id) == [(1, false), (1, true)]);
    screen.home().invoke_vote(poll.id, option(0));
    screen.until("trocar o voto", |home| votes(home, poll.id) == [(2, true), (0, false)]);
    ana.say(cartas, "Combinado!");
    screen.until("receber o combinado", |home| last_message(home) == "Combinado!");
    screen.photo("mensagens-completas", 1100, 1000);
    screen.photo("mensagens-completas-estreita", 720, 660);
    screen.photo("mensagens-completas", 1100, 1000);
    // Ferramentas da última mensagem e a lista de reações.
    screen.point(500.0, 860.0);
    screen.photo("ferramentas", 1100, 1000);
    screen.click(720.0, 856.0);
    screen.photo("reagir", 1100, 1000);
    screen.click(400.0, 30.0);

    // Tópico: abre ao lado, não entra na conversa do canal e conta as mensagens.
    screen.home().invoke_open_thread(question);
    screen.until("abrir o tópico", |home| home.get_thread_loaded());
    screen.photo("topico-novo", 1100, 720);
    screen.write("Levo as fichas");
    screen.press(Key::Return);
    ana.ask(Method::POST, &format!("/api/channels/{cartas}/messages"), json!({ "body": "E eu o café", "thread": question }));
    screen.until("conversar no tópico", |home| {
        home.get_thread_messages().iter().filter(|message| message.id > 0).count() == 3 && first(home).replies == 2
    });
    assert_eq!(last_message(&screen.home()), "Combinado!");
    assert_eq!((screen.home().get_thread_draft(), screen.home().get_draft()), ("".into(), "".into()));
    screen.photo("topico", 1100, 720);
    screen.photo("topico-estreita", 720, 660);
    app.global::<Theme>().set_light(true);
    screen.photo("topico-clara", 1100, 720);
    app.global::<Theme>().set_light(false);
    screen.press(Key::Escape);
    assert_eq!(screen.home().get_thread(), 0);
    screen.photo("topico-fechado", 1100, 1000);

    // Busca: o resultado antigo abre no lugar dele, e dá para voltar ao fim.
    screen.home().invoke_open_panel(Panel::Search, 0);
    screen.turn();
    screen.write("baralho");
    screen.press(Key::Return);
    screen.until("achar nos dois canais", |home| home.get_results().row_count() == 2);
    screen.photo("busca", 1100, 720);
    screen.home().invoke_open_result(1);
    let old = "Alguém viu o baralho?";
    screen.until("ir até a mensagem", |home| {
        let marked = home.get_messages().iter().find(|message| message.id == home.get_marked());
        home.get_channel() == geral && marked.is_some_and(|message| message.id > 0 && message.body == old)
    });
    assert!(screen.home().get_newer());
    screen.photo("busca-na-conversa", 1100, 720);
    assert!(!screen.home().get_at_end());
    screen.photo("busca-fim", 1100, 2000);
    screen.home().invoke_latest(false);
    screen.until("voltar ao fim", |home| !home.get_newer() && last_message(home) == "Rodada 60");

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

    screen.home().invoke_close_panel();

    // Amigos: pedir pelo usuário, com erro perto do campo, e aceitar quem pediu.
    screen.home().invoke_open_direct(0);
    screen.until("abrir as conversas", |home| home.get_direct() && home.get_loaded() && !home.get_space_ready());
    screen.photo("sem-conversas", 1100, 720);
    screen.home().invoke_open_panel(Panel::Friends, 0);
    screen.turn();
    screen.write("ninguem");
    screen.press(Key::Return);
    screen.until("recusar quem não existe", |home| home.get_error() != "");
    screen.photo("amigos-erro", 1100, 720);
    screen.home().set_friend_name("Ana".into());
    screen.press(Key::Return);
    screen.until("mostrar o pedido enviado", |home| ties(home) == [tie("Ana Clara", "outgoing")]);
    assert_eq!((screen.home().get_friend_name(), screen.home().get_told()), ("".into(), "Pedido enviado para ana.".into()));
    ana.ask(Method::PUT, "/api/friends/1", Value::Null);
    screen.until("virar amiga", |home| ties(home) == [tie("Ana Clara", "friends")]);
    let invite = ana.ask(Method::POST, "/api/spaces/1/invites", json!({}));
    let leo = Friend(Api::new(&server.1).unwrap(), &tasks);
    leo.ask(Method::POST, "/api/register", json!({ "username": "leo", "displayName": "Leo", "password": "senha longa", "invite": invite["code"] }));
    leo.ask(Method::POST, "/api/friends", json!({ "username": "dona" }));
    screen.until("receber o pedido", |home| home.get_requests() == 1 && ties(home).len() == 2);
    screen.photo("amigos", 1100, 720);
    screen.photo("amigos-estreita", 720, 660);
    app.global::<Theme>().set_light(true);
    screen.photo("amigos-clara", 1100, 720);
    app.global::<Theme>().set_light(false);
    screen.home().invoke_with_person("accept".into(), 3);
    screen.until("aceitar", |home| home.get_requests() == 0 && ties(home).iter().all(|(_, tie)| tie == "friends"));

    // Conversa a dois: usa a mesma tela dos canais, e a novidade aparece de dentro de um servidor.
    screen.home().invoke_with_person("talk".into(), 2);
    screen.until("abrir a conversa a dois", |home| home.get_panel() == Panel::None && home.get_channel_name() == "Ana Clara" && home.get_loaded());
    let (chat, private) = (screen.home().get_space(), screen.home().get_channel());
    screen.photo("conversa-direta-vazia", 1100, 720);
    screen.write("Guardei um lugar para você no sábado");
    screen.press(Key::Return);
    screen.until("escrever para ela", |home| last(home).is_some());
    ana.say(private, "Oba, levo a sobremesa!");
    screen.until("receber a resposta", |home| last_message(home) == "Oba, levo a sobremesa!");
    screen.photo("conversa-direta", 1100, 720);
    screen.home().invoke_open_panel(Panel::Search, 0);
    screen.home().invoke_search("sobremesa".into(), 0, 0, false);
    screen.until("buscar na conversa a dois", |home| home.get_results().row_count() == 1);
    assert_eq!(screen.home().get_results().row_data(0).unwrap().place, "");
    screen.photo("busca-direta", 1100, 720);
    screen.home().invoke_close_panel();
    screen.home().invoke_open_space(1);
    screen.until("voltar ao servidor", |home| !home.get_direct() && home.get_space_ready() && home.get_loaded());
    assert!(!screen.home().get_elsewhere());
    ana.say(private, "Pudim ou torta?");
    screen.until("avisar da conversa a dois", |home| home.get_direct_unread() && home.get_elsewhere());
    screen.click(128.0, 30.0);
    screen.photo("lista-com-conversas", 1100, 720);
    screen.click(128.0, 30.0);

    // Grupo só com amigos.
    screen.home().invoke_open_panel(Panel::NewGroup, 0);
    screen.turn();
    screen.write("Viagem");
    screen.home().invoke_toggle_pick(0);
    assert!(!screen.home().get_may_group());
    screen.home().invoke_toggle_pick(1);
    assert!(screen.home().get_may_group());
    screen.photo("criar-grupo", 1100, 720);
    screen.home().invoke_create_group("Viagem".into());
    screen.until("abrir o grupo", |home| home.get_direct() && home.get_channel_name() == "Viagem" && home.get_loaded());
    let group = screen.home().get_space();
    leo.say(screen.home().get_channel(), "Quem dirige?");
    screen.until("conversar no grupo", |home| last_message(home) == "Quem dirige?");
    screen.photo("grupo", 1100, 720);
    screen.photo("grupo-estreita", 720, 660);
    screen.home().invoke_open_panel(Panel::Group, group);
    screen.photo("grupo-ajustes", 1100, 720);
    screen.home().invoke_ask("kick".into(), 3);
    screen.home().invoke_confirm();
    screen.until("tirar do grupo", |home| home.get_panel() == Panel::Group && ties(home).len() == 2 && home.get_outside().row_count() == 2);
    screen.home().invoke_add_to_group(1);
    screen.until("adicionar de volta", |home| ties(home).len() == 3 && home.get_outside().row_count() == 1);
    screen.home().invoke_save("Praia".into(), 0);
    screen.until("mudar o nome do grupo", |home| home.get_channel_name() == "Praia" && home.get_panel() == Panel::None);

    // Bloqueio: volta para o painel da pessoa e fecha a conversa a dois, sem apagar nada.
    screen.home().invoke_open_panel(Panel::Person, 2);
    screen.photo("pessoa", 1100, 720);
    screen.home().invoke_ask("block".into(), 2);
    screen.photo("bloquear", 1100, 720);
    screen.home().invoke_confirm();
    screen.until("bloquear", |home| home.get_panel() == Panel::Person && home.get_target_tie() == "blocked");
    screen.photo("pessoa-bloqueada", 1100, 720);
    screen.home().invoke_close_panel();
    screen.home().invoke_open_direct(chat);
    screen.until("abrir a conversa bloqueada", |home| last_message(home) == "Pudim ou torta?" && !home.get_may_send());
    screen.photo("conversa-bloqueada", 1100, 720);
    screen.home().invoke_with_person("unblock".into(), 2);
    screen.until("desbloquear", |home| home.get_may_send());

    // Sair do grupo: ele some da lista.
    screen.home().invoke_open_panel(Panel::Group, group);
    screen.home().invoke_ask("leave-group".into(), group);
    screen.home().invoke_confirm();
    screen.until("sair do grupo", |home| home.get_directs().row_count() == 1 && home.get_panel() == Panel::None);
    screen.home().invoke_open_space(1);
    screen.until("voltar ao servidor", |home| home.get_space_ready() && !home.get_direct() && home.get_loaded());

    // Outra pessoa apaga o canal: o painel dele fecha sozinho.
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

#[test]
fn files_get_safe_names_and_never_replace_another() {
    for (name, safe) in [("foto.png", "foto.png"), ("a/b\\c:d.txt", "a_b_c_d.txt"), ("con.txt", "_con.txt"), ("COM1", "_COM1"), (" .. ", "arquivo"), ("nota. ", "nota")] {
        assert_eq!(files::clean(name), safe);
    }
    let folder = std::env::temp_dir().join(format!("varanda-nomes-{}", std::process::id()));
    let names: Vec<_> = (0..3).map(|copy| files::save_in(&folder, "foto.png", &[copy]).unwrap()).collect();
    assert_eq!(names, ["foto.png", "foto (2).png", "foto (3).png"]);
    assert_eq!(std::fs::read(folder.join("foto.png")).unwrap(), [0]);
    std::fs::remove_dir_all(folder).unwrap();
    assert_eq!([12, 2048, 26_738_688].map(files::size_label), ["12 B", "2 KB", "25,5 MB"]);
}

#[test]
fn photos_shrink_to_fit_and_other_files_have_no_preview() {
    let pixels = [200, 40, 90, 255].repeat(1000 * 500);
    let photo = files::from_pixels(1000, 500, pixels).unwrap();
    let small = files::picture(&files::preview(&photo).unwrap(), files::LARGE).unwrap();
    assert_eq!((small.width(), small.height()), (480, 240));
    let icon = files::from_pixels(2, 1, vec![9; 8]).unwrap();
    assert_eq!(files::picture(&icon, files::SMALL).unwrap().width(), 2);
    assert!(files::preview(b"texto").is_none());
}
