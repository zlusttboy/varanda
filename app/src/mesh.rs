//! Chamada direta: cada computador fala com cada outro, sem passar por servidor nem gastar minutos.
//! O servidor da Mesinha só leva os recados com que dois computadores se acham.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use livekit::webrtc::audio_source::AudioSourceOptions;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::ice_candidate::IceCandidate;
use livekit::webrtc::media_stream_track::MediaStreamTrack;
use livekit::webrtc::peer_connection::{AnswerOptions, OfferOptions, PeerConnection, PeerConnectionState};
use livekit::webrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use livekit::webrtc::peer_connection_factory::{IceServer, PeerConnectionFactory, RtcConfiguration};
use livekit::webrtc::rtp_sender::RtpSender;
use livekit::webrtc::session_description::{SdpType, SessionDescription};
use livekit::webrtc::video_source::VideoResolution;
use livekit::webrtc::video_source::native::NativeVideoSource;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::call::{LARGEST, Quality};
use crate::sound::RATE;

/// Contam a cada computador o endereço dele na internet. Não veem a chamada.
const STUN: [&str; 2] = ["stun:stun.cloudflare.com:3478", "stun:stun.l.google.com:19302"];
/// Tempo para dois computadores se acharem.
const FINDING: Duration = Duration::from_secs(15);
/// Quem caiu do servidor continua na chamada por este tempo, enquanto volta.
const GRACE: Duration = Duration::from_secs(20);

/// Bits por segundo do som da tela.
const MUSIC: u32 = 128_000;
/// Bits por segundo da voz, que não precisa de tanto.
const SPEECH: u32 = 40_000;

/// Posição de cada mídia na ligação, igual dos dois lados.
pub const VOICE: usize = 0;
pub const CAMERA: usize = 1;
pub const SCREEN: usize = 2;
/// Som dos programas, junto com a tela.
pub const SOUND: usize = 3;

/// O que uma ligação conta, com o número dela, para o que sobrou de uma antiga não valer.
pub type Note = (i64, u64, Heard);

pub enum Heard {
    Candidate(Value),
    State(PeerConnectionState),
    Track(usize, MediaStreamTrack),
}

/// O que muda para a chamada.
pub enum Step {
    Track(i64, usize, MediaStreamTrack),
    /// A ligação com a pessoa acabou ou vai recomeçar.
    Gone(i64),
    /// Os dois computadores não se acham.
    Stuck(i64),
}

struct Peer {
    number: u64,
    connection: PeerConnection,
    senders: Vec<RtpSender>,
    /// Endereços que chegaram antes da descrição do outro lado.
    waiting: Vec<IceCandidate>,
    described: bool,
    connected: bool,
    /// Já funcionou alguma vez.
    met: bool,
    since: Instant,
    restarted: bool,
    reported: bool,
    /// A pessoa está com os vídeos na tela.
    watching: bool,
    gone: Option<Instant>,
}

pub struct Mesh {
    me: i64,
    factory: PeerConnectionFactory,
    pub voice: NativeAudioSource,
    pub camera: NativeVideoSource,
    pub screen: NativeVideoSource,
    pub sound: NativeAudioSource,
    tracks: [MediaStreamTrack; 4],
    /// Se cada mídia está saindo.
    on: [bool; 4],
    watching: bool,
    peers: HashMap<i64, Peer>,
    count: u64,
    pub quality: Quality,
    notes: UnboundedSender<Note>,
    letters: UnboundedSender<(i64, Value)>,
}

impl Mesh {
    /// `letters` são os recados para outra pessoa, que o servidor entrega.
    pub fn new(me: i64, quality: Quality, notes: UnboundedSender<Note>, letters: UnboundedSender<(i64, Value)>) -> Self {
        let factory = PeerConnectionFactory::default();
        let voice = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 0);
        let camera = NativeVideoSource::new(VideoResolution { width: 1280, height: 720 }, false);
        let screen = NativeVideoSource::new(VideoResolution { width: LARGEST.0, height: LARGEST.1 }, true);
        let sound = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 0);
        // Nomes sem espaço: na descrição da ligação ele separa campos, e o outro lado recusaria tudo.
        let tracks = [
            factory.create_audio_track("voz", voice.clone()).into(),
            factory.create_video_track("camera", camera.clone()).into(),
            factory.create_video_track("tela", screen.clone()).into(),
            factory.create_audio_track("som", sound.clone()).into(),
        ];
        Mesh { me, factory, voice, camera, screen, sound, tracks, on: [true, false, false, false], watching: true, peers: HashMap::new(), count: 0, quality, notes, letters }
    }

    fn write(&self, person: i64, letter: Value) {
        // Falha só se a chamada está acabando.
        let _ = self.letters.send((person, letter));
    }

    /// De dois computadores, só o de número menor propõe a ligação; assim nunca se cruzam duas propostas.
    fn leads(&self, person: i64) -> bool {
        self.me < person
    }

    fn open(&mut self, person: i64) -> bool {
        let mut config = RtcConfiguration::default();
        config.ice_servers = STUN.iter().map(|url| IceServer { urls: vec![url.to_string()], username: String::new(), password: String::new() }).collect();
        let Ok(connection) = self.factory.create_peer_connection(config) else { return false };
        self.count += 1;
        let number = self.count;
        let notes = self.notes.clone();
        connection.on_ice_candidate(Some(Box::new(move |found| {
            let found = json!({ "candidate": found.candidate(), "mid": found.sdp_mid(), "line": found.sdp_mline_index() });
            let _ = notes.send((person, number, Heard::Candidate(found)));
        })));
        let notes = self.notes.clone();
        connection.on_connection_state_change(Some(Box::new(move |state| drop(notes.send((person, number, Heard::State(state)))))));
        let notes = self.notes.clone();
        connection.on_track(Some(Box::new(move |event| {
            let slot = event.transceiver.mid().and_then(|mid| mid.parse().ok()).unwrap_or(usize::MAX);
            let _ = notes.send((person, number, Heard::Track(slot, event.track)));
        })));
        // As mídias entram já na abertura e só ligam e desligam depois, sem negociar de novo.
        let senders: Vec<RtpSender> = self.tracks.iter().filter_map(|track| connection.add_track(track.clone(), &["varanda"]).ok()).collect();
        if senders.len() != self.tracks.len() {
            connection.close();
            return false;
        }
        let peer = Peer {
            number,
            connection,
            senders,
            waiting: Vec::new(),
            described: false,
            connected: false,
            met: false,
            since: Instant::now(),
            restarted: false,
            reported: false,
            watching: true,
            gone: None,
        };
        self.peers.insert(person, peer);
        true
    }

    async fn propose(&mut self, person: i64, restart: bool) {
        let Some(connection) = self.peers.get(&person).map(|peer| peer.connection.clone()) else { return };
        // Sem os dois `None`, a ligação deixaria de receber.
        let options = OfferOptions { ice_restart: restart, offer_to_receive_audio: None, offer_to_receive_video: None };
        let Ok(offer) = connection.create_offer(options).await else { return };
        let text = offer.to_string();
        if connection.set_local_description(offer).await.is_ok() {
            self.write(person, json!({ "kind": "offer", "sdp": text, "fresh": !restart }));
        }
    }

    /// Começa a ligação com quem entrou na chamada.
    async fn meet(&mut self, person: i64) {
        if !self.open(person) {
            return;
        }
        if self.leads(person) {
            self.propose(person, false).await;
        } else {
            self.write(person, json!({ "kind": "hello" }));
        }
        if !self.watching {
            self.write(person, json!({ "kind": "watching", "on": false }));
        }
        self.tune();
    }

    /// Desliga da pessoa agora.
    pub fn leave(&mut self, person: i64) -> Option<Step> {
        let peer = self.peers.remove(&person)?;
        peer.connection.close();
        self.tune();
        Some(Step::Gone(person))
    }

    /// Quem está na chamada, sem contar a própria pessoa.
    pub async fn people(&mut self, people: impl Iterator<Item = i64>) {
        let now: Vec<i64> = people.collect();
        for (person, peer) in &mut self.peers {
            if now.contains(person) {
                peer.gone = None;
            } else {
                peer.gone.get_or_insert_with(Instant::now);
            }
        }
        for person in now {
            if !self.peers.contains_key(&person) {
                self.meet(person).await;
            }
        }
    }

    /// Recado de outra pessoa da chamada.
    pub async fn read(&mut self, person: i64, letter: &Value) -> Option<Step> {
        let described = self.peers.get(&person).is_some_and(|peer| peer.described);
        let kind = letter["kind"].as_str().unwrap_or_default();
        // O outro lado abriu o programa de novo: a ligação antiga não serve mais.
        let anew = (kind == "hello" && self.leads(person) || kind == "offer" && letter["fresh"] == true && !self.leads(person)) && described;
        let step = if anew { self.leave(person) } else { None };
        match kind {
            "hello" if anew => self.meet(person).await,
            "watching" => {
                if let Some(peer) = self.peers.get_mut(&person) {
                    peer.watching = letter["on"] == true;
                }
                self.tune();
            }
            "candidate" => {
                let (mid, line) = (letter["mid"].as_str().unwrap_or_default(), letter["line"].as_i64().unwrap_or(0) as i32);
                if let Ok(found) = IceCandidate::parse(mid, line, letter["candidate"].as_str().unwrap_or_default())
                    && let Some(peer) = self.peers.get_mut(&person)
                {
                    if peer.described {
                        let _ = peer.connection.add_ice_candidate(found).await;
                    } else {
                        peer.waiting.push(found);
                    }
                }
            }
            "offer" if !self.leads(person) => {
                if self.peers.contains_key(&person) || self.open(person) {
                    self.accept(person, letter, SdpType::Offer).await;
                }
            }
            "answer" if self.leads(person) => self.accept(person, letter, SdpType::Answer).await,
            _ => {}
        }
        step
    }

    async fn accept(&mut self, person: i64, letter: &Value, kind: SdpType) {
        let Some(peer) = self.peers.get_mut(&person) else { return };
        let text = match SessionDescription::parse(&richer(letter["sdp"].as_str().unwrap_or_default()), kind) {
            Ok(text) => text,
            Err(error) => return eprintln!("descrição de {person} recusada: {error:?}"),
        };
        let connection = peer.connection.clone();
        if let Err(error) = connection.set_remote_description(text).await {
            return eprintln!("ligação com {person} recusada: {error:?}");
        }
        peer.described = true;
        for found in peer.waiting.drain(..) {
            let _ = connection.add_ice_candidate(found).await;
        }
        if kind == SdpType::Offer {
            let Ok(answer) = connection.create_answer(AnswerOptions::default()).await else { return };
            let text = answer.to_string();
            if connection.set_local_description(answer).await.is_ok() {
                self.write(person, json!({ "kind": "answer", "sdp": text }));
            }
        }
        self.tune();
    }

    pub async fn note(&mut self, (person, number, heard): Note) -> Option<Step> {
        let peer = self.peers.get_mut(&person).filter(|peer| peer.number == number)?;
        match heard {
            Heard::Candidate(mut found) => {
                found["kind"] = "candidate".into();
                self.write(person, found);
            }
            Heard::Track(slot, track) => return Some(Step::Track(person, slot, track)),
            Heard::State(PeerConnectionState::Connected) => {
                (peer.connected, peer.met, peer.restarted, peer.reported) = (true, true, false, false);
                self.tune();
            }
            Heard::State(PeerConnectionState::Failed) => {
                (peer.connected, peer.since) = (false, Instant::now());
                // A internet de alguém mudou: procura outro caminho antes de desistir.
                if !std::mem::replace(&mut peer.restarted, true) && self.leads(person) {
                    self.propose(person, true).await;
                }
            }
            Heard::State(PeerConnectionState::Disconnected) => peer.connected = false,
            Heard::State(_) => {}
        }
        None
    }

    /// Uma vez por segundo: quem não voltou sai, e quem não foi achado é contado.
    pub fn tick(&mut self) -> Vec<Step> {
        let over: Vec<i64> = self.peers.iter().filter(|(_, peer)| peer.gone.is_some_and(|at| at.elapsed() > GRACE)).map(|(person, _)| *person).collect();
        let mut steps: Vec<Step> = over.into_iter().filter_map(|person| self.leave(person)).collect();
        for (person, peer) in &mut self.peers {
            let lost = !peer.connected && peer.gone.is_none() && peer.since.elapsed() > FINDING;
            if lost && !std::mem::replace(&mut peer.reported, true) {
                steps.push(Step::Stuck(*person));
            }
        }
        steps
    }

    /// Ligações que estão funcionando, para medir.
    pub fn lines(&self) -> Vec<(i64, PeerConnection)> {
        self.peers.iter().filter(|(_, peer)| peer.connected).map(|(person, peer)| (*person, peer.connection.clone())).collect()
    }

    /// Alguém que já estava ligado parou de responder.
    pub fn shaky(&self) -> bool {
        self.peers.values().any(|peer| peer.met && !peer.connected && peer.gone.is_none())
    }

    pub fn turn(&mut self, slot: usize, on: bool) {
        self.on[slot] = on;
        self.tune();
    }

    /// Fora da tela, os vídeos dos outros nem são mandados.
    pub fn watch(&mut self, watching: bool) {
        self.watching = watching;
        self.peers.keys().for_each(|person| self.write(*person, json!({ "kind": "watching", "on": watching })));
    }

    /// Cada vídeo sai uma vez para cada pessoa: com mais gente, ele fica menor para caber na internet e no processador.
    fn tune(&self) {
        let crowd = self.peers.len();
        let ((_, frames, shared), (_, filmed)) = (self.quality.shared(), self.quality.filmed());
        for peer in self.peers.values() {
            for (slot, sender) in peer.senders.iter().enumerate() {
                let mut parameters = sender.parameters();
                let Some(encoding) = parameters.encodings.first_mut() else { continue };
                if slot == SOUND || slot == VOICE {
                    encoding.active = self.on[slot];
                    encoding.max_bitrate = Some(if slot == SOUND { MUSIC } else { SPEECH }.into());
                    let _ = sender.set_parameters(parameters);
                    continue;
                }
                encoding.active = self.on[slot] && peer.watching;
                let (most, frames, smaller) = match (slot, crowd) {
                    (SCREEN, 0 | 1 | 2) => (shared, frames, 1.0),
                    (SCREEN, _) => (shared * 3 / 5, frames, 1.5),
                    (_, 0 | 1) => (filmed, 24, 1.0),
                    (_, 2 | 3) => (filmed / 2, 24, 2.0),
                    _ => (filmed / 4, 15, 3.0),
                };
                encoding.max_bitrate = Some(most);
                encoding.max_framerate = Some(frames as f64);
                encoding.scale_resolution_down_by = Some(smaller);
                let _ = sender.set_parameters(parameters);
            }
        }
    }
}

/// Pede ao codificador qualidade de música para o som da tela. Sem isto, ele trata jogo e filme como voz.
/// Vale para toda faixa de som: com o mesmo número e pedidos diferentes, a ligação inteira é recusada. A voz se limita em `tune`.
pub fn richer(description: &str) -> String {
    let parts = description.split("\r\nm=").map(|part| {
        let opus = part.lines().find_map(|line| line.strip_prefix("a=rtpmap:")?.split_once(" opus/")).map(|(number, _)| number);
        match opus {
            Some(number) => part.replace(&format!("a=fmtp:{number} "), &format!("a=fmtp:{number} stereo=1;maxaveragebitrate={MUSIC};")),
            None => part.to_owned(),
        }
    });
    parts.collect::<Vec<_>>().join("\r\nm=")
}

impl Drop for Mesh {
    fn drop(&mut self) {
        self.peers.values().for_each(|peer| peer.connection.close());
    }
}
