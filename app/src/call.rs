//! A chamada em si: manda o microfone, a câmera e a tela, e recebe o que os outros mandam.
//! Vai direto de um computador ao outro (`mesh`) ou, se isso falhar para alguém, pelo LiveKit.
//! Corre fora da janela e conversa com ela por `Order` e `News`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::Stream;
use futures_util::StreamExt;
use livekit::options::{TrackPublishOptions, VideoEncoding};
use livekit::prelude::{
    LocalAudioTrack, LocalTrack, LocalTrackPublication, LocalVideoTrack, Participant, RemoteTrack, RemoteTrackPublication, TrackKind, TrackSource,
};
use livekit::track::VideoQuality;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::media_stream_track::MediaStreamTrack;
use livekit::webrtc::stats::RtcStats;
use livekit::webrtc::native::yuv_helper::{i420_to_abgr, nv12_to_i420};
use livekit::webrtc::video_frame::{I420Buffer, VideoBuffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::NativeVideoStream;
use livekit::{DisconnectReason, Room, RoomEvent, RoomOptions};
use serde_json::Value;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};

use crate::camera::{self, Shot, Switch};
use crate::keys;
use crate::mesh::{self, Mesh, Step};
use crate::programs::{self, Allowed};
use crate::screen::{self, Source};
use crate::sound::{self, BLOCK, Echo, Gate, Mixer, RATE, SOUNDS, Tuning, locked};

/// Uma tela maior que isto é reduzida antes de sair.
pub const LARGEST: (u32, u32) = (1920, 1080);

/// Volume a partir do qual a pessoa conta como falando, e por quanto tempo depois dele.
const LOUD: i64 = 500;
const LINGER: Duration = Duration::from_millis(350);

/// Intervalo entre as imagens da própria tela na sala: 15 por segundo bastam para conferir.
const GLANCE: Duration = Duration::from_millis(66);
/// Batidas entre uma medida da ligação e outra: 3 segundos.
const MEASURE: u32 = 30;

/// Como está a ligação com alguém.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Line {
    /// Ida e volta, em milésimos de segundo.
    pub ping: i32,
    /// Pacotes perdidos desde a última medida, em por cento.
    pub lost: i32,
}

impl Line {
    /// 1 boa, 2 razoável e 3 ruim.
    pub fn level(self) -> i32 {
        match self {
            Line { ping: ..=120, lost: ..=2 } => 1,
            Line { ping: ..=250, lost: ..=8 } => 2,
            _ => 3,
        }
    }

    /// `before`: pacotes que já tinham chegado e que já tinham se perdido.
    pub fn read(stats: &[RtcStats], before: &mut (u64, i64)) -> Option<Line> {
        // Depois de trocar de caminho, o antigo continua na lista: vale o que recebeu por último.
        let paths = stats.iter().filter_map(|stat| if let RtcStats::CandidatePair(pair) = stat { Some(&pair.candidate_pair) } else { None });
        let path = paths.filter(|pair| pair.nominated).max_by(|a, b| a.last_packet_received_timestamp.total_cmp(&b.last_packet_received_timestamp))?;
        let media = stats.iter().filter_map(|stat| if let RtcStats::InboundRtp(media) = stat { Some(&media.received) } else { None });
        let now = media.fold((0, 0), |(arrived, lost), media| (arrived + media.packets_received, lost + media.packets_lost));
        let (arrived, lost) = (now.0.saturating_sub(before.0) as i64, (now.1 - before.1).max(0));
        *before = now;
        Some(Line { ping: (path.current_round_trip_time * 1000.0).round() as i32, lost: (lost * 100 / (arrived + lost).max(1)) as i32 })
    }
}

/// Como outra pessoa está na chamada, pelo que o servidor conta.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shown {
    pub muted: bool,
    pub camera: bool,
    pub screen: bool,
}

/// Vídeo na chamada: de quem é, e se é a tela ou a câmera.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub person: i64,
    pub screen: bool,
}

/// O que a janela pede.
#[derive(Debug)]
pub enum Order {
    Muted(bool),
    Deafened(bool),
    Camera(bool),
    Screen(Option<Source>),
    /// Que programas os outros ouvem junto com a tela inteira.
    Allow(Allowed),
    Volume(i64, f32),
    /// Tecla de falar; 0 deixa o microfone sempre aberto.
    TalkKey(i32),
    /// Volumes, corte de eco e sons de aviso.
    Tune(Tuning),
    /// Vale na próxima vez que a câmera ou a tela ligar.
    Quality(Quality),
    /// Microfone, alto-falante ou câmera mudou.
    Gadgets(Gadgets),
    /// Se os vídeos estão na tela agora. Fora dela, nem são baixados.
    Watching(bool),
    Sound(String),
    /// Quem mais está na chamada.
    People(HashMap<i64, Shown>),
    /// A pessoa saiu, ou foi tirada: desliga dela na hora.
    Left(i64),
    /// Recado de outro computador da chamada.
    Letter(i64, Value),
}

/// O que a chamada conta à janela.
#[derive(Debug)]
pub enum News {
    On,
    Reconnecting,
    Back,
    Speaking(HashSet<i64>),
    /// Há uma imagem nova em `Sight`.
    Frame(Key),
    /// O vídeo acabou.
    Gone(Key),
    Camera(bool),
    Screen(bool),
    /// O microfone não abriu: a pessoa está calada.
    Muted,
    /// Algo não deu certo, mas a chamada continua.
    Trouble(String),
    Over(String),
    /// Recado para o computador de outra pessoa.
    Letter(i64, Value),
    /// A ligação direta com a pessoa não funcionou.
    Stuck(i64),
    /// A ligação com cada pessoa. Pelo LiveKit é uma só, com o número 0.
    Lines(HashMap<i64, Line>),
}

/// Aparelhos escolhidos; vazio é o padrão do Windows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gadgets {
    pub microphone: String,
    pub speaker: String,
    pub camera: String,
}

/// Escolhas da pessoa, na ordem em que aparecem na tela.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    /// 480p ou 720p.
    pub camera: i32,
    /// 720p ou 1080p.
    pub screen: i32,
    /// 15, 30 ou 60 imagens da tela por segundo.
    pub pace: i32,
}

impl Quality {
    /// Tamanho, imagens por segundo e quanto usa da internet, em bits por segundo.
    pub fn shared(self) -> ((u32, u32), u32, u64) {
        let small = self.screen == 0;
        let (frames, most) = match (self.pace, small) {
            (0, true) => (15, 1_500_000),
            (0, false) => (15, 2_500_000),
            (1, true) => (30, 2_500_000),
            (1, false) => (30, 5_000_000),
            (_, true) => (60, 4_000_000),
            (_, false) => (60, 8_000_000),
        };
        (if small { (1280, 720) } else { LARGEST }, frames, most)
    }

    pub fn filmed(self) -> ((u32, u32), u64) {
        if self.camera == 0 { ((640, 480), 500_000) } else { ((1280, 720), 1_200_000) }
    }
}

pub struct Setup {
    pub me: i64,
    /// Endereço e passe do LiveKit. Sem eles, a chamada é direta.
    pub relay: Option<(String, String)>,
    pub people: HashMap<i64, Shown>,
    pub speak: bool,
    pub muted: bool,
    pub talk_key: i32,
    pub volumes: HashMap<i64, f32>,
    pub gadgets: Gadgets,
    pub tuning: Tuning,
    pub quality: Quality,
    pub allowed: Allowed,
}

/// Última imagem de cada vídeo e o tamanho em que ela aparece.
#[derive(Default)]
pub struct Sight {
    frames: Mutex<HashMap<Key, SharedPixelBuffer<Rgba8Pixel>>>,
    fits: Mutex<HashMap<Key, (u32, u32)>>,
    /// Pessoas de quem a câmera não aparece.
    pub blind: Mutex<HashSet<i64>>,
    /// A pessoa quer ver a própria tela, e a sala está à vista.
    pub own: AtomicBool,
}

impl Sight {
    pub fn take(&self, key: Key) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
        locked(&self.frames).remove(&key)
    }

    pub fn fit(&self, key: Key, size: (u32, u32)) {
        locked(&self.fits).insert(key, size);
    }

    fn size(&self, key: Key) -> (u32, u32) {
        locked(&self.fits).get(&key).copied().unwrap_or((320, 180))
    }

    fn shut(&self, key: Key) -> bool {
        !key.screen && locked(&self.blind).contains(&key.person)
    }

    /// Devolve se a janela já tinha buscado a anterior.
    fn put(&self, key: Key, picture: SharedPixelBuffer<Rgba8Pixel>) -> bool {
        locked(&self.frames).insert(key, picture).is_none()
    }

    fn drop_key(&self, key: Key) {
        locked(&self.frames).remove(&key);
    }
}

/// Maior tamanho par que cabe em `inside` sem esticar nem aumentar.
pub fn shrink((width, height): (u32, u32), inside: (u32, u32)) -> (u32, u32) {
    let scale = (inside.0 as f64 / width as f64).min(inside.1 as f64 / height as f64).min(1.0);
    let even = |side: u32| ((side as f64 * scale).round() as u32 & !1).max(2);
    (even(width), even(height))
}

/// A imagem no tamanho em que vai aparecer. A própria câmera aparece como em um espelho.
pub fn picture(image: &mut I420Buffer, inside: (u32, u32), mirror: bool) -> SharedPixelBuffer<Rgba8Pixel> {
    let (width, height) = shrink((image.width(), image.height()), inside);
    let scaled;
    let image = if (width, height) == (image.width(), image.height()) {
        &*image
    } else {
        scaled = image.scale(width as i32, height as i32);
        &scaled
    };
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let ((y, u, v), (stride_y, stride_u, stride_v)) = (image.data(), image.strides());
    i420_to_abgr(y, stride_y, u, stride_u, v, stride_v, pixels.make_mut_bytes(), width * 4, width as i32, height as i32);
    if mirror {
        pixels.make_mut_slice().chunks_exact_mut(width as usize).for_each(<[_]>::reverse);
    }
    pixels
}

fn person(identity: &str) -> i64 {
    identity.parse().unwrap_or(0)
}

/// O que as linhas de execução daqui contam à chamada.
enum Inside {
    CameraLost(String),
    ScreenLost(String),
    /// O aparelho de som sumiu.
    MicrophoneLost,
    SpeakerLost,
    /// O Windows não deixou ouvir os programas.
    SoundRefused,
}

/// O som dos programas, que sai junto com a tela.
struct Playing {
    publication: Option<LocalTrackPublication>,
    allowed: Arc<Mutex<Allowed>>,
    /// Mostra a tela inteira: segue a escolha da pessoa, e não o programa de uma janela.
    whole: bool,
    _switch: Switch,
}

/// Vídeo que sai daqui.
struct Sending {
    /// Só pelo LiveKit.
    publication: Option<LocalTrackPublication>,
    switch: Switch,
}

enum Link {
    Relay(Room),
    Direct(Mesh),
}

/// Quem falou alto há pouco.
type Loud = Arc<Mutex<HashMap<i64, Instant>>>;

fn hear_level(loud: &Loud, person: i64, samples: &[i16]) {
    let level = samples.iter().map(|sample| (*sample as i64).pow(2)).sum::<i64>() / samples.len().max(1) as i64;
    if level > LOUD * LOUD {
        locked(loud).insert(person, Instant::now());
    }
}

struct Call {
    link: Link,
    people: HashMap<i64, Shown>,
    /// Pessoa e mídia que ela desligou: o que chegar por ali não toca.
    quiet: Arc<Mutex<HashSet<(i64, usize)>>>,
    allowed: Allowed,
    shared: Option<Playing>,
    loud: Loud,
    speaking: HashSet<i64>,
    shaky: bool,
    /// Pacotes de cada ligação na última medida.
    counted: Arc<Mutex<HashMap<i64, (u64, i64)>>>,
    me: i64,
    speak: bool,
    gadgets: Gadgets,
    quality: Quality,
    news: UnboundedSender<News>,
    sight: Arc<Sight>,
    inside: UnboundedSender<Inside>,
    mixer: Arc<Mutex<Mixer>>,
    echo: Echo,
    tuning: Arc<Mutex<Tuning>>,
    speaker: Option<Stream>,
    microphone: Option<Stream>,
    /// Se a voz sai agora: sempre, ou só com a tecla apertada.
    open: Arc<AtomicBool>,
    voice: Option<(NativeAudioSource, Option<LocalTrackPublication>)>,
    muted: bool,
    camera: Option<Sending>,
    screen: Option<Sending>,
    watching: bool,
    playing: HashMap<String, JoinHandle<()>>,
}

/// Abrir aparelhos demora; não pode parar o resto da chamada.
async fn aside<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    spawn_blocking(work).await.unwrap_or_else(|_| Err("O aparelho não respondeu.".into()))
}

impl Call {
    fn tell(&self, news: News) {
        // Falha só se a janela já fechou.
        let _ = self.news.send(news);
    }

    async fn open_speaker(&mut self) {
        self.speaker = None;
        let (wanted, mixer, echo, inside) = (self.gadgets.speaker.clone(), self.mixer.clone(), self.echo.clone(), self.inside.clone());
        let broken = move || drop(inside.send(Inside::SpeakerLost));
        match aside(move || sound::open_speaker(&wanted, mixer, Some(echo), broken)).await {
            Ok(speaker) => self.speaker = Some(speaker),
            Err(problem) => self.tell(News::Trouble(problem)),
        }
    }

    /// Com o microfone desligado, o aparelho é solto de verdade, e o Windows deixa de mostrar que ele está em uso.
    async fn apply_microphone(&mut self) {
        self.microphone = None;
        let Some((source, publication)) = &self.voice else { return };
        if self.muted {
            return publication.iter().for_each(LocalTrackPublication::mute);
        }
        let (wanted, echo, open, inside) = (self.gadgets.microphone.clone(), self.echo.clone(), self.open.clone(), self.inside.clone());
        let (blocks, mut heard) = unbounded_channel::<Vec<i16>>();
        let broken = move || drop(inside.send(Inside::MicrophoneLost));
        let opened = aside(move || sound::open_microphone(&wanted, echo, open, move |block| drop(blocks.send(block)), broken)).await;
        match opened {
            Ok(microphone) => {
                self.microphone = Some(microphone);
                publication.iter().for_each(LocalTrackPublication::unmute);
                let (source, loud, me, tuning) = (source.clone(), self.loud.clone(), self.me, self.tuning.clone());
                // Termina quando o microfone é solto.
                tokio::spawn(async move {
                    let mut gate = Gate::default();
                    while let Some(mut block) = heard.recv().await {
                        gate.pass(&mut block, &locked(&tuning));
                        hear_level(&loud, me, &block);
                        let frame = AudioFrame { data: block.into(), sample_rate: RATE, num_channels: 1, samples_per_channel: BLOCK as u32 };
                        let _ = source.capture_frame(&frame).await;
                    }
                });
            }
            Err(problem) => {
                publication.iter().for_each(LocalTrackPublication::mute);
                self.muted = true;
                self.tell(News::Muted);
                self.tell(News::Trouble(problem));
            }
        }
    }

    async fn publish_voice(&mut self) {
        let room = match &self.link {
            Link::Direct(mesh) => {
                self.voice = Some((mesh.voice.clone(), None));
                return;
            }
            Link::Relay(room) => room,
        };
        let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 0);
        let track = LocalAudioTrack::create_audio_track("microfone", RtcAudioSource::Native(source.clone()));
        let options = TrackPublishOptions { source: TrackSource::Microphone, ..Default::default() };
        match room.local_participant().publish_track(LocalTrack::Audio(track), options).await {
            Ok(publication) => self.voice = Some((source, Some(publication))),
            Err(_) => self.tell(News::Trouble("Não foi possível ligar sua voz na chamada. Saia e entre de novo.".into())),
        }
    }

    /// Para onde vão as imagens da câmera ou da tela.
    fn video_source(&self, screen: bool) -> NativeVideoSource {
        match &self.link {
            Link::Direct(mesh) if screen => mesh.screen.clone(),
            Link::Direct(mesh) => mesh.camera.clone(),
            Link::Relay(_) if screen => NativeVideoSource::new(VideoResolution { width: LARGEST.0, height: LARGEST.1 }, true),
            Link::Relay(_) => NativeVideoSource::new(VideoResolution { width: 1280, height: 720 }, false),
        }
    }

    async fn publish_video(&mut self, source: NativeVideoSource, screen: bool, switch: Switch) -> Option<Sending> {
        let room = match &mut self.link {
            Link::Direct(mesh) => {
                mesh.turn(if screen { mesh::SCREEN } else { mesh::CAMERA }, true);
                return Some(Sending { publication: None, switch });
            }
            Link::Relay(room) => room,
        };
        let name = if screen { "tela" } else { "camera" };
        let track = LocalVideoTrack::create_video_track(name, RtcVideoSource::Native(source));
        let options = TrackPublishOptions {
            source: if screen { TrackSource::Screenshare } else { TrackSource::Camera },
            video_encoding: Some(if screen {
                let (_, frames, most) = self.quality.shared();
                VideoEncoding { max_bitrate: most, max_framerate: f64::from(frames) }
            } else {
                VideoEncoding { max_bitrate: self.quality.filmed().1, max_framerate: 24.0 }
            }),
            // A câmera sai em mais de um tamanho, para quem a vê pequena baixar menos.
            simulcast: !screen,
            ..Default::default()
        };
        let publication = room.local_participant().publish_track(LocalTrack::Video(track), options).await.ok()?;
        Some(Sending { publication: Some(publication), switch })
    }

    async fn stop_video(&mut self, screen: bool) {
        let sending = if screen { self.screen.take() } else { self.camera.take() };
        let Some(Sending { publication, switch }) = sending else { return };
        drop(switch);
        if screen {
            self.stop_sound().await;
        }
        match &mut self.link {
            Link::Direct(mesh) => mesh.turn(if screen { mesh::SCREEN } else { mesh::CAMERA }, false),
            Link::Relay(room) => {
                if let Some(publication) = publication {
                    let _ = room.local_participant().unpublish_track(&publication.sid()).await;
                }
            }
        }
        self.close_video(Key { person: self.me, screen });
        self.tell(if screen { News::Screen(false) } else { News::Camera(false) });
    }

    async fn start_sound(&mut self, wanted: &Source) {
        let (source, publication) = match &mut self.link {
            Link::Direct(mesh) => {
                mesh.turn(mesh::SOUND, true);
                (mesh.sound.clone(), None)
            }
            Link::Relay(room) => {
                let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 0);
                let track = LocalAudioTrack::create_audio_track("som da tela", RtcAudioSource::Native(source.clone()));
                let options = TrackPublishOptions { source: TrackSource::ScreenshareAudio, dtx: false, ..Default::default() };
                let Ok(publication) = room.local_participant().publish_track(LocalTrack::Audio(track), options).await else {
                    return self.tell(News::Trouble("A tela está sem som: não foi possível mandar o som.".into()));
                };
                (source, Some(publication))
            }
        };
        let allowed = if wanted.window { Allowed::only(wanted.id) } else { self.allowed.clone() };
        let allowed = Arc::new(Mutex::new(allowed));
        let (blocks, mut heard) = unbounded_channel::<Vec<i16>>();
        let inside = self.inside.clone();
        let switch = programs::start(allowed.clone(), move |block| drop(blocks.send(block)), move || drop(inside.send(Inside::SoundRefused)));
        // Termina quando a captura é solta.
        tokio::spawn(async move {
            while let Some(block) = heard.recv().await {
                let frame = AudioFrame { data: block.into(), sample_rate: RATE, num_channels: 1, samples_per_channel: BLOCK as u32 };
                let _ = source.capture_frame(&frame).await;
            }
        });
        self.shared = Some(Playing { publication, allowed, whole: !wanted.window, _switch: switch });
    }

    async fn stop_sound(&mut self) {
        let Some(playing) = self.shared.take() else { return };
        match &mut self.link {
            Link::Direct(mesh) => mesh.turn(mesh::SOUND, false),
            Link::Relay(room) => {
                if let Some(publication) = playing.publication {
                    let _ = room.local_participant().unpublish_track(&publication.sid()).await;
                }
            }
        }
    }

    async fn start_camera(&mut self) {
        let source = self.video_source(false);
        let (key, target) = (Key { person: self.me, screen: false }, source.clone());
        let (sight, news, inside) = (self.sight.clone(), self.news.clone(), self.inside.clone());
        let mut frame = VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new(2, 2));
        let shot = move |shot: Shot| {
            let Shot { width, height, data } = shot;
            if (frame.buffer.width(), frame.buffer.height()) != (width, height) {
                frame.buffer = I420Buffer::new(width, height);
            }
            let (stride_y, stride_u, stride_v) = frame.buffer.strides();
            let (light, colors) = data.split_at((width * height) as usize);
            let (y, u, v) = frame.buffer.data_mut();
            nv12_to_i420(light, width, colors, width, y, stride_y, u, stride_u, v, stride_v, width as i32, height as i32);
            target.capture_frame(&frame);
            if sight.put(key, picture(&mut frame.buffer, sight.size(key), true)) {
                let _ = news.send(News::Frame(key));
            }
        };
        let switch = camera::start(self.gadgets.camera.clone(), self.quality.filmed().0, shot, move |problem| drop(inside.send(Inside::CameraLost(problem))));
        self.camera = self.publish_video(source, false, switch).await;
        self.report(false);
    }

    async fn start_screen(&mut self, wanted: Source) {
        self.stop_video(true).await;
        let source = self.video_source(true);
        let (target, inside) = (source.clone(), self.inside.clone());
        let shown = wanted.clone();
        let (largest, frames, _) = self.quality.shared();
        let mut whole = I420Buffer::new(2, 2);
        let (key, sight, news) = (Key { person: self.me, screen: true }, self.sight.clone(), self.news.clone());
        let mut glanced: Option<Instant> = None;
        let shot = move |shot: livekit::webrtc::desktop_capturer::DesktopFrame| {
            if !screen::planes(&shot, &mut whole) {
                return;
            }
            let (small_width, small_height) = shrink((whole.width(), whole.height()), largest);
            let mut image = whole.scale(small_width as i32, small_height as i32);
            if sight.own.load(Ordering::Relaxed) && glanced.is_none_or(|at| at.elapsed() >= GLANCE) {
                glanced = Some(Instant::now());
                if sight.put(key, picture(&mut image, sight.size(key), false)) {
                    let _ = news.send(News::Frame(key));
                }
            }
            target.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, image));
        };
        let switch = screen::start(wanted, frames, shot, move |problem| drop(inside.send(Inside::ScreenLost(problem))));
        self.screen = self.publish_video(source, true, switch).await;
        if self.screen.is_some() {
            self.start_sound(&shown).await;
        }
        self.report(true);
    }

    fn report(&self, screen: bool) {
        let on = if screen { self.screen.is_some() } else { self.camera.is_some() };
        self.tell(if screen { News::Screen(on) } else { News::Camera(on) });
        if !on {
            self.tell(News::Trouble(if screen { "Não foi possível mostrar a tela." } else { "Não foi possível ligar a câmera." }.into()));
        }
    }

    /// Mídia que chega direto do computador de outra pessoa.
    fn receive_direct(&mut self, from: i64, slot: usize, track: MediaStreamTrack) {
        let line = format!("{from}/{slot}");
        let task = match track {
            MediaStreamTrack::Audio(track) => {
                let (mixer, line, loud, quiet) = (self.mixer.clone(), line.clone(), self.loud.clone(), self.quiet.clone());
                let mut voice = NativeAudioStream::new(track, RATE as i32, 1);
                tokio::spawn(async move {
                    while let Some(frame) = voice.next().await {
                        if !locked(&quiet).contains(&(from, slot)) {
                            if slot == mesh::VOICE {
                                hear_level(&loud, from, &frame.data);
                            }
                            locked(&mixer).voice(&line, from, &frame.data);
                        }
                    }
                })
            }
            MediaStreamTrack::Video(track) => {
                let key = Key { person: from, screen: slot == mesh::SCREEN };
                let (sight, news) = (self.sight.clone(), self.news.clone());
                let mut video = NativeVideoStream::new(track);
                tokio::spawn(async move {
                    while let Some(frame) = video.next().await {
                        if sight.shut(key) {
                            continue;
                        }
                        if sight.put(key, picture(&mut frame.buffer.to_i420(), sight.size(key), false)) && news.send(News::Frame(key)).is_err() {
                            return;
                        }
                    }
                })
            }
        };
        if let Some(old) = self.playing.insert(line, task) {
            old.abort();
        }
    }

    fn step(&mut self, step: Step) {
        match step {
            Step::Track(from, slot, track) => self.receive_direct(from, slot, track),
            Step::Gone(from) => {
                for slot in [mesh::VOICE, mesh::CAMERA, mesh::SCREEN, mesh::SOUND] {
                    let line = format!("{from}/{slot}");
                    if let Some(task) = self.playing.remove(&line) {
                        task.abort();
                    }
                    locked(&self.mixer).hang_up(&line);
                }
                self.close_video(Key { person: from, screen: false });
                self.close_video(Key { person: from, screen: true });
            }
            Step::Stuck(from) => self.tell(News::Stuck(from)),
        }
    }

    fn close_video(&self, key: Key) {
        self.sight.drop_key(key);
        self.tell(News::Gone(key));
    }

    /// Quem está na chamada agora. Pelo LiveKit, ele mesmo conta.
    async fn meet(&mut self, people: HashMap<i64, Shown>, first: bool) {
        let Link::Direct(mesh) = &mut self.link else { return };
        mesh.people(people.keys().copied()).await;
        *locked(&self.quiet) = people
            .iter()
            .flat_map(|(person, shown)| [(shown.muted, (*person, mesh::VOICE)), (!shown.screen, (*person, mesh::SOUND))])
            .filter_map(|(off, line)| off.then_some(line))
            .collect();
        let old = std::mem::replace(&mut self.people, people);
        for (person, was) in &old {
            let now = self.people.get(person).copied().unwrap_or(*was);
            if was.camera && !now.camera {
                self.close_video(Key { person: *person, screen: false });
            }
            if was.screen && !now.screen {
                self.close_video(Key { person: *person, screen: true });
            }
        }
        if !first && self.people.keys().any(|person| !old.contains_key(person)) {
            self.effect("entrar");
        }
    }

    /// Várias vezes por segundo: quem está falando e como está cada ligação.
    fn pulse(&mut self, second: bool) {
        let Link::Direct(mesh) = &mut self.link else { return };
        let steps = if second { mesh.tick() } else { Vec::new() };
        let shaky = mesh.shaky();
        let now: HashSet<i64> = {
            let mut loud = locked(&self.loud);
            loud.retain(|_, at| at.elapsed() < LINGER);
            loud.keys().copied().collect()
        };
        steps.into_iter().for_each(|step| self.step(step));
        if self.shaky != shaky {
            self.shaky = shaky;
            self.tell(if shaky { News::Reconnecting } else { News::Back });
        }
        if self.speaking != now {
            self.speaking = now.clone();
            self.tell(News::Speaking(now));
        }
    }

    async fn measure(&self) {
        let (news, counted) = (self.news.clone(), self.counted.clone());
        match &self.link {
            Link::Direct(mesh) => {
                let lines = mesh.lines();
                // À parte: perguntar a várias ligações não pode atrasar a chamada.
                tokio::spawn(async move {
                    let mut found = HashMap::new();
                    for (person, connection) in lines {
                        let Ok(Ok(stats)) = timeout(Duration::from_secs(1), connection.get_stats()).await else { continue };
                        found.extend(Line::read(&stats, locked(&counted).entry(person).or_default()).map(|line| (person, line)));
                    }
                    let _ = news.send(News::Lines(found));
                });
            }
            Link::Relay(room) => {
                let Ok(Ok(stats)) = timeout(Duration::from_millis(200), room.get_stats()).await else { return };
                // O que chega dos outros vem por uma ligação; sem ninguém, só há a de ida.
                let mut before = locked(&counted);
                let before = before.entry(0).or_default();
                let line = Line::read(&stats.subscriber_stats, before).or_else(|| Line::read(&stats.publisher_stats, before));
                let _ = news.send(News::Lines(line.map(|line| (0, line)).into_iter().collect()));
            }
        }
    }

    fn receive(&mut self, track: RemoteTrack, publication: &RemoteTrackPublication, from: i64) {
        let sid = publication.sid().to_string();
        let task = match track {
            RemoteTrack::Audio(track) => {
                let (mixer, line) = (self.mixer.clone(), sid.clone());
                let mut voice = NativeAudioStream::new(track.rtc_track(), RATE as i32, 1);
                tokio::spawn(async move {
                    while let Some(frame) = voice.next().await {
                        locked(&mixer).voice(&line, from, &frame.data);
                    }
                })
            }
            RemoteTrack::Video(track) => {
                publication.set_enabled(self.watching);
                let key = Key { person: from, screen: publication.source() == TrackSource::Screenshare };
                let (sight, news, publication) = (self.sight.clone(), self.news.clone(), publication.clone());
                let mut video = NativeVideoStream::new(track.rtc_track());
                tokio::spawn(async move {
                    let mut asked = None;
                    while let Some(frame) = video.next().await {
                        if sight.shut(key) {
                            continue;
                        }
                        let size = sight.size(key);
                        let quality = match size.1 {
                            0..=200 => VideoQuality::Low,
                            201..=400 => VideoQuality::Medium,
                            _ => VideoQuality::High,
                        };
                        if !key.screen && asked != Some(quality) {
                            asked = Some(quality);
                            publication.set_video_quality(quality);
                        }
                        if sight.put(key, picture(&mut frame.buffer.to_i420(), size, false)) && news.send(News::Frame(key)).is_err() {
                            return;
                        }
                    }
                })
            }
        };
        if let Some(old) = self.playing.insert(sid, task) {
            old.abort();
        }
    }

    fn lose(&mut self, publication: &RemoteTrackPublication, from: i64) {
        if let Some(task) = self.playing.remove(&publication.sid().to_string()) {
            task.abort();
        }
        locked(&self.mixer).hang_up(&publication.sid().to_string());
        if publication.kind() == TrackKind::Video {
            let key = Key { person: from, screen: publication.source() == TrackSource::Screenshare };
            self.sight.drop_key(key);
            self.tell(News::Gone(key));
        }
    }

    fn watch(&mut self, watching: bool) {
        self.watching = watching;
        let room = match &mut self.link {
            Link::Direct(mesh) => return mesh.watch(watching),
            Link::Relay(room) => room,
        };
        for person in room.remote_participants().values() {
            for publication in person.track_publications().values().filter(|publication| publication.kind() == TrackKind::Video) {
                publication.set_enabled(watching);
            }
        }
    }

    fn effect(&self, name: &str) {
        let volume = {
            let tuning = locked(&self.tuning);
            if tuning.silent.iter().any(|silent| silent == name) {
                return;
            }
            if SOUNDS.iter().any(|(sound, _)| *sound == name) { tuning.board as f32 / 100.0 } else { 1.0 }
        };
        locked(&self.mixer).effect(sound::tones(name, 0.2 * volume));
    }

    async fn obey(&mut self, order: Order) {
        match order {
            Order::Muted(muted) => {
                self.muted = muted;
                self.apply_microphone().await;
            }
            Order::Deafened(deaf) => locked(&self.mixer).deaf = deaf,
            Order::Camera(true) if self.camera.is_none() && self.speak => self.start_camera().await,
            Order::Camera(false) => self.stop_video(false).await,
            Order::Screen(Some(source)) if self.speak => self.start_screen(source).await,
            Order::Screen(None) => self.stop_video(true).await,
            Order::Allow(allowed) => {
                if let Some(playing) = self.shared.as_ref().filter(|playing| playing.whole) {
                    *locked(&playing.allowed) = allowed.clone();
                }
                self.allowed = allowed;
            }
            Order::Tune(tuning) => {
                locked(&self.mixer).master = Some(tuning.speaker as f32 / 100.0);
                let old = std::mem::replace(&mut *locked(&self.tuning), tuning.clone());
                if (old.echo, old.noise) != (tuning.echo, tuning.noise) {
                    *locked(&self.echo) = sound::processor(&tuning);
                }
            }
            Order::Volume(person, volume) => locked(&self.mixer).volume(person, volume),
            Order::Gadgets(gadgets) => {
                let old = std::mem::replace(&mut self.gadgets, gadgets);
                if old.speaker != self.gadgets.speaker {
                    self.open_speaker().await;
                }
                if old.microphone != self.gadgets.microphone && !self.muted {
                    self.apply_microphone().await;
                }
                if old.camera != self.gadgets.camera && self.camera.is_some() {
                    self.stop_video(false).await;
                    self.start_camera().await;
                }
            }
            Order::Quality(quality) => {
                self.quality = quality;
                if let Link::Direct(mesh) = &mut self.link {
                    mesh.quality = quality;
                }
            }
            Order::Watching(watching) => self.watch(watching),
            Order::Sound(name) => self.effect(&name),
            Order::People(people) => self.meet(people, false).await,
            Order::Left(person) => {
                if let Link::Direct(mesh) = &mut self.link
                    && let Some(step) = mesh.leave(person)
                {
                    self.people.remove(&person);
                    self.step(step);
                    self.effect("sair");
                }
            }
            Order::Letter(person, letter) => {
                if let Link::Direct(mesh) = &mut self.link
                    && let Some(step) = mesh.read(person, &letter).await
                {
                    self.step(step);
                }
            }
            Order::Camera(_) | Order::Screen(_) | Order::TalkKey(_) => {}
        }
    }

    async fn inside(&mut self, event: Inside) {
        match event {
            Inside::CameraLost(problem) => {
                self.stop_video(false).await;
                self.tell(News::Trouble(problem));
            }
            Inside::ScreenLost(problem) => {
                self.stop_video(true).await;
                self.tell(News::Trouble(problem));
            }
            Inside::SoundRefused => self.tell(News::Trouble("O Windows não deixou passar o som. A tela continua, sem ele.".into())),
            // O aparelho sumiu: volta para o padrão do Windows, com um respiro para ele se ajeitar.
            Inside::SpeakerLost => {
                sleep(Duration::from_millis(500)).await;
                self.open_speaker().await;
            }
            Inside::MicrophoneLost => {
                sleep(Duration::from_millis(500)).await;
                self.apply_microphone().await;
            }
        }
    }

    /// Devolve o motivo, quando a chamada acabou.
    fn happened(&mut self, event: RoomEvent) -> Option<String> {
        match event {
            RoomEvent::TrackSubscribed { track, publication, participant } => {
                self.receive(track, &publication, person(&participant.identity().0));
            }
            RoomEvent::TrackUnsubscribed { publication, participant, .. } => self.lose(&publication, person(&participant.identity().0)),
            RoomEvent::ActiveSpeakersChanged { speakers } => {
                let ids = speakers.iter().map(|speaker: &Participant| person(&speaker.identity().0)).collect();
                self.tell(News::Speaking(ids));
            }
            RoomEvent::ParticipantConnected(_) => self.effect("entrar"),
            RoomEvent::ParticipantDisconnected(_) => self.effect("sair"),
            RoomEvent::Reconnecting => self.tell(News::Reconnecting),
            RoomEvent::Reconnected => self.tell(News::Back),
            RoomEvent::Disconnected { reason } => {
                return Some(
                    match reason {
                        DisconnectReason::DuplicateIdentity => "Você entrou nesta chamada por outro lugar.",
                        DisconnectReason::ParticipantRemoved => "Seu acesso a esta chamada mudou.",
                        _ => "A chamada caiu. Entre de novo se quiser voltar.",
                    }
                    .into(),
                );
            }
            _ => {}
        }
        None
    }
}

/// Uma chamada, da entrada à saída. Fechar `orders` sai dela.
pub async fn run(setup: Setup, mut orders: UnboundedReceiver<Order>, news: UnboundedSender<News>, sight: Arc<Sight>) {
    let (letters, mut written) = unbounded_channel();
    let (notes, mut noted) = unbounded_channel();
    let (link, mut events) = match &setup.relay {
        None => (Link::Direct(Mesh::new(setup.me, setup.quality, notes, letters)), None),
        Some((url, token)) => {
            let mut options = RoomOptions::default();
            options.dynacast = true;
            match Room::connect(url, token, options).await {
                Ok((room, events)) => (Link::Relay(room), Some(events)),
                Err(_) => return drop(news.send(News::Over("Não foi possível entrar na chamada. Confira sua internet e tente de novo.".into()))),
            }
        }
    };
    let direct = events.is_none();
    let (inside, mut within) = unbounded_channel();
    let mut mixer = Mixer::default();
    mixer.master = Some(setup.tuning.speaker as f32 / 100.0);
    setup.volumes.iter().for_each(|(person, volume)| mixer.volume(*person, *volume));
    let mut talk_key = setup.talk_key;
    let mut call = Call {
        link,
        people: HashMap::new(),
        quiet: Arc::default(),
        allowed: setup.allowed,
        shared: None,
        loud: Arc::default(),
        speaking: HashSet::new(),
        shaky: false,
        counted: Arc::default(),
        me: setup.me,
        speak: setup.speak,
        gadgets: setup.gadgets,
        quality: setup.quality,
        news,
        sight,
        inside,
        mixer: Arc::new(Mutex::new(mixer)),
        echo: sound::echo(&setup.tuning),
        tuning: Arc::new(Mutex::new(setup.tuning)),
        speaker: None,
        microphone: None,
        open: Arc::new(AtomicBool::new(talk_key == 0)),
        voice: None,
        muted: setup.muted,
        camera: None,
        screen: None,
        watching: true,
        playing: HashMap::new(),
    };
    call.tell(News::On);
    call.open_speaker().await;
    call.effect("entrar");
    call.meet(setup.people, true).await;
    if call.speak {
        call.publish_voice().await;
        call.apply_microphone().await;
    }

    let mut tick = interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut pulse = interval(Duration::from_millis(100));
    pulse.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut pulses = 0u32;
    let ending = loop {
        tokio::select! {
            order = orders.recv() => match order {
                Some(Order::TalkKey(key)) => {
                    talk_key = key;
                    call.open.store(key == 0, Ordering::Relaxed);
                }
                Some(order) => call.obey(order).await,
                None => break None,
            },
            Some((person, letter)) = written.recv() => call.tell(News::Letter(person, letter)),
            Some(note) = noted.recv() => {
                if let Link::Direct(mesh) = &mut call.link
                    && let Some(step) = mesh.note(note).await
                {
                    call.step(step);
                }
            }
            _ = pulse.tick() => {
                pulses = pulses.wrapping_add(1);
                call.pulse(pulses % 10 == 0);
                if pulses % MEASURE == 0 {
                    call.measure().await;
                }
            }
            event = async { events.as_mut().expect("só pelo LiveKit").recv().await }, if !direct => match event {
                Some(event) => {
                    if let Some(reason) = call.happened(event) {
                        break Some(reason);
                    }
                }
                None => break Some("A chamada caiu. Entre de novo se quiser voltar.".into()),
            },
            Some(event) = within.recv() => call.inside(event).await,
            _ = tick.tick(), if talk_key != 0 => call.open.store(keys::held(talk_key), Ordering::Relaxed),
        }
    };
    call.playing.values().for_each(JoinHandle::abort);
    call.stop_video(false).await;
    call.stop_video(true).await;
    call.microphone = None;
    if let Link::Relay(room) = &call.link {
        let _ = room.close().await;
    }
    if let Some(reason) = ending {
        call.tell(News::Over(reason));
    }
}

#[cfg(test)]
mod tests {
    use livekit::webrtc::stats::{CandidatePairStats, InboundRtpStats, dictionaries};

    use super::*;

    #[test]
    fn the_line_counts_only_what_was_lost_since_the_last_time() {
        let path = |nominated: bool, seen: f64, trip: f64| {
            let candidate_pair = dictionaries::CandidatePairStats { nominated, last_packet_received_timestamp: seen, current_round_trip_time: trip, ..Default::default() };
            RtcStats::CandidatePair(CandidatePairStats { candidate_pair, ..Default::default() })
        };
        let media = |packets_received: u64, packets_lost: i64| {
            let received = dictionaries::ReceivedRtpStreamStats { packets_received, packets_lost, ..Default::default() };
            RtcStats::InboundRtp(InboundRtpStats { received, ..Default::default() })
        };
        let mut before = (0, 0);
        let first = [path(true, 1.0, 0.9), path(true, 2.0, 0.032), path(false, 3.0, 0.5), media(90, 5), media(0, 5)];
        assert_eq!(Line::read(&first, &mut before), Some(Line { ping: 32, lost: 10 }));
        assert_eq!(Line::read(&[path(true, 2.0, 0.04), media(190, 10)], &mut before), Some(Line { ping: 40, lost: 0 }));
        // Sem caminho escolhido não há o que medir, e a conta não anda.
        assert_eq!((Line::read(&[media(500, 99)], &mut before), before), (None, (190, 10)));
        assert_eq!([(32, 0), (130, 1), (40, 5), (300, 0), (20, 30)].map(|(ping, lost)| Line { ping, lost }.level()), [1, 2, 2, 3, 3]);
    }
}
