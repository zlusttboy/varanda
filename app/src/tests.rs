use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::{File, create_dir_all};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use enfeites::{Kind, OWN, THEMES, code, find};
use futures_util::StreamExt;
use livekit::options::TrackPublishOptions;
use livekit::prelude::{LocalAudioTrack, LocalTrack, LocalVideoTrack, RemoteTrack, TrackSource};
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::media_stream_track::MediaStreamTrack;
use livekit::webrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::NativeVideoStream;
use livekit::{Room, RoomEvent, RoomOptions};
use reqwest::Method;
use serde_json::{Value, json};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::winit_030::winit::keyboard::KeyCode;
use slint::platform::{EventLoopProxy, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent, set_platform};
use slint::{ComponentHandle, EventLoopError, Global, LogicalPosition, Model, PhysicalSize, PlatformError, Rgb8Pixel, SharedString, VecModel};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::interval;

use crate::api::{Api, Signal};
use crate::call::{Gadgets, Quality, picture, shrink};
use crate::home::Mesinha;
use crate::mesh::{self, Mesh, Step};
use crate::moving::tests::gif;
use crate::settings::{PLACES, Place, Places, Settings};
use crate::programs::{Allowed, plan, programs};
use crate::sound::{self, BLOCK, Gate, Mixer, Tuning};
use crate::tray::{self, Tap};
use crate::{AppWindow, Home, LedgerItem, MessageItem, Overlay, Panel, Theme, files, memo, update, view};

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

/// Janelas sem monitor: desenham na memória, na ordem em que nascem.
struct Headless(Rc<RefCell<Vec<Rc<MinimalSoftwareWindow>>>>, Instant, Queue);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        self.0.borrow_mut().push(window.clone());
        Ok(window)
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
    /// O último desenho medido: só o que muda é refeito nele.
    canvas: RefCell<Vec<Rgb8Pixel>>,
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
        self.photo_of(&self.window, name, width, height);
    }

    /// Milésimos de um desenho da janela principal, do tamanho em que ela está.
    fn time(&self, kind: RepaintBufferType) -> f32 {
        let size = self.window.size();
        let mut pixels = self.canvas.borrow_mut();
        pixels.resize((size.width * size.height) as usize, Rgb8Pixel::default());
        let start = Instant::now();
        self.window.draw_if_needed(|renderer| {
            renderer.set_repaint_buffer_type(kind);
            renderer.render(&mut pixels, size.width as usize);
            renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
        });
        start.elapsed().as_secs_f32() * 1000.0
    }

    fn photo_of(&self, window: &MinimalSoftwareWindow, name: &str, width: u32, height: u32) {
        window.set_size(PhysicalSize::new(width, height));
        let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
        // O primeiro desenho começa as trocas de cor (120 ms); a foto vale depois delas.
        for wait in [0, 60, 260, 20] {
            sleep(Duration::from_millis(wait));
            self.turn();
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
}

/// O LiveKit de verdade, só durante o teste.
struct Media(Child);

impl Media {
    fn start() -> Self {
        let file = std::env::var("LIVEKIT_SERVER").expect("LIVEKIT_SERVER precisa apontar para o livekit-server");
        let mut command = Command::new(file);
        command.args(["--dev", "--bind", "127.0.0.1", "--node-ip", "127.0.0.1"]).stdout(Stdio::null()).stderr(Stdio::null());
        let child = command.spawn();
        Media(child.expect("o LiveKit não abriu"))
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

/// A versão nova de mentira que o servidor do teste oferece.
fn program_folder() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("mesinha-versao-{}", std::process::id()))
}

/// O servidor de verdade, com o banco na memória, só durante o teste.
struct Server(Child, String);

impl Server {
    fn start() -> Self {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let file = format!("{}/../target/release/varanda-servidor{}", env!("CARGO_MANIFEST_DIR"), std::env::consts::EXE_SUFFIX);
        let mut command = Command::new(&file);
        command.env("PORT", port.to_string()).env("ORIGIN", &base).env("PROGRAM_DIR", program_folder());
        // As chaves do LiveKit aberto com `--dev`.
        command.env("LIVEKIT_URL", "ws://127.0.0.1:7880").env("LIVEKIT_API_KEY", "devkey").env("LIVEKIT_API_SECRET", "secret");
        let child = command.spawn();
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

/// O que a amiga recebe na chamada.
#[derive(Default)]
struct Seen {
    /// Telas que chegaram com imagem, por quem mostra.
    screens: HashSet<String>,
    out: bool,
}

/// A amiga na chamada, com voz e vídeo inventados.
struct Guest {
    room: Room,
    seen: Arc<Mutex<Seen>>,
}

impl Friend<'_> {
    /// Conexão ao vivo dela: conta em que chamada está e recebe os recados da ligação direta.
    fn wire(&self) -> (UnboundedSender<String>, UnboundedReceiver<Value>) {
        let (signals, mut heard) = unbounded_channel();
        let (sayings, wire) = unbounded_channel();
        self.1.spawn(self.0.clone().listen(signals, wire));
        self.1.block_on(heard.recv()).expect("a conexão ao vivo não abriu");
        let (letters, read) = unbounded_channel();
        self.1.spawn(async move {
            while let Some(signal) = heard.recv().await {
                if let Signal::Event(event) = signal
                    && event["type"] == "signal"
                {
                    let _ = letters.send(event["data"].clone());
                }
            }
        });
        (sayings, read)
    }

    /// Ela na chamada direta com a dona, com voz, câmera e tela inventadas.
    fn stand_by(&self, say: UnboundedSender<String>, mut read: UnboundedReceiver<Value>) -> Arc<Mutex<Seen>> {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let kept = seen.clone();
        self.1.spawn(async move {
            let (letters, mut written) = unbounded_channel();
            let (notes, mut noted) = unbounded_channel();
            let mut mesh = Mesh::new(2, Quality { camera: 1, screen: 1, pace: 0 }, notes, letters);
            let (voice, camera, shared) = (mesh.voice.clone(), mesh.camera.clone(), mesh.screen.clone());
            tokio::spawn(async move {
                let tones = sound::tones("corneta", 0.8);
                let mut clock = interval(Duration::from_millis(10));
                for (step, block) in tones.chunks_exact(BLOCK).cycle().enumerate() {
                    clock.tick().await;
                    let frame = AudioFrame { data: block.into(), sample_rate: sound::RATE, num_channels: 1, samples_per_channel: BLOCK as u32 };
                    let _ = voice.capture_frame(&frame).await;
                    if step % 7 == 0 {
                        camera.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, stripes(640, 360, step as u32 / 7)));
                        shared.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, stripes(1280, 720, step as u32 / 7)));
                    }
                }
            });
            mesh.turn(mesh::CAMERA, true);
            mesh.turn(mesh::SCREEN, true);
            mesh.people([1].into_iter()).await;
            loop {
                let step = tokio::select! {
                    Some(letter) = read.recv() => mesh.read(1, &letter).await,
                    Some(note) = noted.recv() => mesh.note(note).await,
                    Some((to, letter)) = written.recv() => {
                        let _ = say.send(json!({ "type": "signal", "to": to, "data": letter }).to_string());
                        None
                    }
                    else => return,
                };
                if let Some(Step::Track(from, mesh::SCREEN, MediaStreamTrack::Video(track))) = step {
                    let notes = kept.clone();
                    tokio::spawn(async move {
                        let mut video = NativeVideoStream::new(track);
                        while let Some(frame) = video.next().await {
                            if frame.buffer.width() > 16 {
                                notes.lock().unwrap().screens.insert(from.to_string());
                            }
                        }
                    });
                }
            }
        });
        seen
    }

    fn join_call(&self, channel: i32) -> Guest {
        let pass = self.ask(Method::POST, &format!("/api/channels/{channel}/call"), Value::Null);
        let (url, token) = (pass["url"].as_str().unwrap().to_owned(), pass["token"].as_str().unwrap().to_owned());
        let (room, mut events) = self.1.block_on(Room::connect(&url, &token, RoomOptions::default())).expect("a amiga não entrou na chamada");
        let seen = Arc::new(Mutex::new(Seen::default()));
        let notes = seen.clone();
        self.1.spawn(async move {
            while let Some(event) = events.recv().await {
                match event {
                    RoomEvent::TrackSubscribed { track: RemoteTrack::Video(track), publication, participant } if publication.source() == TrackSource::Screenshare => {
                        let notes = notes.clone();
                        tokio::spawn(async move {
                            let mut video = NativeVideoStream::new(track.rtc_track());
                            while let Some(frame) = video.next().await {
                                if frame.buffer.width() > 16 {
                                    notes.lock().unwrap().screens.insert(participant.identity().0);
                                }
                            }
                        });
                    }
                    RoomEvent::Disconnected { .. } => notes.lock().unwrap().out = true,
                    _ => {}
                }
            }
        });
        Guest { room, seen }
    }

    fn talk(&self, guest: &Guest) {
        let source = NativeAudioSource::new(AudioSourceOptions::default(), sound::RATE, 1, 0);
        let track = LocalAudioTrack::create_audio_track("voz", RtcAudioSource::Native(source.clone()));
        let options = TrackPublishOptions { source: TrackSource::Microphone, dtx: false, ..Default::default() };
        self.1.block_on(guest.room.local_participant().publish_track(LocalTrack::Audio(track), options)).unwrap();
        self.1.spawn(async move {
            let voice = sound::tones("corneta", 0.8);
            let mut clock = interval(Duration::from_millis(10));
            for block in voice.chunks_exact(BLOCK).cycle() {
                clock.tick().await;
                let frame = AudioFrame { data: block.into(), sample_rate: sound::RATE, num_channels: 1, samples_per_channel: BLOCK as u32 };
                source.capture_frame(&frame).await.unwrap();
            }
        });
    }

    /// Um vídeo com uma faixa que anda, para dar para ver que chegou certo.
    fn film(&self, guest: &Guest, kind: TrackSource, width: u32, height: u32) {
        let _inside = self.1.enter();
        let source = NativeVideoSource::new(VideoResolution { width, height }, kind == TrackSource::Screenshare);
        let track = LocalVideoTrack::create_video_track("video", RtcVideoSource::Native(source.clone()));
        let options = TrackPublishOptions { source: kind, simulcast: false, ..Default::default() };
        self.1.block_on(guest.room.local_participant().publish_track(LocalTrack::Video(track), options)).unwrap();
        self.1.spawn(async move {
            let mut clock = interval(Duration::from_millis(66));
            for step in 0u32.. {
                clock.tick().await;
                source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, stripes(width, height, step)));
            }
        });
    }
}

/// Metade esquerda clara e metade direita escura, com uma faixa que anda.
fn stripes(width: u32, height: u32, step: u32) -> I420Buffer {
    let mut image = I420Buffer::new(width, height);
    let line = image.strides().0 as usize;
    let (y, u, v) = image.data_mut();
    for row in y.chunks_exact_mut(line) {
        for (x, light) in row.iter_mut().enumerate() {
            let x = x as u32;
            *light = if (x + step * 4) % width < width / 16 { 235 } else if x < width / 2 { 170 } else { 60 };
        }
    }
    u.fill(150);
    v.fill(100);
    image
}

/// Quem está na sala da chamada: nome, se é uma tela e se há imagem.
fn seats(home: &Home) -> Vec<(String, bool, bool)> {
    home.get_seats().iter().map(|seat| (seat.name.into(), seat.screen, seat.video)).collect()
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

/// A lista de moderação aberta, quando já chegou.
fn ledger(home: &Home) -> Option<Vec<LedgerItem>> {
    home.get_ledger_loaded().then(|| home.get_ledger().iter().collect())
}

/// Um teste só: a janela pertence à linha de execução que a criou.
#[test]
fn two_friends_use_the_app_from_sign_up_to_roles() {
    let tasks = Runtime::new().unwrap();
    let _media = Media::start();
    let program = [b"MZ".as_slice(), &[7; 300_000]].concat();
    let (mut info, packed) = update::tests::published(9, &program);
    // O GitHub fora do ar: a versão vem do nosso servidor.
    info["url"] = "https://127.0.0.1:9/mesinha.exe.gz".into();
    create_dir_all(program_folder()).unwrap();
    std::fs::write(program_folder().join("versao.json"), info.to_string()).unwrap();
    std::fs::write(program_folder().join("mesinha.exe.gz"), packed).unwrap();
    let mut server = Server::start();
    let windows: Rc<RefCell<Vec<Rc<MinimalSoftwareWindow>>>> = Rc::default();
    let queue = Queue::default();
    set_platform(Box::new(Headless(windows.clone(), Instant::now(), queue.clone()))).unwrap();
    let app = AppWindow::new().unwrap();
    app.show().unwrap();
    let window = windows.borrow()[0].clone();
    app.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    let mesinha = Mesinha::connect(&app, Api::new(&server.1).unwrap(), tasks.handle().clone());
    // O Windows do GitHub pede menos movimento; as fotos mostram como é nos outros.
    app.global::<Home>().set_still(false);
    let screen = Screen { app, window, queue, canvas: RefCell::default() };
    // Avisos que o Windows mostraria.
    let alerts: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
    let shown = alerts.clone();
    mesinha.on_alert(move |title, body| shown.borrow_mut().push((title.into(), body.into())));
    let alerted = |title: &str, body: &str| alerts.borrow().last().is_some_and(|last| (last.0.as_str(), last.1.as_str()) == (title, body));
    let app = &screen.app;
    // O servidor leva um instante para abrir.
    let probe = Friend(Api::new(&server.1).unwrap(), &tasks);
    while tasks.block_on(probe.0.call(Method::GET, "/api/health", Value::Null)).is_err() {
        sleep(Duration::from_millis(50));
    }

    // Ele já leu a versão nova.
    std::fs::remove_dir_all(program_folder()).unwrap();

    // Entrada, só com o teclado.
    screen.photo("entrar", 1100, 720);
    // Quantos quadros por segundo o fundo faz, com o desenho da tela inteira. O número fica guardado para conferência.
    let mut report = String::new();
    for (scene, width, height) in [(0, 1200, 700), (6, 1200, 700), (7, 1200, 700), (5, 1200, 700), (0, 1920, 1080), (6, 1920, 1080)] {
        screen.home().invoke_pick_scene(scene);
        screen.window.set_size(PhysicalSize::new(width, height));
        let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
        let mut frames = 0;
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1500) {
            screen.turn();
            frames += u32::from(screen.window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width as usize);
            }));
            sleep(Duration::from_micros(200));
        }
        let rate = frames as f32 / start.elapsed().as_secs_f32();
        // Onde o tempo vai: calcular o fundo e pôr a janela inteira na tela.
        let best = |work: &mut dyn FnMut()| (0..20).map(|_| { let start = Instant::now(); work(); start.elapsed().as_secs_f32() * 1000.0 }).fold(f32::MAX, f32::min);
        let made = best(&mut || drop(crate::art::paint(crate::art::Order { scene: scene as usize, width, height, scale: 1.0, time: 20.0, frost: true })));
        let shown = best(&mut || {
            screen.window.request_redraw();
            screen.window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width as usize);
            });
        });
        report += &format!("fundo {scene}, {width}x{height}: {rate:.0} fps, {made:.1} ms para calcular e {shown:.1} ms para mostrar\n");
        assert!(rate > 15.0, "{report}");
    }
    let kept = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/saida");
    create_dir_all(kept).unwrap();
    std::fs::write(format!("{kept}/fundo.txt"), format!("{report}núcleos: {}\n", std::thread::available_parallelism().unwrap())).unwrap();
    // Os fundos líquidos, com o mouse empurrando.
    for (scene, name) in [(6, "eter"), (7, "cromo")] {
        screen.home().invoke_pick_scene(scene);
        for step in 0..14 {
            screen.point(180.0 + step as f32 * 26.0, 200.0 + step as f32 * 18.0);
            sleep(Duration::from_millis(45));
            screen.turn();
        }
        screen.photo(&format!("entrar-{name}"), 1100, 720);
    }
    screen.home().invoke_pick_scene(0);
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
    screen.photo("criar-conta-estreita", 480, 660);
    // Três passos: o convite, que a primeira conta dispensa, o nome e a senha, que já estavam escritos.
    screen.press(Key::Return);
    screen.photo("criar-conta-nome", 1100, 720);
    screen.press(Key::Return);
    screen.photo("criar-conta-senha", 1100, 720);
    screen.press(Key::Return);
    screen.until("criar a primeira conta", |home| app.get_person() == "dona" && home.get_loaded());
    screen.photo("sem-servidor", 1100, 720);
    // Este já é o mais novo; um mais antigo é chamado a atualizar, baixa e fica pronto para trocar.
    assert_eq!(screen.home().get_update(), 0);
    mesinha.build.set(8);
    mesinha.look_for_update();
    screen.until("oferecer a versão nova", |home| home.get_update() == 1);
    screen.photo("atualizar", 1100, 720);
    screen.home().invoke_renew();
    assert_eq!(screen.home().get_update(), 2);
    screen.until("baixar a versão nova", |home| home.get_update() == 3);
    let kept = crate::home::update::own_file().with_extension("novo");
    assert_eq!(std::fs::read(&kept).unwrap(), program);
    std::fs::remove_file(kept).unwrap();
    screen.photo("atualizar-pronto", 1100, 720);
    screen.home().set_update(2);
    screen.home().set_update_share(0.4);
    screen.photo("atualizando", 1100, 720);
    screen.home().set_update(0);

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
    screen.photo("conversa", 1440, 900);
    // Ferramentas da mensagem com o mouse em cima, e a lista de servidores aberta.
    screen.point(500.0, 340.0);
    screen.photo("mensagem-mouse", 1100, 720);
    screen.point(36.0, 110.0);
    screen.photo("fileira-mouse", 1440, 900);
    screen.photo("conversa-estreita", 800, 660);
    screen.click(716.0, 56.0);
    screen.photo("membros-estreita", 800, 660);
    screen.click(716.0, 56.0);
    app.global::<Theme>().set_look(2);
    screen.photo("conversa-tema", 1440, 900);
    app.global::<Theme>().set_look(0);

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
    screen.photo("canais", 1440, 900);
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
    mesinha.add_paths(false, &[&photo, &score]);
    mesinha.add_paths(false, &[&folder]);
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

    // Mensagem de voz: as ondas chegam prontas, e aqui não há caixa de som nem microfone.
    let folder = std::env::temp_dir().join(format!("mesinha-voz-{}", std::process::id()));
    create_dir_all(&folder).unwrap();
    let spoken = folder.join(memo::NAME);
    let voice: Vec<i16> = (0..16_000 * 7).map(|at| ((at as f32 * 0.2).sin() * 9000.0 * (at as f32 / 5000.0).sin().abs()) as i16).collect();
    std::fs::write(&spoken, memo::pack(&voice)).unwrap();
    mesinha.add_paths(false, &[&spoken]);
    screen.press(Key::Return);
    let heard = |home: &Home| last(home).and_then(|message| message.files.row_data(0)).filter(|file| file.spoken && file.picture.size().width == 480);
    screen.until("mandar a voz", |home| heard(home).is_some());
    let voice = heard(&screen.home()).unwrap();
    assert_eq!((voice.length.as_str(), voice.photo), ("0:07", false));
    screen.home().invoke_play_memo(voice.id.clone(), -1.0);
    screen.until("avisar que não há saída de som", |home| home.get_told().starts_with("Nenhuma saída de som") && !home.get_memo_on());
    assert_eq!(screen.home().get_memo(), voice.id);
    screen.home().set_memo_on(true);
    screen.home().set_memo_share(0.4);
    screen.photo("mensagem-de-voz", 1100, 720);
    screen.home().set_memo_on(false);
    screen.home().invoke_record(false);
    screen.until("avisar que não há microfone", |home| home.get_notice().starts_with("Nenhum microfone") && !home.get_recording());
    let levels = screen.home().get_levels();
    screen.home().set_levels((0..48).map(|at| (at * 37) % 90).collect::<Vec<i32>>().as_slice().into());
    screen.home().set_recorded("0:07".into());
    screen.home().set_recording(true);
    screen.photo("gravando", 1100, 720);
    screen.home().set_recording(false);
    screen.home().set_levels(levels);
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
    screen.photo("mensagens-completas-estreita", 800, 660);
    screen.photo("mensagens-completas", 1100, 1000);
    // Ferramentas da última mensagem e a lista de reações.
    screen.point(500.0, 860.0);
    screen.photo("ferramentas", 1100, 1000);
    screen.click(957.0, 855.0);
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
    screen.photo("topico", 1440, 900);
    screen.photo("topico-estreita", 800, 660);
    app.global::<Theme>().set_look(3);
    screen.photo("topico-tema", 1440, 900);
    app.global::<Theme>().set_look(0);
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

    // Fotos escolhidas no lugar da arte: a de cada pessoa, o ícone e a capa do servidor.
    let folder = std::env::temp_dir().join(format!("mesinha-fotos-{}", std::process::id()));
    create_dir_all(&folder).unwrap();
    let draw = |name: &str, [r, g, b]: [u32; 3]| {
        let path = folder.join(name);
        // Um sol no meio: se o corte sair do lugar, a foto mostra.
        let sun = |x: u32, y: u32| if (x as f32 - 300.0).hypot(y as f32 - 200.0) < 90.0 { image::Rgb([255, 236, 170]) } else { image::Rgb([r, g, b].map(|part| (part * (600 - y) / 600) as u8)) };
        image::RgbImage::from_fn(600, 400, sun).save(&path).unwrap();
        path
    };
    std::fs::write(folder.join("falsa.png"), "não é foto").unwrap();
    screen.home().invoke_open_panel(Panel::Looks, 0);
    mesinha.use_image("avatar", &folder.join("falsa.png"));
    screen.until("recusar o que não é foto", |home| home.get_error() != "" && !home.get_busy());
    mesinha.use_image("avatar", &draw("eu.png", [230, 90, 60]));
    screen.until("mostrar a própria foto", |home| home.invoke_pictured(0, 1, 0) && !home.get_busy());
    screen.photo("ajustes", 1100, 1000);
    let hers = files::emblem(&std::fs::read(draw("ana.png", [60, 140, 230])).unwrap(), "avatar").unwrap();
    tasks.block_on(ana.0.upload(Method::PUT, "/api/me/avatar", hers)).unwrap();
    screen.until("ver a foto dela chegar sozinha", |home| home.invoke_pictured(0, 2, 0));
    screen.home().invoke_open_panel(Panel::Space, 0);
    mesinha.use_image("icon", &draw("icone.png", [40, 170, 110]));
    screen.until("trocar o ícone", |home| home.invoke_pictured(1, 1, 0) && !home.get_busy());
    mesinha.use_image("cover", &draw("capa.png", [150, 80, 220]));
    screen.until("trocar a capa", |home| home.invoke_pictured(2, 1, 0) && !home.get_busy());
    screen.photo("servidor-ajustes", 1100, 1000);
    screen.home().invoke_open_panel(Panel::Emojis, 0);
    mesinha.use_image("emoji:gato", &draw("gato.png", [240, 160, 40]));
    screen.until("criar o emoji", |home| home.get_own_emojis().row_count() == 1 && !home.get_busy());
    screen.photo("emojis-ajustes", 1100, 720);
    std::fs::remove_dir_all(folder).unwrap();
    screen.home().invoke_close_panel();

    // Chamar alguém: a sugestão completa o nome, e a mensagem de quem me chama se destaca.
    screen.turn();
    screen.home().set_draft("".into());
    screen.write("Oi @cl");
    assert_eq!(screen.home().get_hints().iter().map(|hint| hint.name.into()).collect::<Vec<String>>(), ["Ana Clara"]);
    screen.photo("sugestoes-uma", 1100, 720);
    screen.press(Key::Return);
    assert_eq!((screen.home().get_draft(), screen.home().get_hints().row_count()), ("Oi @ana ".into(), 0));
    screen.write("e @");
    screen.photo("sugestoes", 1100, 720);
    screen.press(Key::Escape);
    screen.press(Key::Backspace);
    screen.write("olha **isso** https://exemplo.com.br/festa");
    screen.press(Key::Return);
    screen.until("chamar a amiga", |home| last(home).is_some_and(|message| message.body.starts_with("Oi @ana e olha") && !message.called));
    ana.say(geral, "@dona olha `cargo run`, *rápido*, ~~caro~~ e **de graça**:\n> quem leva o gelo?\n```\num\n  dois\n```\n||é surpresa|| para @Anfitriã\n\nhttps://exemplo.com.br/um-endereco-bem-comprido-que-nao-cabe-em-uma-linha-so/porque-tem-muitas-palavras-coladas/e-mais-outras?com=isto&e=aquilo");
    screen.until("ser chamada", |home| last(home).is_some_and(|message| message.called));
    screen.photo("formatacao", 1100, 900);
    let secret = last(&screen.home()).unwrap();
    screen.home().invoke_follow(format!("segredo:{}", secret.id).into());
    assert!(last(&screen.home()).unwrap().rich != secret.rich);
    screen.photo("formatacao-estreita", 800, 900);
    screen.home().invoke_follow("pessoa:2".into());
    assert_eq!(screen.home().get_panel(), Panel::Person);
    screen.home().invoke_close_panel();
    screen.home().invoke_open_channel(cartas);
    ana.say(geral, "@dona cadê você?");
    screen.until("contar a menção", |home| channel(home, "geral").unwrap().mentions == 1);
    screen.photo("mencao", 1440, 900);
    screen.home().invoke_open_channel(geral);
    screen.until("ver a menção", |home| channel(home, "geral").unwrap().mentions == 0 && home.get_loaded());

    // Emoji do servidor no texto, na reação e na sugestão.
    ana.say(geral, "olha o :gato: na **janela**\n:nada: @dona");
    ana.say(geral, ":gato: :gato:");
    screen.until("receber os emojis", |home| last(home).is_some_and(|message| message.big && message.pieces.row_count() == 2));
    let cats = last(&screen.home()).unwrap().id;
    screen.home().invoke_react(cats, ":gato:".into());
    screen.until("reagir com ele", |home| last(home).is_some_and(|message| message.reactions.row_data(0).is_some_and(|reaction| reaction.own != 0)));
    screen.write("um :ga");
    assert_eq!(screen.home().get_hints().row_data(0).unwrap().name, ":gato:");
    screen.photo("emojis", 1100, 720);
    screen.press(Key::Tab);
    assert_eq!(screen.home().get_draft(), "um :gato: ");
    screen.home().set_draft("".into());

    // Botão direito: fixar, ver as fixadas e marcar como não lida.
    let position = LogicalPosition::new(640.0, 600.0);
    app.window().dispatch_event(WindowEvent::PointerMoved { position });
    app.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Right });
    app.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Right });
    screen.turn();
    assert!(screen.home().get_menu_open());
    screen.photo("menu-mensagem", 1100, 720);
    screen.press(Key::Escape);
    assert!(!screen.home().get_menu_open());
    let pick = |kind: &str, target: i32, label: &str| {
        screen.home().invoke_menu(kind.into(), target, 500.0, 300.0);
        let index = screen.home().get_menu_items().iter().position(|item| item.label == label).unwrap_or_else(|| panic!("falta {label}"));
        screen.home().invoke_pick_menu(index as i32);
        screen.turn();
    };
    pick("message", cats, "Fixar no canal");
    screen.until("fixar", |home| last(home).is_some_and(|message| message.pinned));
    screen.home().invoke_open_panel(Panel::Pins, 0);
    screen.until("listar as fixadas", |home| home.get_results().row_count() == 1);
    screen.photo("fixadas", 1100, 720);
    screen.home().invoke_close_panel();
    pick("message", cats, "Marcar como não lida");
    screen.home().invoke_open_channel(cartas);
    screen.until("ficar em destaque", |home| channel(home, "geral").unwrap().unread);
    pick("channel", geral, "Marcar como lido");
    assert!(!channel(&screen.home(), "geral").unwrap().unread);

    // Caixa de entrada: favoritar, lembrar, agendar e o que não foi lido.
    let letters = |home: &Home| home.get_mail().iter().map(|letter| (letter.result.author.to_string(), letter.result.time.to_string(), letter.result.body.to_string())).collect::<Vec<_>>();
    let rows = |tab: i32| {
        screen.home().invoke_open_panel(Panel::Inbox, 0);
        screen.home().invoke_pick_tab(tab);
        screen.turn();
    };
    screen.home().invoke_open_channel(geral);
    screen.until("abrir o geral para favoritar", |home| home.get_channel() == geral && home.get_loaded());
    pick("message", cats, "Favoritar");
    rows(2);
    screen.until("guardar nas favoritas", |home| letters(home).len() == 1 && !home.get_busy());
    assert!(letters(&screen.home())[0].1.starts_with("geral em Quintal da Rua, "));
    screen.home().invoke_close_panel();
    screen.home().invoke_menu("message".into(), cats, 500.0, 300.0);
    let branch = screen.home().get_menu_items().iter().position(|item| item.label == "Lembrar").unwrap() as i32;
    assert!(screen.home().get_menu_items().iter().any(|item| item.label == "Tirar das favoritas"));
    screen.home().invoke_open_more(branch);
    screen.photo("menu-lembrar", 1100, 720);
    screen.home().invoke_pick_more(1);
    screen.until("marcar o lembrete", |home| home.get_told().starts_with("Lembrete marcado para"));
    rows(2);
    screen.until("mostrar a hora do lembrete", |home| letters(home).first().is_some_and(|letter| letter.1.contains("lembrete em")));
    screen.photo("caixa-favoritas", 1100, 720);
    screen.home().invoke_strike_letter(0);
    screen.until("tirar das favoritas", |home| letters(home).is_empty() && !home.get_busy());
    screen.photo("caixa-vazia", 1100, 720);
    screen.home().invoke_close_panel();
    screen.turn();
    screen.write("Feliz ano novo, gente!");
    screen.photo("escrever-agendar", 1100, 720);
    screen.home().invoke_open_panel(Panel::Later, 0);
    screen.turn();
    screen.home().invoke_set_later("ontem".into(), "9h".into());
    assert!(screen.home().get_error().starts_with("Escreva um dia"));
    screen.home().invoke_pick_preset(3);
    assert_eq!((screen.home().get_later_hour(), screen.home().get_error()), ("09:00".into(), "".into()));
    screen.photo("agendar", 1100, 720);
    screen.home().invoke_set_later(screen.home().get_later_day(), screen.home().get_later_hour());
    screen.until("agendar", |home| home.get_panel() == Panel::None && home.get_draft() == "" && home.get_told().starts_with("Mensagem agendada para"));
    rows(3);
    screen.until("listar a agendada", |home| letters(home).first().is_some_and(|letter| letter.0.starts_with("Sai em") && letter.2 == "Feliz ano novo, gente!"));
    screen.photo("caixa-agendadas", 1100, 720);
    screen.home().invoke_strike_letter(0);
    screen.until("apagar a agendada", |home| letters(home).is_empty() && !home.get_busy());
    screen.home().invoke_close_panel();
    screen.home().invoke_open_channel(cartas);
    screen.until("sair do geral", |home| home.get_channel() == cartas && home.get_loaded());
    ana.say(geral, "@dona trouxe o bolo?");
    screen.until("ter algo na caixa", |home| home.get_inbox_news());
    rows(0);
    screen.until("mostrar o não lido", |home| letters(home).first().is_some_and(|letter| letter.0 == "Ana Clara" && letter.2.contains("trouxe o bolo?")));
    screen.photo("caixa-nao-lidas", 1100, 720);
    screen.photo("caixa-nao-lidas-estreita", 800, 660);
    screen.home().invoke_open_letter(0);
    let marked = |home: &Home, body: &str| home.get_messages().iter().any(|message| message.id != 0 && message.id == home.get_marked() && message.body.contains(body));
    screen.until("ir até o não lido", |home| home.get_panel() == Panel::None && home.get_channel() == geral && marked(home, "trouxe o bolo?"));
    // Um lembrete que chega com a Mesinha atrás de outra janela leva até a mensagem.
    screen.home().invoke_open_channel(cartas);
    mesinha.set_awake(false);
    mesinha.heard_reminder(&json!({ "spaceId": 1, "channelId": geral, "messageId": cats, "threadId": null, "direct": false, "author": "Ana Clara", "body": "**olha** isso" }));
    assert!(alerted("Lembrete da mensagem de Ana Clara", "olha isso"));
    mesinha.open_alerted();
    mesinha.set_awake(true);
    screen.until("ir do lembrete à mensagem", |home| home.get_channel() == geral && marked(home, ":gato:"));

    screen.home().invoke_menu("person".into(), 2, 900.0, 200.0);
    screen.photo("menu-pessoa", 1440, 900);
    let labels: Vec<String> = screen.home().get_menu_items().iter().map(|item| item.label.into()).collect();
    for label in ["Perfil", "Mencionar", "Mensagem", "Iniciar chamada", "Adicionar nota", "Adicionar amigo", "Ignorar", "Bloquear", "Cargos", "Copiar usuário"] {
        assert!(labels.iter().any(|shown| shown == label), "falta {label}: {labels:?}");
    }
    // Fora da chamada, não há volume.
    assert!(!labels.iter().any(|label| label == "Volume"));
    let branch = labels.iter().position(|label| label == "Cargos").unwrap() as i32;
    screen.home().invoke_open_more(branch);
    assert_eq!((screen.home().get_menu_more(), screen.home().get_menu_more_items().row_data(0).unwrap().kind), (branch, 1));
    screen.photo("menu-pessoa-cargos", 1440, 900);
    let given = screen.home().get_menu_more_items().row_data(0).unwrap().on;
    for wanted in [!given, given] {
        screen.home().invoke_pick_more(0);
        assert!(screen.home().get_menu_open() && screen.home().get_menu_more_items().row_data(0).unwrap().on == wanted);
        screen.until("trocar o cargo", |home| !home.get_busy());
    }
    screen.home().invoke_close_menu();
    // Nota e ignorar valem só para quem fez.
    pick("person", 2, "Adicionar nota");
    screen.turn();
    screen.write("faz aniversário em maio");
    screen.press(Key::Return);
    screen.home().invoke_open_panel(Panel::Person, 2);
    assert_eq!(screen.home().get_note(), "faz aniversário em maio");
    screen.photo("pessoa-com-nota", 1100, 720);
    screen.home().invoke_close_panel();
    let hidden = |home: &Home| home.get_messages().iter().filter(|message| message.body.starts_with("Mensagem escondida")).count();
    pick("person", 2, "Ignorar");
    screen.until("esconder as mensagens dela", |home| hidden(home) > 0);
    screen.photo("ignorada", 1100, 720);
    pick("person", 2, "Parar de ignorar");
    screen.until("mostrar de novo", |home| hidden(home) == 0);
    screen.home().invoke_menu("space".into(), 1, 60.0, 90.0);
    screen.photo("menu-servidor", 1100, 720);
    screen.home().invoke_close_menu();
    screen.home().invoke_open_channel(geral);
    screen.until("voltar ao geral", |home| home.get_channel() == geral && home.get_loaded());

    // O quadro: busca pelo nome, preferidos na frente, figurinhas e GIFs.
    let folder = std::env::temp_dir().join(format!("mesinha-gifs-{}", std::process::id()));
    create_dir_all(&folder).unwrap();
    let dance = folder.join("danca.gif");
    std::fs::write(&dance, gif(320, 200, &[[240, 120, 40], [60, 160, 230], [90, 210, 120]])).unwrap();
    screen.home().set_still(false);
    mesinha.use_image("sticker:danca", &dance);
    screen.until("criar a figurinha", |home| home.get_stickers().row_count() == 1 && !home.get_busy());
    screen.turn();
    screen.photo("figurinhas-ajustes", 1100, 720);
    screen.click(1024.0, 684.0);
    screen.photo("quadro-emojis", 1100, 720);
    screen.write("fogo");
    assert_eq!(screen.home().get_palette().row_count(), 1);
    screen.photo("quadro-busca", 1100, 720);
    screen.press(Key::Return);
    assert_eq!(screen.home().get_draft(), "🔥");
    screen.home().set_draft("".into());
    screen.home().invoke_look_for_emoji("".into());
    // O emoji da reação e este já foram usados.
    let first: Vec<_> = screen.home().get_palette().iter().take(10).map(|item| (item.text.to_string(), item.top)).collect();
    assert!(first.iter().any(|(emoji, top)| emoji == "🔥" && *top == 0) && first.iter().any(|(emoji, top)| emoji == ":gato:" && *top == 0), "{first:?}");
    screen.home().invoke_send_sticker(false, "danca".into());
    screen.until("mandar a figurinha", |home| last(home).is_some_and(|message| message.sticker != 0 && message.sticker_moves));
    let moves = |home: &Home, key: String| {
        let color = |image: slint::Image| image.to_rgba8().map(|pixels| pixels.as_slice()[0]);
        let first = color(home.invoke_frame(key.as_str().into(), 0));
        first.is_some() && (0..200).any(|_| {
            screen.turn();
            sleep(Duration::from_millis(5));
            color(home.invoke_frame(key.as_str().into(), 0)) != first
        })
    };
    let stamp = last(&screen.home()).unwrap();
    let key = format!("figurinha:{}|{}|0", stamp.sticker, stamp.id);
    screen.photo("figurinha", 1100, 720);
    screen.until("a figurinha andar", |home| moves(home, key.clone()));

    // Um GIF anda na conversa, para com a janela atrás de outra e pode ser guardado.
    mesinha.add_paths(false, &[&dance]);
    screen.press(Key::Return);
    screen.until("mandar o GIF", |home| last(home).and_then(|message| message.files.row_data(0)).is_some_and(|file| file.moves && file.picture.size().width > 0));
    let sent = last(&screen.home()).unwrap();
    let file = sent.files.row_data(0).unwrap().id;
    let key = format!("{file}|{}|0", sent.id);
    screen.photo("gif", 1100, 720);
    screen.until("o GIF andar", |home| moves(home, key.clone()));
    mesinha.set_awake(false);
    assert_eq!(screen.home().invoke_frame(key.as_str().into(), 0).size().width, 0);
    mesinha.set_awake(true);
    screen.until("o GIF voltar a andar", |home| home.invoke_frame(key.as_str().into(), 0).size().width > 0);
    pick("message", sent.id, "Guardar GIF");
    screen.until("guardar o GIF", |home| home.get_gifs().row_data(0).is_some_and(|gif| gif.picture.size().width > 0));
    screen.home().invoke_send_gif(false, file.clone());
    screen.until("mandar o guardado", |home| last(home).is_some_and(|message| message.id > sent.id && message.files.row_count() == 1));

    // Encaminhar para outro canal, sem poder editar depois.
    pick("message", sent.id, "Encaminhar");
    screen.until("listar os lugares", |home| home.get_panel() == Panel::Forward && home.get_finds().row_count() > 1 && !home.get_busy());
    screen.write("cart");
    assert_eq!(screen.home().get_finds().row_count(), 1);
    screen.home().invoke_forward(0);
    screen.until("encaminhar", |home| home.get_finds().row_data(0).is_some_and(|place| place.done));
    screen.photo("encaminhar", 1100, 720);
    screen.home().invoke_close_panel();
    screen.home().invoke_open_channel(cartas);
    screen.until("achar no outro canal", |home| last(home).is_some_and(|message| message.forwarded && !message.can_edit && message.files.row_count() == 1));
    screen.photo("encaminhada", 1100, 720);
    screen.home().invoke_open_channel(geral);
    screen.until("voltar do outro canal", |home| home.get_channel() == geral && home.get_loaded());
    std::fs::remove_dir_all(folder).unwrap();

    // O próprio perfil e o dela.
    screen.home().invoke_open_panel(Panel::Me, 0);
    screen.home().invoke_pick_mode(2);
    screen.until("não ser perturbada", |home| home.get_my_mode() == 2 && !home.get_busy());
    screen.photo("perfil", 1100, 720);
    screen.home().invoke_pick_mode(0);
    screen.until("voltar a ficar disponível", |home| home.get_my_mode() == 0 && !home.get_busy());
    screen.home().invoke_save_me("dona".into(), "Fazendo café".into(), "Moro na casa amarela.".into());
    screen.until("salvar o perfil", |home| home.get_panel() == Panel::None && home.get_my_status() == "Fazendo café");
    ana.ask(Method::PATCH, "/api/me", json!({ "status": "Jogando truco", "bio": "Levo o gelo e o baralho para qualquer festa." }));
    screen.until("ver a frase dela", |home| home.get_members().iter().any(|member| member.detail == "Jogando truco"));
    screen.home().invoke_open_panel(Panel::Person, 2);
    screen.photo("pessoa-perfil", 1100, 720);
    screen.home().invoke_close_panel();

    // Personalizar: GIF na foto, capa, cores, moldura, enfeite, placa e fundo do app.
    let folder = std::env::temp_dir().join(format!("mesinha-visual-{}", std::process::id()));
    create_dir_all(&folder).unwrap();
    let (dance, art) = (folder.join("rosto.gif"), folder.join("arte.png"));
    std::fs::write(&dance, gif(200, 200, &[[240, 120, 40], [60, 160, 230], [90, 210, 120]])).unwrap();
    image::RgbImage::from_fn(900, 500, |x, y| image::Rgb([(x / 4) as u8, 40, (y / 2) as u8])).save(&art).unwrap();
    screen.home().set_still(false);
    screen.home().invoke_open_panel(Panel::Me, 0);
    mesinha.use_image("avatar", &dance);
    screen.until("pôr um GIF na foto", |home| home.invoke_lively(false, 1, 0) && !home.get_busy());
    mesinha.use_image("banner", &art);
    screen.until("pôr a capa", |home| home.invoke_pictured(3, 1, 0) && !home.get_busy());
    for (part, value) in [("top", 5), ("bottom", 8), ("ink", 6), ("font", 1), ("glow", 1), ("frame", 2), ("ring", 4), ("plate", 7)] {
        screen.home().invoke_wear(part.into(), value);
    }
    // Uma escolha atrás da outra vira um envio só, e a amiga recebe a última.
    screen.until("guardar o visual", |_| view::list(&ana.ask(Method::GET, "/api/spaces/1", Value::Null), "members").iter().any(|member| view::text(member, "look").contains("\"plate\":7")));
    let dress = screen.home().get_my_card().dress;
    assert_eq!((dress.font.as_str(), dress.frame, dress.ring, dress.plate, dress.inked, dress.glow), ("Segoe Script", code(1, OWN), code(3, OWN), find(Kind::Plate, 7).map(|(theme, color)| code(theme, color)).unwrap(), true, true));
    screen.photo("config-perfil", 1100, 1000);
    screen.photo("config-perfil-estreita", 800, 660);
    let key = "rosto:1:80@cartao";
    screen.until("a foto andar no cartão", |home| home.invoke_frame(key.into(), 0).size().width == 80);
    let looks = |look: Value| ana.ask(Method::PATCH, "/api/me", json!({ "look": look }));
    for (frame, name) in ["neon", "espinhos", "derretendo", "chamas", "cristais", "nuvens"].into_iter().enumerate() {
        looks(json!({ "top": "#1e3a8a", "bottom": "#0b0b0c", "ink": "#0ea5e9", "frame": frame + 1, "ring": frame + 1, "plate": 3, "font": 4 }));
        screen.home().invoke_open_panel(Panel::Person, 2);
        screen.until("ver o cartão dela", |home| home.get_person_card().dress.frame == code(frame, OWN));
        screen.photo(&format!("cartao-{name}"), 1100, 900);
    }
    // Cada tema por inteiro, no cartão dela.
    for name in ["Roseiral", "Gatinho", "Portal", "Caveira em chamas", "Pisca-pisca"] {
        let set = code(THEMES.iter().position(|theme| theme.name == name).unwrap(), 0);
        looks(json!({ "top": "#1e3a8a", "bottom": "#0b0b0c", "frame": set, "ring": set, "plate": set, "effect": set }));
        screen.until("ver o conjunto dela", |home| home.get_person_card().dress.effect == set);
        screen.photo(&format!("conjunto-{name}"), 1100, 900);
    }
    // A vitrine: prévia ao vivo, um conjunto de uma vez e tudo em movimento.
    screen.home().invoke_open_panel(Panel::Outfit, 0);
    let set = code(10, 0);
    screen.home().invoke_wear_set(set);
    let look = screen.home().get_look();
    assert_eq!((look.frame, look.ring, look.plate, look.effect), (set, set, set, set));
    screen.until("guardar o conjunto", |_| view::list(&ana.ask(Method::GET, "/api/spaces/1", Value::Null), "members").iter().any(|member| view::text(member, "look").contains(&format!("\"effect\":{set}"))));
    screen.window.set_size(PhysicalSize::new(1440, 900));
    (0..3).for_each(|_| screen.turn());
    for (shelf, name) in ["conjunto", "foto", "placa", "efeito", "moldura"].into_iter().enumerate() {
        screen.click(684.0 + 134.4 * (shelf as f32 + 0.5), 144.0);
        screen.photo(&format!("enfeites-{name}"), 1440, 900);
    }
    screen.photo("enfeites-estreita", 800, 660);
    screen.window.set_size(PhysicalSize::new(1440, 900));
    screen.turn();
    let (beat, tint) = (screen.home().get_beat(), slint::Color::from_rgb_u8(255, 0, 0));
    let drawn = |home: &Home| home.invoke_worn(3, set, 372.0, 420.0, 36.0, tint, 0).to_rgba8_premultiplied().unwrap();
    let before = drawn(&screen.home());
    screen.until("os enfeites andarem", |home| home.get_beat() > beat + 2);
    assert_eq!((before.width(), before.height()), (372, 420));
    // Quanto custa mostrar cada aba: a tela toda, e só o que mudou, como na janela de verdade.
    let reports = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/saida");
    create_dir_all(reports).unwrap();
    let mut report = String::new();
    assert!((5..40).contains(&mesinha.wearing()), "a vitrine desenha o que está fora da vista: {}", mesinha.wearing());
    screen.home().set_still(true);
    screen.until("os enfeites pararem", |home| { let beat = home.get_beat(); sleep(Duration::from_millis(120)); screen.turn(); home.get_beat() == beat });
    for (shelf, name) in ["conjunto", "foto", "placa", "efeito", "moldura", "perfil", "conversa"].into_iter().enumerate() {
        match shelf {
            5 => screen.home().invoke_open_panel(Panel::Me, 0),
            6 => screen.home().invoke_close_panel(),
            _ => screen.click(684.0 + 134.4 * (shelf as f32 + 0.5), 144.0),
        }
        // As trocas de cor e de aba terminam antes.
        for _ in 0..20 {
            screen.turn();
            screen.time(RepaintBufferType::NewBuffer);
            sleep(Duration::from_millis(20));
        }
        let least = |times: &mut dyn FnMut() -> f32| (0..8).map(|_| times()).fold(f32::MAX, f32::min);
        let beat = || { let home = screen.home(); home.set_beat(home.get_beat().wrapping_add(1)); };
        let whole = least(&mut || { screen.app.window().request_redraw(); screen.time(RepaintBufferType::NewBuffer) });
        let moved = least(&mut || { beat(); screen.time(RepaintBufferType::NewBuffer) });
        report += &format!("{name}: {whole:.1} ms a tela parada, {moved:.1} ms com os enfeites mudando\n");
    }
    // Andando de verdade, e refazendo só o que mudou, como na janela. Sem dormir: no Windows, um milésimo vira quinze.
    screen.home().set_still(false);
    screen.home().invoke_open_panel(Panel::Outfit, 0);
    screen.photo("enfeites-andando", 1440, 900);
    screen.time(RepaintBufferType::ReusedBuffer);
    let (start, first, mut draws, mut spent) = (Instant::now(), screen.home().get_beat(), 0, 0.0);
    while start.elapsed() < Duration::from_secs(3) {
        screen.turn();
        let time = screen.time(RepaintBufferType::ReusedBuffer);
        if time > 0.1 {
            draws += 1;
            spent += time;
        }
        std::thread::yield_now();
    }
    let beats = (screen.home().get_beat() - first) as f32 / start.elapsed().as_secs_f32();
    report += &format!("vitrine andando: {beats:.0} quadros dos enfeites por segundo, {:.1} ms para mostrar cada desenho\n", spent / draws.max(1) as f32);
    std::fs::write(format!("{reports}/enfeites.txt"), report).unwrap();
    let ring = screen.home().invoke_ring(1, 0);
    assert_eq!(ring.code, set);
    screen.home().invoke_wear_set(0);
    assert_eq!(screen.home().get_look().effect, 0);
    screen.until("tirar os enfeites", |home| home.invoke_ring(1, 0).code == 0);
    screen.home().invoke_close_panel();
    mesinha.use_wall(&art);
    screen.until("pôr o fundo", |home| home.get_wall() == 9 && home.get_wallpaper().size().width > 0);
    screen.photo("fundo-imagem", 1440, 900);
    screen.home().invoke_pick_wall(7);
    screen.until("trocar o fundo", |home| home.get_wall() == 7);
    screen.until("pintar o fundo", |home| home.get_wallpaper().size().width == 1440);
    screen.photo("fundo-eter", 1440, 900);
    screen.home().invoke_open_panel(Panel::Looks, 0);
    screen.photo("config-aparencia", 1100, 1000);
    screen.home().invoke_close_panel();
    screen.home().invoke_open_thread(last(&screen.home()).unwrap().id);
    screen.until("abrir o tópico sobre o fundo", |home| home.get_thread_loaded());
    screen.photo("fundo-topico-estreita", 800, 660);
    screen.home().invoke_close_thread();
    screen.home().invoke_close_panel();
    screen.home().invoke_pick_wall(0);
    screen.until("tirar o fundo", |home| home.get_wall() == 0 && home.get_wallpaper().size().width == 0);
    std::fs::remove_dir_all(folder).unwrap();

    // Atalhos: achar pelo nome e andar entre os canais.
    assert!(mesinha.shortcut(KeyCode::KeyK, (true, false, false)));
    screen.turn();
    screen.write("cart");
    assert_eq!(screen.home().get_finds().row_data(0).unwrap().label, "cartas");
    screen.photo("ir-para", 1100, 720);
    screen.press(Key::Return);
    screen.until("ir para o canal achado", |home| home.get_channel() == cartas && home.get_panel() == Panel::None);
    assert!(mesinha.shortcut(KeyCode::ArrowUp, (false, false, true)));
    screen.until("subir um canal", |home| home.get_channel() == geral && home.get_loaded());
    assert!(!mesinha.shortcut(KeyCode::KeyA, (true, false, false)));

    // Ajustes de som e de letra.
    screen.home().invoke_open_panel(Panel::Voice, 0);
    screen.home().invoke_tune("gate".into(), 40);
    screen.home().invoke_tune("microphone".into(), 130);
    assert_eq!((screen.home().get_gate(), screen.home().get_microphone_volume()), (40, 130));
    screen.home().invoke_tune("noise".into(), 1);
    assert_eq!(screen.home().get_noise(), 1);
    screen.home().invoke_tune("noise".into(), 2);
    screen.photo("ajustes-voz", 1100, 1300);
    // A marca no meio do caminho entre duas opções.
    screen.home().set_still(false);
    screen.home().invoke_pick_quality(2, 2);
    for _ in 0..6 {
        sleep(Duration::from_millis(30));
        screen.turn();
    }
    screen.home().invoke_pick_quality(2, 0);
    screen.photo("ajustes-voz-baixa", 1100, 720);
    screen.home().invoke_open_panel(Panel::Cues, 0);
    screen.home().invoke_toggle_cue(4);
    assert!(!screen.home().get_cues().row_data(4).unwrap().on);
    screen.home().invoke_pick_entrance(6);
    screen.until("escolher o som de entrada", |home| home.get_entrance() == 6 && !home.get_busy());
    screen.home().invoke_pick_entrance(0);
    screen.until("tirar o som de entrada", |home| home.get_entrance() == 0 && !home.get_busy());
    screen.photo("sons-de-aviso", 1100, 720);
    screen.home().invoke_close_panel();
    screen.home().invoke_pick_letter(3);
    screen.photo("letra-maior", 1100, 720);
    screen.home().invoke_pick_letter(1);

    // As configurações: cada parte do menu, e o que elas mudam na conversa.
    screen.home().invoke_open_panel(Panel::Account, 0);
    screen.until("listar os aparelhos", |home| home.get_sessions().row_count() == 1 && !home.get_busy());
    assert!(screen.home().get_sessions().row_data(0).unwrap().current);
    screen.photo("config-conta", 1100, 720);
    screen.home().set_old_password("errada demais".into());
    screen.home().set_new_password("outra senha longa".into());
    screen.home().invoke_change_password();
    screen.until("recusar a senha errada", |home| home.get_error() != "" && !home.get_busy());
    // Pelo menu ao lado.
    screen.click(100.0, 174.0);
    assert_eq!((screen.home().get_panel(), screen.home().get_error(), screen.home().get_old_password()), (Panel::Privacy, "".into(), "".into()));
    screen.home().invoke_pick_talk_from(1);
    screen.until("só amigos conversam", |home| home.get_talk_from() == 1 && !home.get_busy());
    screen.photo("config-privacidade", 1100, 720);
    screen.home().invoke_pick_talk_from(0);
    screen.until("todos conversam", |home| home.get_talk_from() == 0 && !home.get_busy());
    for (panel, name) in [(Panel::Reading, "conversa"), (Panel::Access, "acessibilidade"), (Panel::Streamer, "streamer"), (Panel::System, "windows"), (Panel::Keys, "atalhos")] {
        screen.home().invoke_open_panel(panel, 0);
        screen.photo(&format!("config-{name}"), 1100, 720);
    }
    screen.photo("config-atalhos-estreita", 800, 660);
    screen.home().invoke_choose_shortcut(0);
    assert!(mesinha.shortcut(KeyCode::KeyJ, (false, false, false)));
    assert_eq!(screen.home().get_choosing_shortcut(), 0);
    assert!(mesinha.shortcut(KeyCode::KeyJ, (true, false, false)));
    assert_eq!((screen.home().get_choosing_shortcut(), screen.home().get_shortcuts().row_data(0).unwrap().note), (-1, "Ctrl + J".into()));
    screen.home().invoke_close_panel();
    assert!(!mesinha.shortcut(KeyCode::KeyK, (true, false, false)) && mesinha.shortcut(KeyCode::KeyJ, (true, false, false)));
    assert_eq!(screen.home().get_panel(), Panel::Find);
    screen.home().invoke_reset_shortcuts();
    screen.home().invoke_close_panel();
    for option in ["compact", "no-photos", "contrast"] {
        screen.home().invoke_flip(option.into());
    }
    screen.photo("conversa-compacta", 1100, 720);
    for option in ["compact", "no-photos", "contrast"] {
        screen.home().invoke_flip(option.into());
    }
    screen.home().invoke_flip("streamer".into());
    mesinha.set_awake(false);
    ana.say(geral, "@dona isto não pode aparecer na live");
    screen.until("receber na live", |home| last_message(home).contains("na live"));
    mesinha.set_awake(true);
    screen.home().invoke_flip("streamer".into());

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
    screen.photo("amigos-estreita", 800, 660);
    app.global::<Theme>().set_look(4);
    screen.photo("amigos-tema", 1440, 900);
    app.global::<Theme>().set_look(0);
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
    screen.photo("conversa-direta", 1440, 900);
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
    screen.photo("lista-com-conversas", 1100, 720);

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
    screen.photo("grupo", 1440, 900);
    screen.photo("grupo-estreita", 800, 660);
    screen.home().invoke_open_panel(Panel::Group, group);
    screen.photo("grupo-ajustes", 1100, 720);
    screen.home().invoke_ask("kick".into(), 3);
    screen.home().invoke_confirm();
    screen.until("tirar do grupo", |home| home.get_panel() == Panel::Group && ties(home).len() == 2 && home.get_outside().row_count() == 2);
    screen.home().invoke_add_to_group(1);
    screen.until("adicionar de volta", |home| ties(home).len() == 3 && home.get_outside().row_count() == 1);
    screen.home().invoke_save("Praia".into(), 0);
    screen.until("mudar o nome do grupo", |home| home.get_channel_name() == "Praia" && home.get_panel() == Panel::None);

    // Chamada no canal de voz, como se a ligação direta tivesse falhado para alguém: vai pelo LiveKit. Aqui não há microfone nem câmera, e ela segue assim mesmo.
    screen.home().invoke_open_space(1);
    screen.until("voltar ao servidor", |home| home.get_space_ready() && !home.get_direct());
    let (geral, sala) = (channel(&screen.home(), "geral").unwrap().id, channel(&screen.home(), "Sala").unwrap().id);
    screen.home().invoke_open_channel(sala);
    screen.until("abrir o canal de voz", |home| home.get_channel() == sala && home.get_may_connect());
    screen.photo("chamada-vazia", 1100, 720);
    let (hers, letters) = ana.wire();
    let on = |channel: i32| json!({ "type": "voice", "state": { "channelId": channel, "camera": true, "screen": true } }).to_string();
    hers.send(on(sala)).unwrap();
    let relay = || hers.send(json!({ "type": "relay" }).to_string()).unwrap();
    relay();
    screen.until("mudar para o LiveKit", |_| ana.ask(Method::POST, &format!("/api/channels/{sala}/call"), Value::Null)["token"].is_string());
    let guest = ana.join_call(sala);
    screen.until("ver a amiga na chamada", |home| seats(home) == [("Ana Clara".into(), false, false)]);
    assert!(screen.home().get_channels().iter().any(|item| item.kind == "person" && item.name == "Ana Clara"));
    screen.photo("chamada-de-fora", 1100, 720);
    screen.home().invoke_join_call(sala);
    screen.until("entrar na chamada", |home| home.get_call_status() == 1 && seats(home).iter().any(|seat| seat.0 == "dona"));
    screen.until("avisar que falta microfone", |home| home.get_told().starts_with("Nenhum microfone") && home.get_muted());
    ana.talk(&guest);
    ana.film(&guest, TrackSource::Camera, 640, 360);
    // O status da chamada, a conversa ao lado dela e a medida da ligação.
    screen.home().invoke_open_panel(Panel::Status, sala);
    screen.turn();
    screen.write("Truco valendo o jantar");
    screen.photo("status-da-chamada", 1100, 720);
    screen.press(Key::Return);
    screen.until("mudar o status", |home| home.get_panel() == Panel::None && home.get_channel_status() == "Truco valendo o jantar");
    assert!(screen.home().get_channels().iter().any(|item| item.kind == "status" && item.name == "Truco valendo o jantar"));
    ana.say(sala, "Minha vez de dar as cartas");
    screen.until("avisar da conversa escondida", |home| home.get_chat_news());
    screen.home().invoke_show_beside(true);
    screen.until("abrir a conversa da sala", |home| last_message(home) == "Minha vez de dar as cartas" && !home.get_chat_news());
    screen.write("Não vale olhar");
    screen.press(Key::Return);
    screen.until("escrever na sala", |home| last(home).is_some_and(|message| message.body == "Não vale olhar"));
    screen.photo("chamada-com-conversa", 1440, 900);
    screen.photo("chamada-com-conversa-estreita", 800, 660);
    screen.home().invoke_show_beside(false);
    screen.until("medir pelo LiveKit", |home| home.get_call_level() != 0);
    screen.home().invoke_open_panel(Panel::Wires, 0);
    assert_eq!(screen.home().get_wires().row_data(0).unwrap().name, "Servidor de chamadas");
    screen.home().invoke_close_panel();
    let hears = |home: &Home| home.get_seats().iter().any(|seat| seat.person == 2 && seat.video && seat.speaking);
    screen.until("ver e ouvir a amiga", hears);
    screen.photo("chamada", 1440, 900);
    screen.photo("chamada-estreita", 800, 660);
    ana.film(&guest, TrackSource::Screenshare, 1280, 720);
    screen.until("ver a tela dela", |home| seats(home).first() == Some(&("Ana Clara".into(), true, true)));
    screen.photo("chamada-tela", 1440, 900);
    screen.photo("chamada-tela-estreita", 800, 660);
    app.global::<Theme>().set_look(1);
    screen.photo("chamada-tela-tema", 1440, 900);
    app.global::<Theme>().set_look(0);
    // Vista grande, a imagem vem maior.
    let small = screen.home().get_seats().row_data(0).unwrap().picture.size().width;
    screen.home().invoke_watch(2, true);
    screen.photo("chamada-video-grande", 1100, 720);
    screen.until("receber a tela maior", |home| home.get_watched().size().width > small);
    screen.photo("chamada-video-grande", 1100, 720);
    screen.press(Key::Escape);
    assert_eq!(screen.home().get_panel(), Panel::None);

    // O menu de quem está na chamada: volume, silenciar só para mim e a câmera.
    screen.home().invoke_menu("person".into(), 2, 500.0, 60.0);
    let place = |label: &str| screen.home().get_menu_items().iter().position(|item| item.label == label).unwrap_or_else(|| panic!("falta {label}")) as i32;
    assert_eq!((screen.home().get_menu_items().row_data(place("Volume") as usize).unwrap().kind, screen.home().get_menu_volume()), (2, 100));
    screen.home().invoke_change_menu_volume(140);
    let silence = place("Silenciar");
    screen.home().invoke_pick_menu(silence);
    assert!(screen.home().get_menu_open() && screen.home().get_menu_items().row_data(silence as usize).unwrap().on);
    screen.photo("menu-na-chamada", 1100, 800);
    screen.home().invoke_pick_menu(silence);
    screen.home().invoke_change_menu_volume(100);
    screen.home().invoke_close_menu();
    assert!(screen.home().get_call_time().contains(':'));

    // Volume, ajustes e sons.
    screen.home().invoke_open_panel(Panel::Volume, 2);
    screen.turn();
    screen.press(Key::RightArrow);
    assert_eq!(screen.home().get_volume(), 110);
    screen.photo("volume", 1100, 720);
    screen.press(Key::LeftArrow);
    screen.home().invoke_open_panel(Panel::Voice, 0);
    screen.turn();
    screen.photo("ajustes-de-voz", 1100, 720);
    screen.home().invoke_open_panel(Panel::About, 0);
    screen.photo("sobre", 1100, 720);
    screen.home().invoke_open_panel(Panel::Looks, 0);
    screen.photo("ajustes", 1100, 900);
    screen.home().invoke_pick_look(2);
    screen.home().invoke_pick_scene(3);
    assert_eq!((app.global::<Theme>().get_look(), screen.home().get_scene()), (2, 3));
    screen.photo("ajustes-uva", 1100, 900);
    screen.home().invoke_pick_look(0);
    screen.home().invoke_pick_scene(0);
    screen.home().invoke_open_panel(Panel::Sounds, 0);
    screen.home().invoke_play_sound(0);
    screen.photo("sons", 1100, 720);
    screen.home().invoke_close_panel();

    // Os outros sabem que ela está sem microfone e que parou de ouvir.
    let told = |field: &str, wanted: bool| {
        let voice = ana.ask(Method::GET, "/api/spaces/1", Value::Null)["voice"].clone();
        voice.as_array().unwrap().iter().any(|event| event["userId"] == 1 && event["state"][field] == wanted)
    };
    screen.until("contar que está sem microfone", |_| told("muted", true));
    screen.home().invoke_toggle_deaf();
    screen.until("parar de ouvir", |home| home.get_deafened() && told("deafened", true));
    screen.photo("sem-ouvir", 1100, 720);
    screen.home().invoke_toggle_microphone();
    screen.until("tentar falar de novo", |home| !home.get_deafened() && home.get_muted() && told("deafened", false));
    screen.home().invoke_toggle_camera();
    screen.until("avisar que falta câmera", |home| home.get_told().starts_with("Nenhuma câmera") && !home.get_camera_on());

    // A própria tela chega à amiga.
    screen.home().invoke_toggle_screen();
    screen.until("listar as telas", |home| home.get_sources().row_count() > 0);
    screen.until("ver a miniatura da tela", |home| home.get_sources().iter().any(|source| !source.window && source.picture.size().width > 0));
    screen.photo("mostrar-tela", 1100, 900);
    screen.photo("mostrar-tela-estreita", 800, 660);
    // Quem tocar depois passa, até a pessoa tirar.
    let later = |home: &Home| home.get_programs().iter().last().unwrap().on;
    assert!(later(&screen.home()));
    let last_row = screen.home().get_programs().row_count() as i32 - 1;
    screen.home().invoke_toggle_program(last_row);
    assert!(!later(&screen.home()));
    screen.home().invoke_toggle_program(last_row);
    screen.home().invoke_pick_screen(0);
    screen.until("mostrar a tela para a amiga", |home| home.get_screen_on() && guest.seen.lock().unwrap().screens.contains("1"));
    // A própria tela aparece na sala, e dá para tirar só de mim.
    let mine = ("dona".to_owned(), true, true);
    screen.until("ver a própria tela", |home| seats(home).contains(&mine));
    screen.photo("mostrando-a-tela", 1100, 720);
    screen.home().invoke_flip("no-own-screen".into());
    assert!(!seats(&screen.home()).iter().any(|seat| seat.0 == "dona" && seat.1) && screen.home().get_screen_on());
    screen.home().invoke_flip("no-own-screen".into());
    screen.until("ver a própria tela de novo", |home| seats(home).contains(&mine));
    // Jeitos de arrumar a sala: cada um pelo menu, o destaque e a troca de lugar.
    let organize = |label: &str| {
        screen.home().invoke_menu("stage".into(), 0, 500.0, 300.0);
        let index = screen.home().get_menu_items().iter().position(|item| item.label == label).unwrap_or_else(|| panic!("falta {label}"));
        screen.home().invoke_pick_menu(index as i32);
        screen.turn();
    };
    assert_eq!((screen.home().get_mains(), seats(&screen.home()).len()), (2, 4));
    screen.home().invoke_menu("stage".into(), 0, 500.0, 300.0);
    screen.photo("menu-organizar", 1100, 720);
    screen.home().invoke_close_menu();
    for (label, mains, name) in [("Grade", 0, "grade"), ("Destaque", 1, "destaque"), ("Destaque com faixa", 1, "ao-lado")] {
        organize(label);
        assert!(!screen.home().get_menu_open());
        assert_eq!(screen.home().get_mains(), mains);
        screen.photo(&format!("sala-{name}"), 1440, 900);
        screen.photo(&format!("sala-{name}-estreita"), 800, 660);
    }
    screen.home().invoke_pin(2, false);
    let order = |home: &Home| home.get_seats().iter().map(|seat| (seat.person, seat.screen)).collect::<Vec<_>>();
    assert_eq!((order(&screen.home())[0], screen.home().get_seats().row_data(0).unwrap().pinned), ((2, false), true));
    organize("Grade");
    let before = order(&screen.home());
    // Arrastar o primeiro lugar para cima do último, com o mouse.
    app.window().set_size(PhysicalSize::new(1440, 900));
    screen.turn();
    let (press, button) = (LogicalPosition::new(560.0, 250.0), PointerEventButton::Left);
    app.window().dispatch_event(WindowEvent::PointerMoved { position: press });
    app.window().dispatch_event(WindowEvent::PointerPressed { position: press, button });
    screen.point(800.0, 400.0);
    screen.point(1200.0, 600.0);
    screen.photo("sala-arrastando", 1440, 900);
    app.window().dispatch_event(WindowEvent::PointerReleased { position: LogicalPosition::new(1200.0, 600.0), button });
    (0..3).for_each(|_| screen.turn());
    let after = order(&screen.home());
    assert_eq!((after[0], after[3], screen.home().get_panel()), (before[3], before[0], Panel::None), "{before:?} {after:?}");
    organize("Automático");
    screen.home().invoke_open_programs();
    screen.photo("som-da-tela", 1100, 720);
    screen.home().invoke_close_panel();
    screen.home().invoke_toggle_screen();
    screen.until("parar de mostrar a tela", |home| !home.get_screen_on());

    // A chamada continua enquanto a pessoa lê outro canal.
    screen.home().invoke_open_channel(geral);
    screen.until("ler outro canal", |home| home.get_channel() == geral && home.get_loaded());
    screen.photo("barra-da-chamada", 1440, 900);
    screen.home().invoke_go_to_call();
    screen.until("voltar à chamada", |home| home.get_channel() == sala && hears(home));

    // Quem perde o acesso sai também do LiveKit.
    screen.home().invoke_open_panel(Panel::Channel, sala);
    let target = screen.home().get_rule_targets().iter().position(|name| name == "Ana Clara").unwrap();
    screen.home().invoke_pick_rule_target(target as i32);
    screen.home().invoke_set_rule(1, 2);
    screen.until("tirar a amiga da chamada", |home| guest.seen.lock().unwrap().out && seats(home).len() == 1);
    screen.home().invoke_close_panel();
    screen.home().invoke_leave_call();
    screen.until("sair da chamada", |home| home.get_call() == 0 && seats(home).is_empty());
    screen.home().invoke_open_channel(geral);
    screen.until("deixar o canal de voz", |home| home.get_channel() == geral && home.get_loaded());

    // Uma amiga liga na conversa a dois, com a Mesinha atrás de outra janela.
    mesinha.set_awake(false);
    hers.send(on(private)).unwrap();
    let seen = ana.stand_by(hers.clone(), letters);
    screen.until("tocar", |home| home.get_ringing() == private && home.get_ringer_name() == "Ana Clara");
    assert!(alerted("Ana Clara está ligando", "Abra a Mesinha para atender."));
    mesinha.set_awake(true);
    screen.photo("amiga-ligando", 1100, 720);
    screen.photo("amiga-ligando-estreita", 800, 660);
    screen.home().invoke_answer(true);
    screen.until("atender", |home| home.get_call() == private && home.get_stage() && home.get_call_status() == 1 && seats(home).len() == 2);
    // Direto de um computador ao outro: voz, câmera e tela, para os dois lados.
    screen.until("ver e ouvir direto", |home| hears(home) && seats(home).first() == Some(&("Ana Clara".into(), true, true)));
    screen.until("medir direto", |home| home.get_call_level() != 0);
    screen.home().invoke_open_panel(Panel::Wires, 0);
    assert_eq!(screen.home().get_wires().row_data(0).unwrap().name, "Ana Clara");
    screen.photo("ligacao", 1100, 720);
    screen.home().invoke_close_panel();
    screen.photo("chamada-direta", 1100, 720);
    screen.home().invoke_toggle_screen();
    screen.until("listar as telas de novo", |home| home.get_sources().row_count() > 0);
    screen.home().invoke_pick_screen(0);
    screen.until("mostrar a tela direto", |home| home.get_screen_on() && seen.lock().unwrap().screens.contains("1"));
    // A ligação direta falha para alguém: a chamada segue pelo LiveKit sem a pessoa fazer nada.
    relay();
    screen.until("trocar de caminho", |home| home.get_call_status() == 2);
    screen.photo("chamada-trocando", 1100, 720);
    screen.until("seguir pelo LiveKit", |home| home.get_call() == private && home.get_call_status() == 1);
    screen.home().invoke_show_stage(false);
    screen.until("voltar às mensagens", |home| !home.get_stage() && home.get_loaded());
    screen.photo("chamada-direta-mensagens", 1100, 720);
    screen.home().invoke_leave_call();
    // Ligar pelo menu abre a conversa a dois e já entra na chamada.
    screen.home().invoke_menu("person".into(), 2, 500.0, 300.0);
    let index = screen.home().get_menu_items().iter().position(|item| item.label == "Iniciar chamada").unwrap();
    screen.home().invoke_pick_menu(index as i32);
    screen.until("ligar pelo menu", |home| home.get_call() == private && home.get_stage() && home.get_call_status() == 1);
    screen.home().invoke_leave_call();
    drop(hers);
    screen.home().invoke_open_direct(group);
    screen.until("voltar ao grupo", |home| home.get_channel_name() == "Praia" && home.get_loaded());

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

    // Avisos: só com outra janela na frente, e o clique leva à conversa.
    screen.home().invoke_open_channel(geral);
    screen.until("abrir o geral", |home| home.get_channel() == geral && home.get_loaded());
    alerts.borrow_mut().clear();
    leo.say(geral, "Alguém em casa?");
    screen.until("ler na hora", |home| last_message(home) == "Alguém em casa?");
    screen.home().invoke_open_direct(chat);
    screen.until("abrir a conversa a dois", |home| home.get_direct() && home.get_loaded());
    mesinha.set_awake(false);
    leo.say(geral, "Cheguei no portão");
    screen.until("avisar", |_| alerted("Leo em geral, Quintal da Rua", "Cheguei no portão"));
    assert_eq!(alerts.borrow().len(), 1);
    mesinha.open_alerted();
    mesinha.set_awake(true);
    screen.until("ir do aviso à conversa", |home| home.get_channel() == geral && last_message(home) == "Cheguei no portão");
    screen.home().set_tray(true);
    screen.home().invoke_open_panel(Panel::Alerts, 0);
    screen.photo("avisos", 1100, 720);
    screen.home().invoke_set_alert(true, 3);
    screen.until("silenciar o canal", |home| home.get_quiet() && home.get_channel_alert() == 3);
    screen.home().invoke_close_panel();
    screen.photo("canal-silenciado", 1100, 720);
    mesinha.set_awake(false);
    leo.say(geral, "Ninguém me ouve");
    screen.until("receber sem aviso", |home| last_message(home) == "Ninguém me ouve");
    screen.home().invoke_set_alert(true, 0);
    screen.until("voltar a avisar", |home| !home.get_quiet());
    leo.say(geral, "E agora?");
    screen.until("avisar de novo", |_| alerted("Leo em geral, Quintal da Rua", "E agora?"));
    assert_eq!(alerts.borrow().len(), 2);
    mesinha.set_awake(true);

    // Fechar a janela deixa o programa ao lado do relógio, e ele conta isso na primeira vez.
    app.window().dispatch_event(WindowEvent::CloseRequested);
    assert_eq!(alerts.borrow().last().unwrap().0, "A Mesinha continua aberto");
    app.show().unwrap();
    mesinha.set_awake(true);

    // Moderação: silenciar e encerrar, desistir de expulsar, banir com motivo e perdoar.
    screen.home().invoke_open_panel(Panel::Person, 3);
    screen.turn();
    assert!(screen.home().get_may_mute() && screen.home().get_may_kick() && screen.home().get_may_ban());
    screen.photo("pessoa-moderacao", 1100, 720);
    screen.home().invoke_hush(1);
    screen.until("silenciar", |home| home.get_target_muted() != "");
    screen.photo("pessoa-em-silencio", 1100, 720);
    screen.home().invoke_hush(-1);
    screen.until("encerrar o silêncio", |home| home.get_target_muted() == "");
    screen.home().invoke_ask("expel".into(), 3);
    screen.photo("expulsar", 1100, 720);
    screen.press(Key::Escape);
    assert_eq!(screen.home().get_panel(), Panel::Person);
    screen.home().invoke_ask("ban".into(), 3);
    screen.turn();
    screen.write("Escondeu o baralho");
    screen.photo("banir", 1100, 720);
    screen.home().invoke_confirm();
    screen.until("banir", |home| home.get_panel() == Panel::None && !home.get_members().iter().any(|member| member.name == "Leo"));
    screen.home().invoke_open_panel(Panel::Bans, 0);
    screen.until("listar os banidos", |home| ledger(home).is_some_and(|rows| rows.len() == 1));
    assert_eq!(ledger(&screen.home()).unwrap()[0].note, "leo. Motivo: Escondeu o baralho");
    screen.photo("banidos", 1100, 720);
    screen.home().invoke_strike(0);
    screen.until("perdoar", |home| ledger(home).is_some_and(|rows| rows.is_empty()));
    screen.photo("banidos-vazio", 1100, 720);

    // Convites valendo: dá para cancelar.
    screen.home().invoke_open_panel(Panel::Invites, 0);
    screen.until("listar os convites", |home| ledger(home).is_some_and(|rows| rows.len() == 1));
    screen.photo("convites", 1100, 720);
    screen.home().invoke_strike(0);
    screen.until("cancelar o convite", |home| ledger(home).is_some_and(|rows| rows.is_empty()));

    // Webhook: publica pelo endereço, aparece marcado e para de funcionar ao ser apagado.
    screen.home().invoke_open_panel(Panel::Bots, 0);
    screen.until("listar os robôs", |home| ledger(home).is_some());
    assert_eq!(screen.home().get_jobs().row_data(1).unwrap(), "Webhook que só escreve em geral");
    screen.home().invoke_create_bot("Placar".into(), 1);
    screen.until("criar o webhook", |home| home.get_secret() != "" && ledger(home).is_some_and(|rows| rows.len() == 1));
    screen.photo("robos", 1100, 900);
    let address = screen.home().get_secret().to_string();
    let path = address.strip_prefix(server.1.as_str()).unwrap();
    probe.ask(Method::POST, path, json!({ "body": "Casa 3, visita 2" }));
    screen.until("publicar pelo webhook", |home| last(home).is_some_and(|message| message.bot && message.author == "Placar"));
    screen.home().invoke_close_panel();
    screen.photo("mensagem-de-robo", 1100, 720);
    screen.home().invoke_open_panel(Panel::Bots, 0);
    screen.until("listar o webhook", |home| ledger(home).is_some_and(|rows| rows.len() == 1));
    assert_eq!(screen.home().get_secret(), "");
    screen.home().invoke_strike(0);
    screen.photo("apagar-robo", 1100, 720);
    screen.home().invoke_confirm();
    screen.until("apagar o webhook", |home| home.get_panel() == Panel::Bots && ledger(home).is_some_and(|rows| rows.is_empty()));
    assert!(tasks.block_on(probe.0.call(Method::POST, path, json!({ "body": "oi" }))).is_err());

    screen.home().invoke_open_panel(Panel::Audit, 0);
    screen.until("ler o registro", |home| ledger(home).is_some_and(|rows| rows.len() > 5));
    assert_eq!(ledger(&screen.home()).unwrap()[0].title, "dona apagou o webhook Placar");
    screen.photo("registro", 1100, 720);
    screen.photo("registro-estreita", 800, 660);
    screen.home().invoke_close_panel();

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
    for (scene, name) in ["seda", "brasa", "aurora", "tinta", "reticula", "fios"].iter().enumerate() {
        screen.home().invoke_pick_scene(scene as i32);
        screen.photo(&format!("fundo-{name}"), 1440, 900);
    }
    screen.home().invoke_pick_scene(0);

    // Depois de atualizar, a versão nova abre já na conta. A sessão que ficou no disco serve uma vez.
    update::hand_over(&other.0.session().unwrap());
    mesinha.resume_session();
    screen.until("continuar na conta", |home| app.get_person() == "dona" && home.get_loaded());
    assert!(update::take_over().is_none());
    screen.home().invoke_leave();
    screen.until("sair da conta", |_| app.get_person() == "");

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

    // O painel por cima do jogo, durante ele e destravado.
    let pane = Overlay::new().unwrap();
    let over = pane.global::<Home>();
    over.on_portrait(|person, size, _| crate::art::portrait(person, size, true));
    over.on_initial(|name| view::initial(&name).into());
    over.set_call_title("Sala, Quintal da Rua".into());
    over.set_call_status(1);
    let person = |number: i32, name: &str, speaking: bool| crate::CrewItem { person: number, name: name.into(), speaking, muted: number == 4, live: number == 2 };
    pane.set_crew([person(1, "dona", false), person(2, "Ana Clara", true), person(3, "Leo", false), person(4, "Bia", false)].into());
    let line = |author: &str, body: &str| crate::LineItem { author: author.into(), color: view::color("#ff8593"), body: body.into() };
    pane.set_lines([line("Leo", "Rota 77 às nove?"), line("Ana Clara", "Tô dentro, e levo a Bia comigo se couber mais uma pessoa no carro.")].into());
    pane.set_chat_title("geral".into());
    pane.set_may_write(true);
    pane.set_notice_title("Leo em geral".into());
    pane.set_notice_body("Já estamos na largada, corre!".into());
    let place = |(on, pinned, right, bottom, x, y): Place| crate::PlaceItem { name: "Voz".into(), about: "Quem está falando na chamada".into(), on, pinned, right, bottom, x: x as f32, y: y as f32 };
    pane.set_places(PLACES.map(place).into());
    pane.show().unwrap();
    let window = windows.borrow().last().unwrap().clone();
    screen.photo_of(&window, "jogo", 1440, 900);
    pane.set_open(true);
    screen.photo_of(&window, "jogo-destravado", 1440, 900);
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

#[test]
fn voices_mix_with_their_own_volume_and_late_ones_catch_up() {
    let mut mixer = Mixer::default();
    // Um bloco só ainda espera: a internet pode atrasar o próximo.
    mixer.voice("a", 1, &[1000; BLOCK]);
    assert_eq!(mixer.block(), [0; BLOCK]);
    mixer.voice("a", 1, &[1000; BLOCK]);
    mixer.voice("b", 2, &[2000; 2 * BLOCK]);
    mixer.volume(2, 0.5);
    assert_eq!(mixer.block(), [2000; BLOCK]);
    // Somar não estoura, e quem não quer ouvir não ouve.
    mixer.volume(1, 2.0);
    mixer.voice("a", 1, &[30_000; BLOCK]);
    mixer.block();
    assert_eq!(mixer.block()[0], i16::MAX);
    mixer.voice("a", 1, &[1000; 2 * BLOCK]);
    mixer.deaf = true;
    assert_eq!(mixer.block(), [0; BLOCK]);
    mixer.deaf = false;
    // Uma voz muito atrasada pula para o presente.
    mixer.voice("a", 1, &[1; 20 * BLOCK]);
    mixer.hang_up("b");
    assert_eq!((0..5).filter(|_| mixer.block()[0] != 0).count(), 2);
}

#[test]
fn every_sound_of_the_panel_is_heard_and_ends() {
    let extra = ["entrar", "sair", "chamar"];
    for name in sound::SOUNDS.iter().map(|(name, _)| *name).chain(extra) {
        let samples = sound::tones(name, 0.2);
        let peak = samples.iter().map(|sample| sample.unsigned_abs()).max().unwrap();
        assert!((1500..20_000).contains(&peak), "{name}: {peak}");
        assert!(samples.len() < 2 * sound::RATE as usize, "{name}");
        let mut mixer = Mixer::default();
        mixer.effect(samples.clone());
        (0..=samples.len() / BLOCK).for_each(|_| drop(mixer.block()));
        assert_eq!(mixer.block(), [0; BLOCK], "{name}");
    }
}

#[test]
fn a_video_fits_where_it_appears_and_the_own_camera_is_a_mirror() {
    assert_eq!(shrink((1920, 1080), (640, 640)), (640, 360));
    assert_eq!(shrink((320, 180), (640, 640)), (320, 180));
    assert_eq!(shrink((1080, 1920), (300, 200)), (112, 200));
    let mut image = stripes(640, 360, 8);
    let plain = picture(&mut image, (320, 320), false);
    let mirror = picture(&mut image, (320, 320), true);
    assert_eq!((plain.width(), plain.height()), (320, 180));
    // O lado claro é o esquerdo; no espelho, o direito.
    let light = |pixels: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, x: usize| pixels.as_slice()[90 * 320 + x].g;
    assert!(light(&plain, 40) > light(&plain, 200) + 50);
    assert!(light(&mirror, 279) > light(&mirror, 119) + 50);
}

#[test]
fn voice_settings_survive_a_restart_and_a_broken_file() {
    let gadgets = Gadgets { microphone: "a".into(), speaker: String::new(), camera: "c".into() };
    let settings = Settings { gadgets, talk_key: 5, mute_key: 7, letter: 2, options: vec!["calm".into()], quality: Quality { camera: 0, screen: 0, pace: 2 }, shortcuts: ["F9", "", "a", "b", "c", "d"].map(String::from).into(), tuning: Tuning { microphone: 150, speaker: 40, board: 0, gate: 35, echo: false, noise: 1, silent: vec!["mudo".into()] }, volumes: [(7, 150), (9, 0)].into(), emojis: [("🔥".into(), 3)].into(), marks: [("hushed".into(), [7].into())].into(), notes: [(9, "mora longe".into())].into(), closes: true, explained: true, look: 3, scene: 5, stage: 3, wall: 9, dim: 55, no_overlay: true, places: Places([(false, true, true, false, 7, 0); 4]) };
    assert_eq!(Settings::read(&settings.text()), settings);
    assert_eq!(Settings::read("{quebrado"), Settings::default());
    // Quem escolheu a tela fluida na versão 80 continua com ela.
    assert_eq!(Settings::read(r#"{ "qualidadeTela": 2 }"#).quality, Quality { camera: 1, screen: 1, pace: 1 });
    assert_eq!(Settings::read(r#"{ "tecla": 9999, "volumes": { "x": 1, "3": 900 } }"#).volumes, [(3, 200)].into());
}

#[test]
fn the_gate_silences_what_is_low_only_after_the_end_of_the_word() {
    let tuning = Tuning { microphone: 50, gate: 50, noise: 0, ..Tuning::default() };
    let mut gate = Gate::default();
    let (loud, low) = ([8000i16; BLOCK], [200i16; BLOCK]);
    let mut pass = |from: [i16; BLOCK]| {
        let mut block = from;
        (gate.pass(&mut block, &tuning), block[0])
    };
    assert_eq!(pass(low).1, 0);
    assert_eq!(pass(loud), (100, 4000));
    assert_eq!(pass(low).1, 100);
    assert_eq!((0..40).map(|_| pass(low).1).last(), Some(0));
    // Sem corte, tudo passa.
    let mut block = low;
    Gate::default().pass(&mut block, &Tuning { noise: 0, ..Tuning::default() });
    assert_eq!(block, low);
}

#[test]
fn the_icon_by_the_clock_hears_clicks_and_a_second_copy_wakes_the_first() {
    let (taps, mut heard) = unbounded_channel();
    let icon = tray::start(taps).unwrap();
    // O Windows do GitHub não mostra avisos, nem os dele: aqui só se confere que nada quebra. A aparência se vê em um PC comum.
    icon.alert("Ana em geral, Quintal", "Cheguei! Trouxe a lista: pão, queijo e café.");
    icon.pretend(false);
    icon.pretend(true);
    assert!(tray::wake_open_one());
    let start = Instant::now();
    for wanted in [Tap::Open, Tap::Alert, Tap::Open] {
        let tap = loop {
            if let Ok(tap) = heard.try_recv() {
                break tap;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "o clique não chegou: {wanted:?}");
            sleep(Duration::from_millis(5));
        };
        assert_eq!(tap, wanted);
    }
    // Sem barra de tarefas não há o que conferir; só não pode quebrar.
    [3, 40, 0].into_iter().for_each(|count| icon.count(count));
    icon.remove();
}

#[test]
fn an_alert_is_cut_to_fit_without_breaking_an_emoji() {
    let mut place = [0u16; 6];
    tray::write(&mut place, "olá 🎲🎲");
    assert_eq!(String::from_utf16_lossy(&place), "olá \0\0");
    let mut place = [0u16; 7];
    tray::write(&mut place, "olá 🎲🎲");
    assert_eq!(String::from_utf16(&place).unwrap(), "olá 🎲\0");
}

#[test]
fn only_allowed_programs_are_heard_and_a_forbidden_one_never_leaks() {
    // O 1 abriu o 2 e o 3; o 3 abriu o 4.
    let parents = [(2, 1), (3, 1), (4, 3)].into();
    let heard = |sounding: &[(u32, bool)]| plan(sounding, &parents);
    assert_eq!(heard(&[(2, true), (4, false)]), [2]);
    // Capturar o 1 traria o som do 4, que não pode.
    assert_eq!(heard(&[(1, true), (2, true), (4, false)]), [2]);
    // Podendo todos, o 1 já traz o 4: não vem em dobro.
    assert_eq!(heard(&[(4, true), (1, true)]), [1]);
    assert!(plan(&[(5, true), (6, false)], &[(5, 6), (6, 5)].into()).is_empty());

    let allowed = Allowed { chosen: [("jogo".into(), true), ("musica".into(), false)].into(), others: false };
    assert!(allowed.passes("jogo") && !allowed.passes("musica") && !allowed.passes("outro"));
    // Listar não pode quebrar nem em um computador sem som.
    let own = std::env::current_exe().unwrap();
    assert!(programs().iter().all(|program| !program.name.is_empty() && std::path::Path::new(&program.path) != own));
}

#[test]
fn every_sound_asks_for_the_same_quality_and_videos_do_not_change() {
    let sound = |mid: usize| format!("m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:{mid}\r\na=rtpmap:111 opus/48000/2\r\na=fmtp:111 minptime=10\r\n");
    let video = "m=video 9 UDP/TLS/RTP/SAVPF 96\r\na=mid:1\r\na=rtpmap:96 VP8/90000\r\na=fmtp:96 x=1\r\n";
    let richer = mesh::richer(&format!("v=0\r\n{}{video}{}", sound(mesh::VOICE), sound(mesh::SOUND)));
    // Pedidos diferentes com o mesmo número derrubam a ligação.
    assert_eq!(richer.matches("a=fmtp:111 stereo=1;maxaveragebitrate=128000;minptime=10\r\n").count(), 2);
    assert!(richer.contains(video));
}

#[test]
fn the_screen_sound_arrives_directly_and_only_while_it_is_on() {
    let tasks = Runtime::new().unwrap();
    let heard = tasks.block_on(async {
        let (letters_a, mut from_a) = unbounded_channel();
        let (letters_b, mut from_b) = unbounded_channel();
        let (notes_a, mut noted_a) = unbounded_channel();
        let (notes_b, mut noted_b) = unbounded_channel();
        let usual = Quality { camera: 1, screen: 1, pace: 0 };
        let (mut a, mut b) = (Mesh::new(1, usual, notes_a, letters_a), Mesh::new(2, usual, notes_b, letters_b));
        let sound = a.sound.clone();
        tokio::spawn(async move {
            let tones = sound::tones("corneta", 0.8);
            let mut clock = interval(Duration::from_millis(10));
            for block in tones.chunks_exact(BLOCK).cycle() {
                clock.tick().await;
                let frame = AudioFrame { data: block.into(), sample_rate: sound::RATE, num_channels: 1, samples_per_channel: BLOCK as u32 };
                let _ = sound.capture_frame(&frame).await;
            }
        });
        a.people([2].into_iter()).await;
        b.people([1].into_iter()).await;
        let (loud, mut levels) = unbounded_channel();
        let mut on = false;
        let mut early = 0;
        let mut wait = interval(Duration::from_millis(100));
        for turn in 0..200 {
            loop {
                tokio::select! {
                    Some((_, letter)) = from_a.recv() => drop(b.read(1, &letter).await),
                    Some((_, letter)) = from_b.recv() => drop(a.read(2, &letter).await),
                    Some(note) = noted_a.recv() => drop(a.note(note).await),
                    Some(note) = noted_b.recv() => if let Some(Step::Track(1, mesh::SOUND, MediaStreamTrack::Audio(track))) = b.note(note).await {
                        let loud = loud.clone();
                        tokio::spawn(async move {
                            let mut voice = NativeAudioStream::new(track, sound::RATE as i32, 1);
                            while let Some(frame) = voice.next().await {
                                let peak = frame.data.iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0);
                                if peak > 1000 && loud.send(peak).is_err() {
                                    return;
                                }
                            }
                        });
                    },
                    _ = wait.tick() => break,
                }
            }
            let mut count = 0;
            while levels.try_recv().is_ok() {
                count += 1;
            }
            if !on {
                early += count;
            } else if count > 0 {
                return (early, true);
            }
            // Três segundos de ligação sem o som ligado, e então liga.
            if turn == 30 {
                on = true;
                a.turn(mesh::SOUND, true);
            }
        }
        (early, false)
    });
    assert_eq!(heard, (0, true));
}

/// Quantas imagens por segundo chegam ao outro computador, com os dois neste mesmo.
async fn frames_that_arrive(quality: Quality) -> f32 {
    let ((width, height), frames, _) = quality.shared();
    let (letters_a, mut from_a) = unbounded_channel();
    let (letters_b, mut from_b) = unbounded_channel();
    let (notes_a, mut noted_a) = unbounded_channel();
    let (notes_b, mut noted_b) = unbounded_channel();
    let (mut a, mut b) = (Mesh::new(1, quality, notes_a, letters_a), Mesh::new(2, quality, notes_b, letters_b));
    let screen = a.screen.clone();
    a.people([2].into_iter()).await;
    b.people([1].into_iter()).await;
    a.turn(mesh::SCREEN, true);
    let film = tokio::spawn(async move {
        let reel: Vec<_> = (0..16).map(|step| stripes(width, height, step * 8)).collect();
        let mut clock = interval(Duration::from_secs(1) / frames);
        for step in 0usize.. {
            clock.tick().await;
            let (from, mut image) = (&reel[step % reel.len()], I420Buffer::new(width, height));
            let ((y, u, v), (to_y, to_u, to_v)) = (from.data(), image.data_mut());
            (to_y.copy_from_slice(y), to_u.copy_from_slice(u), to_v.copy_from_slice(v));
            screen.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, image));
        }
    });
    let count = Arc::new(Mutex::new(Vec::new()));
    let end = tokio::time::sleep(Duration::from_secs(14));
    tokio::pin!(end);
    loop {
        tokio::select! {
            Some((_, letter)) = from_a.recv() => drop(b.read(1, &letter).await),
            Some((_, letter)) = from_b.recv() => drop(a.read(2, &letter).await),
            Some(note) = noted_a.recv() => drop(a.note(note).await),
            Some(note) = noted_b.recv() => if let Some(Step::Track(1, mesh::SCREEN, MediaStreamTrack::Video(track))) = b.note(note).await {
                let count = count.clone();
                tokio::spawn(async move {
                    let mut video = NativeVideoStream::new(track);
                    while video.next().await.is_some() {
                        count.lock().unwrap().push(Instant::now());
                    }
                });
            },
            _ = &mut end => break,
        }
    }
    film.abort();
    // Os últimos cinco segundos: antes disso, a ligação ainda está descobrindo quanto a internet aguenta.
    let recent = count.lock().unwrap().iter().filter(|at| at.elapsed() < Duration::from_secs(5)).count();
    recent as f32 / 5.0
}

#[test]
fn the_screen_arrives_at_the_chosen_pace() {
    let tasks = Runtime::new().unwrap();
    let mut lines = String::new();
    // Um de cada vez: juntos, um roubaria o processador do outro.
    for (screen, pace) in [(0, 1), (0, 2), (1, 2)] {
        let quality = Quality { camera: 1, screen, pace };
        let ((_, height), frames, _) = quality.shared();
        let arrived = tasks.block_on(frames_that_arrive(quality));
        lines += &format!("{height}p a {frames}: chegaram {arrived:.1} por segundo\n");
        // O computador do GitHub não tem placa de vídeo; aqui só não pode ficar parado.
        assert!(arrived > 5.0, "{lines}");
    }
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/telas");
    create_dir_all(folder).unwrap();
    std::fs::write(format!("{folder}/quadros.txt"), lines).unwrap();
}

/// Energia média, em decibéis.
fn loudness(samples: &[i16]) -> f64 {
    10.0 * (samples.iter().map(|sample| f64::from(*sample).powi(2)).sum::<f64>() / samples.len() as f64 + 1e-3).log10()
}

/// Quanto do que saiu é a fala original, em decibéis, no atraso em que as duas mais combinam.
fn fidelity(speech: &[i16], out: &[i16]) -> f64 {
    let dot = |a: &[i16], b: &[i16]| a.iter().zip(b).map(|(a, b)| f64::from(*a) * f64::from(*b)).sum::<f64>();
    let of = |lag: usize| {
        let (speech, out) = (&speech[..speech.len() - lag], &out[lag..]);
        let same = dot(speech, out).powi(2) / (dot(speech, speech) * dot(out, out)).max(1.0);
        10.0 * (same / (1.0 - same).max(1e-9)).log10()
    };
    (0..BLOCK * 4).step_by(8).map(of).fold(f64::MIN, f64::max)
}

/// Passa uma fala com barulho por cada redução de ruído e mede o que sobrou. Os áudios ficam guardados para ouvir.
#[test]
fn the_isolated_voice_keeps_the_speech_and_drops_keyboard_and_fan() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/saida");
    create_dir_all(folder).unwrap();
    let spoken = std::env::temp_dir().join(format!("mesinha-fala-{}.wav", std::process::id()));
    // Uma das vozes do próprio Windows.
    let script = format!(
        "Add-Type -AssemblyName System.Speech; $v = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
         $f = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, 'Sixteen', 'Mono'); $v.SetOutputToWaveFile('{}', $f); \
         $v.Speak('Good evening everyone, who is bringing the cards to the table tonight? I can bring some bread and cheese, and my brother has the music.'); $v.Dispose()",
        spoken.display()
    );
    let made = Command::new("powershell").args(["-NoProfile", "-Command", &script]).status().unwrap();
    assert!(made.success(), "o Windows não falou");
    let voice = memo::sounds(&std::fs::read(&spoken).unwrap()).unwrap();
    std::fs::remove_file(spoken).unwrap();
    // Dois segundos só de barulho antes, para os dois jeitos se ajustarem, e dois depois.
    let quiet = sound::RATE as usize * 2;
    let mut speech = vec![0i16; quiet];
    speech.extend(&voice);
    speech.resize((speech.len() + quiet).next_multiple_of(BLOCK), 0);
    let mut seed = 7u32;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0
    };
    // O ventilador é um chiado grave que não para; o teclado, estalos curtos a cada 90 a 210 ms.
    let (mut low, mut key, mut next) = (0.0f64, 0.0f64, 0usize);
    let noisy: Vec<i16> = speech.iter().enumerate().map(|(at, sample)| {
        low = low * 0.97 + random() * 0.03;
        if at >= next {
            key = 1.0;
            next = at + 4320 + ((random() + 1.0) * 2880.0) as usize;
        }
        key *= 0.994;
        (f64::from(*sample) * 0.6 + low * 9000.0 + random() * key * 5000.0) as i16
    }).collect();
    let (from, to) = (quiet, quiet + voice.len());
    let rest = quiet / 2..quiet;
    let mut report = format!("com barulho: fala {:.1} dB, sobra entre falas {:.1} dB\n", fidelity(&speech[from..to], &noisy[from..to]), loudness(&noisy[rest.clone()]));
    let mut kept = vec![("ruido-antes", noisy.clone())];
    let mut found = Vec::new();
    for (name, noise) in [("ruido-leve", 1), ("ruido-voz-isolada", sound::ISOLATED)] {
        let tuning = Tuning { noise, ..Tuning::default() };
        let (echo, mut gate, mut out) = (sound::echo(&tuning), Gate::default(), Vec::new());
        let start = Instant::now();
        for block in noisy.chunks_exact(BLOCK) {
            let mut block = block.to_vec();
            sound::locked(&echo).process_stream(&mut block, sound::RATE as i32, 1).unwrap();
            gate.pass(&mut block, &tuning);
            out.extend(block);
        }
        let cost = start.elapsed().as_secs_f64() * 100.0 / (noisy.len() as f64 / f64::from(sound::RATE));
        // Comparada com a fala, a sobra não depende do volume automático.
        let gap = loudness(&out[from..to]) - loudness(&out[rest.clone()]);
        found.push((fidelity(&speech[from..to], &out[from..to]), gap, cost));
        report += &format!("{name}: fala {:.1} dB, entre falas {gap:.1} dB abaixo dela, {cost:.2}% de um núcleo\n", found.last().unwrap().0);
        kept.push((name, out));
    }
    for (name, samples) in kept {
        let small: Vec<i16> = samples.chunks_exact(3).map(|three| (three.iter().map(|sample| i32::from(*sample)).sum::<i32>() / 3) as i16).collect();
        std::fs::write(format!("{folder}/{name}.wav"), memo::pack(&small)).unwrap();
    }
    std::fs::write(format!("{folder}/voz.txt"), &report).unwrap();
    let ((light, _, _), (isolated, gap, cost)) = (found[0], found[1]);
    assert!(isolated > light && gap > 30.0 && cost < 10.0, "{report}");
}
