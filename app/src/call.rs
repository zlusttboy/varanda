//! A chamada em si: conecta ao LiveKit, publica o microfone, a câmera e a tela, e recebe o que os outros mandam.
//! Corre fora da janela e conversa com ela por `Order` e `News`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::Stream;
use futures_util::StreamExt;
use livekit::options::{TrackPublishOptions, VideoEncoding};
use livekit::prelude::{
    LocalAudioTrack, LocalTrack, LocalTrackPublication, LocalVideoTrack, Participant, RemoteTrack, RemoteTrackPublication, TrackKind, TrackSid, TrackSource,
};
use livekit::track::VideoQuality;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::native::yuv_helper::{argb_to_i420, i420_to_abgr, nv12_to_i420};
use livekit::webrtc::video_frame::{I420Buffer, VideoBuffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::NativeVideoStream;
use livekit::{DisconnectReason, Room, RoomEvent, RoomOptions};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{MissedTickBehavior, interval, sleep};

use crate::camera::{self, Shot, Switch};
use crate::keys;
use crate::screen::{self, Source};
use crate::sound::{self, BLOCK, Echo, Mixer, RATE, locked};

/// Uma tela maior que isto é reduzida antes de sair.
const LARGEST: (u32, u32) = (1920, 1080);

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
    Volume(i64, f32),
    /// Tecla de falar; 0 deixa o microfone sempre aberto.
    TalkKey(i32),
    /// Microfone, alto-falante ou câmera mudou.
    Gadgets(Gadgets),
    /// Se os vídeos estão na tela agora. Fora dela, nem são baixados.
    Watching(bool),
    Sound(String),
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
}

/// Aparelhos escolhidos; vazio é o padrão do Windows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gadgets {
    pub microphone: String,
    pub speaker: String,
    pub camera: String,
}

pub struct Setup {
    pub me: i64,
    pub url: String,
    pub token: String,
    pub speak: bool,
    pub muted: bool,
    pub talk_key: i32,
    pub volumes: HashMap<i64, f32>,
    pub gadgets: Gadgets,
}

/// Última imagem de cada vídeo e o tamanho em que ela aparece.
#[derive(Default)]
pub struct Sight {
    frames: Mutex<HashMap<Key, SharedPixelBuffer<Rgba8Pixel>>>,
    fits: Mutex<HashMap<Key, (u32, u32)>>,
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
}

/// Vídeo que sai daqui.
struct Sending {
    publication: LocalTrackPublication,
    switch: Switch,
}

struct Call {
    room: Room,
    me: i64,
    speak: bool,
    gadgets: Gadgets,
    news: UnboundedSender<News>,
    sight: Arc<Sight>,
    inside: UnboundedSender<Inside>,
    mixer: Arc<Mutex<Mixer>>,
    echo: Echo,
    speaker: Option<Stream>,
    microphone: Option<Stream>,
    /// Se a voz sai agora: sempre, ou só com a tecla apertada.
    open: Arc<AtomicBool>,
    voice: Option<(NativeAudioSource, LocalTrackPublication)>,
    muted: bool,
    camera: Option<Sending>,
    screen: Option<Sending>,
    watching: bool,
    playing: HashMap<TrackSid, JoinHandle<()>>,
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
            return publication.mute();
        }
        let (wanted, echo, open, inside) = (self.gadgets.microphone.clone(), self.echo.clone(), self.open.clone(), self.inside.clone());
        let (blocks, mut heard) = unbounded_channel::<Vec<i16>>();
        let broken = move || drop(inside.send(Inside::MicrophoneLost));
        let opened = aside(move || sound::open_microphone(&wanted, echo, open, move |block| drop(blocks.send(block)), broken)).await;
        match opened {
            Ok(microphone) => {
                self.microphone = Some(microphone);
                publication.unmute();
                let source = source.clone();
                // Termina quando o microfone é solto.
                tokio::spawn(async move {
                    while let Some(block) = heard.recv().await {
                        let frame = AudioFrame { data: block.into(), sample_rate: RATE, num_channels: 1, samples_per_channel: BLOCK as u32 };
                        let _ = source.capture_frame(&frame).await;
                    }
                });
            }
            Err(problem) => {
                publication.mute();
                self.muted = true;
                self.tell(News::Muted);
                self.tell(News::Trouble(problem));
            }
        }
    }

    async fn publish_voice(&mut self) {
        let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 0);
        let track = LocalAudioTrack::create_audio_track("microfone", RtcAudioSource::Native(source.clone()));
        let options = TrackPublishOptions { source: TrackSource::Microphone, ..Default::default() };
        match self.room.local_participant().publish_track(LocalTrack::Audio(track), options).await {
            Ok(publication) => self.voice = Some((source, publication)),
            Err(_) => self.tell(News::Trouble("Não foi possível ligar sua voz na chamada. Saia e entre de novo.".into())),
        }
    }

    async fn publish_video(&self, source: NativeVideoSource, screen: bool, switch: Switch) -> Option<Sending> {
        let name = if screen { "tela" } else { "camera" };
        let track = LocalVideoTrack::create_video_track(name, RtcVideoSource::Native(source));
        let options = TrackPublishOptions {
            source: if screen { TrackSource::Screenshare } else { TrackSource::Camera },
            video_encoding: Some(if screen {
                VideoEncoding { max_bitrate: 2_500_000, max_framerate: screen::FRAMES as f64 }
            } else {
                VideoEncoding { max_bitrate: 1_200_000, max_framerate: 24.0 }
            }),
            // A câmera sai em mais de um tamanho, para quem a vê pequena baixar menos.
            simulcast: !screen,
            ..Default::default()
        };
        let publication = self.room.local_participant().publish_track(LocalTrack::Video(track), options).await.ok()?;
        Some(Sending { publication, switch })
    }

    async fn stop_video(&mut self, screen: bool) {
        let sending = if screen { self.screen.take() } else { self.camera.take() };
        let Some(Sending { publication, switch }) = sending else { return };
        drop(switch);
        let _ = self.room.local_participant().unpublish_track(&publication.sid()).await;
        if screen {
            self.tell(News::Screen(false));
        } else {
            let key = Key { person: self.me, screen: false };
            self.sight.drop_key(key);
            self.tell(News::Gone(key));
            self.tell(News::Camera(false));
        }
    }

    async fn start_camera(&mut self) {
        let source = NativeVideoSource::new(VideoResolution { width: 1280, height: 720 }, false);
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
        let switch = camera::start(self.gadgets.camera.clone(), shot, move |problem| drop(inside.send(Inside::CameraLost(problem))));
        self.camera = self.publish_video(source, false, switch).await;
        self.report(false);
    }

    async fn start_screen(&mut self, wanted: Source) {
        self.stop_video(true).await;
        let source = NativeVideoSource::new(VideoResolution { width: LARGEST.0, height: LARGEST.1 }, true);
        let (target, inside) = (source.clone(), self.inside.clone());
        let mut whole = I420Buffer::new(2, 2);
        let shot = move |shot: livekit::webrtc::desktop_capturer::DesktopFrame| {
            let (width, height) = (shot.width() as u32, shot.height() as u32);
            if width < 2 || height < 2 {
                return;
            }
            if (whole.width(), whole.height()) != (width, height) {
                whole = I420Buffer::new(width, height);
            }
            let (stride_y, stride_u, stride_v) = whole.strides();
            let (y, u, v) = whole.data_mut();
            argb_to_i420(shot.data(), shot.stride(), y, stride_y, u, stride_u, v, stride_v, width as i32, height as i32);
            let (small_width, small_height) = shrink((width, height), LARGEST);
            let image = whole.scale(small_width as i32, small_height as i32);
            target.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, image));
        };
        let switch = screen::start(wanted, shot, move |problem| drop(inside.send(Inside::ScreenLost(problem))));
        self.screen = self.publish_video(source, true, switch).await;
        self.report(true);
    }

    fn report(&self, screen: bool) {
        let on = if screen { self.screen.is_some() } else { self.camera.is_some() };
        self.tell(if screen { News::Screen(on) } else { News::Camera(on) });
        if !on {
            self.tell(News::Trouble(if screen { "Não foi possível mostrar a tela." } else { "Não foi possível ligar a câmera." }.into()));
        }
    }

    fn receive(&mut self, track: RemoteTrack, publication: &RemoteTrackPublication, from: i64) {
        let sid = publication.sid();
        let task = match track {
            RemoteTrack::Audio(track) => {
                let (mixer, line) = (self.mixer.clone(), sid.to_string());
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
        if let Some(task) = self.playing.remove(&publication.sid()) {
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
        for person in self.room.remote_participants().values() {
            for publication in person.track_publications().values().filter(|publication| publication.kind() == TrackKind::Video) {
                publication.set_enabled(watching);
            }
        }
    }

    fn effect(&self, name: &str) {
        locked(&self.mixer).effect(sound::tones(name, 0.2));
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
            Order::Watching(watching) => self.watch(watching),
            Order::Sound(name) => self.effect(&name),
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
    let mut options = RoomOptions::default();
    options.dynacast = true;
    let (room, mut events) = match Room::connect(&setup.url, &setup.token, options).await {
        Ok(joined) => joined,
        Err(_) => return drop(news.send(News::Over("Não foi possível entrar na chamada. Confira sua internet e tente de novo.".into()))),
    };
    let (inside, mut within) = unbounded_channel();
    let mut mixer = Mixer::default();
    setup.volumes.iter().for_each(|(person, volume)| mixer.volume(*person, *volume));
    let mut talk_key = setup.talk_key;
    let mut call = Call {
        room,
        me: setup.me,
        speak: setup.speak,
        gadgets: setup.gadgets,
        news,
        sight,
        inside,
        mixer: Arc::new(Mutex::new(mixer)),
        echo: sound::echo(),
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
    if call.speak {
        call.publish_voice().await;
        call.apply_microphone().await;
    }

    let mut tick = interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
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
            event = events.recv() => match event {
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
    let _ = call.room.close().await;
    if let Some(reason) = ending {
        call.tell(News::Over(reason));
    }
}
