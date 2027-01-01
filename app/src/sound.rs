//! O som da chamada: mistura as vozes, corta o eco do microfone e gera os sons do app.

use std::collections::{HashMap, VecDeque};
use std::f32::consts::TAU;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, DeviceId, ErrorKind, Stream, StreamConfig};
use nnnoiseless::DenoiseState;
use livekit::webrtc::native::apm::AudioProcessingModule;
use livekit::webrtc::native::audio_resampler::AudioResampler;

/// Todo o som corre a 48 mil amostras por segundo, em um canal só.
pub const RATE: u32 = 48_000;
/// 10 ms, o passo do cancelador de eco.
pub const BLOCK: usize = RATE as usize / 100;
/// Espera antes de começar a tocar uma voz, para um atraso da internet não virar corte.
const AHEAD: usize = 2 * BLOCK;
/// Passou disso, a voz está atrasada e pula para o presente.
const BEHIND: usize = 12 * BLOCK;

pub type Echo = Arc<Mutex<AudioProcessingModule>>;

pub fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A redução de ruído que só deixa passar voz.
pub const ISOLATED: i32 = 2;

/// Ajustes de som da pessoa. Volumes em por cento.
#[derive(Clone, Debug, PartialEq)]
pub struct Tuning {
    pub microphone: i32,
    pub speaker: i32,
    /// Painel de sons.
    pub board: i32,
    pub echo: bool,
    /// Redução de ruído: 0 desligada, 1 leve e 2 voz isolada.
    pub noise: i32,
    /// Altura, de 0 a 100, a partir da qual a voz passa. 0 deixa passar tudo.
    pub gate: i32,
    /// Sons de aviso desligados.
    pub silent: Vec<String>,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning { microphone: 100, speaker: 100, board: 100, echo: true, noise: ISOLATED, gate: 0, silent: Vec::new() }
    }
}

/// Corte de eco e redução de ruído leve, se a pessoa quiser, volume automático e filtro de graves.
/// Com a voz isolada, o volume automático fica para depois da limpeza, em `Booth`.
pub fn echo(tuning: &Tuning) -> Echo {
    Arc::new(Mutex::new(processor(tuning)))
}

pub fn processor(tuning: &Tuning) -> AudioProcessingModule {
    AudioProcessingModule::new(tuning.echo, tuning.noise != ISOLATED, true, tuning.noise == 1)
}

/// A voz isolada: uma rede neural tira o barulho e diz se há alguém falando.
struct Booth {
    network: Box<DenoiseState<'static>>,
    /// O volume automático vem depois: antes, levantaria o barulho junto.
    leveler: AudioProcessingModule,
    /// Blocos desde a última fala.
    silent: u32,
    gain: f32,
}

impl Booth {
    /// Chance de ser voz a partir da qual o som passa inteiro.
    const VOICE: f32 = 0.5;
    /// Blocos de 10 ms que ainda passam depois da fala.
    const LINGER: u32 = 30;
    /// O que sobra entre as falas. Não é zero, para o começo de uma palavra não sumir.
    const REST: f32 = 0.05;

    fn new() -> Self {
        Booth { network: DenoiseState::new(), leveler: AudioProcessingModule::new(false, true, false, false), silent: Self::LINGER, gain: Self::REST }
    }

    fn clean(&mut self, block: &mut [i16]) {
        if block.len() != BLOCK {
            return;
        }
        let heard: Vec<f32> = block.iter().map(|sample| f32::from(*sample)).collect();
        let mut clean = [0f32; BLOCK];
        let voice = self.network.process_frame(&mut clean, &heard);
        self.silent = if voice >= Self::VOICE { 0 } else { self.silent.saturating_add(1) };
        // Abre em 5 ms e fecha em 150, para não estalar.
        let (wanted, pace) = if self.silent <= Self::LINGER { (1.0, 1.0 / 240.0) } else { (Self::REST, 1.0 / 7200.0) };
        for (sample, clean) in block.iter_mut().zip(clean) {
            self.gain += (wanted - self.gain).clamp(-pace, pace);
            *sample = (clean * self.gain) as i16;
        }
        // Sem o volume automático, a voz ainda sai, só mais baixa.
        let _ = self.leveler.process_stream(block, RATE as i32, 1);
    }
}

/// O que a voz atravessa antes de sair: a voz isolada, o volume do microfone e o silêncio entre as falas.
#[derive(Default)]
pub struct Gate {
    left: u32,
    booth: Option<Booth>,
}

impl Gate {
    /// Blocos de 10 ms em que a voz ainda passa depois de baixar, para não comer o fim das palavras.
    const LINGER: u32 = 30;

    /// Devolve a altura do que entrou, de 0 a 100, na mesma medida de `Tuning::gate`.
    pub fn pass(&mut self, block: &mut [i16], tuning: &Tuning) -> i32 {
        if tuning.noise == ISOLATED {
            self.booth.get_or_insert_with(Booth::new).clean(block);
        } else {
            self.booth = None;
        }
        block.iter_mut().for_each(|sample| *sample = (f32::from(*sample) * tuning.microphone as f32 / 100.0) as i16);
        let power = block.iter().map(|sample| f32::from(*sample).powi(2)).sum::<f32>() / block.len().max(1) as f32;
        let loud = ((power.sqrt() / 4000.0).sqrt() * 100.0).min(100.0) as i32;
        self.left = if loud >= tuning.gate { Self::LINGER } else { self.left.saturating_sub(1) };
        if self.left == 0 {
            block.fill(0);
        }
        loud
    }
}

#[derive(Default)]
struct Line {
    person: i64,
    waiting: VecDeque<i16>,
    playing: bool,
}

/// Junta as vozes da chamada e os sons do app.
#[derive(Default)]
pub struct Mixer {
    lines: HashMap<String, Line>,
    /// Volume por pessoa: 1 é o normal.
    volumes: HashMap<i64, f32>,
    effects: Vec<VecDeque<i16>>,
    pub deaf: bool,
    /// Volume de tudo; sem nada, o normal.
    pub master: Option<f32>,
}

impl Mixer {
    pub fn volume(&mut self, person: i64, volume: f32) {
        self.volumes.insert(person, volume);
    }

    pub fn voice(&mut self, line: &str, person: i64, samples: &[i16]) {
        let line = self.lines.entry(line.to_owned()).or_default();
        line.person = person;
        line.waiting.extend(samples);
        if line.waiting.len() > BEHIND {
            line.waiting.drain(..line.waiting.len() - AHEAD);
        }
    }

    pub fn hang_up(&mut self, line: &str) {
        self.lines.remove(line);
    }

    pub fn effect(&mut self, samples: Vec<i16>) {
        self.effects.push(samples.into());
    }

    /// Quanto falta dos sons do app.
    pub fn left(&self) -> usize {
        self.effects.iter().map(VecDeque::len).sum()
    }

    /// Os próximos 10 ms.
    pub fn block(&mut self) -> Vec<i16> {
        let mut sum = vec![0f32; BLOCK];
        for line in self.lines.values_mut() {
            line.playing = line.waiting.len() >= if line.playing { BLOCK } else { AHEAD };
            if line.playing {
                let volume = self.volumes.get(&line.person).copied().unwrap_or(1.0);
                sum.iter_mut().zip(line.waiting.drain(..BLOCK)).for_each(|(sum, sample)| *sum += sample as f32 * volume);
            }
        }
        for effect in &mut self.effects {
            let length = effect.len().min(BLOCK);
            sum.iter_mut().zip(effect.drain(..length)).for_each(|(sum, sample)| *sum += sample as f32);
        }
        self.effects.retain(|effect| !effect.is_empty());
        // Converter para i16 já segura o que passar do limite.
        sum.into_iter().map(|sample| if self.deaf { 0 } else { (sample * self.master.unwrap_or(1.0)) as i16 }).collect()
    }
}

/// Microfone ou alto-falante, com o número que o identifica entre uma chamada e outra.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gadget {
    pub id: String,
    pub name: String,
}

fn gadget(device: Device) -> Option<Gadget> {
    Some(Gadget { id: device.id().ok()?.to_string(), name: device.description().ok()?.name().to_owned() })
}

pub fn microphones() -> Vec<Gadget> {
    cpal::default_host().input_devices().map(|devices| devices.filter_map(gadget).collect()).unwrap_or_default()
}

pub fn speakers() -> Vec<Gadget> {
    cpal::default_host().output_devices().map(|devices| devices.filter_map(gadget).collect()).unwrap_or_default()
}

/// Nome do microfone e da saída que o Windows usa quando ninguém escolhe.
pub fn usual() -> [String; 2] {
    let host = cpal::default_host();
    [host.default_input_device(), host.default_output_device()].map(|device| device.and_then(gadget).map(|gadget| gadget.name).unwrap_or_default())
}

/// O aparelho escolhido ou, se ele não está ligado, o padrão do Windows.
fn chosen(wanted: &str, fallback: impl FnOnce(&cpal::Host) -> Option<Device>) -> Option<Device> {
    let host = cpal::default_host();
    let found = DeviceId::from_str(wanted).ok().and_then(|id| host.device_by_id(&id));
    found.or_else(|| fallback(&host))
}

/// Toca o que o misturador entrega. `broken` avisa quando o aparelho some.
pub fn open_speaker(wanted: &str, mixer: Arc<Mutex<Mixer>>, echo: Option<Echo>, broken: impl Fn() + Send + 'static) -> Result<Stream, String> {
    let missing = "Nenhuma saída de som encontrada. Ligue uma caixa de som ou um fone.";
    let device = chosen(wanted, |host| host.default_output_device()).ok_or(missing)?;
    let channels = device.default_output_config().map_err(|_| missing)?.channels();
    let config = StreamConfig { channels, sample_rate: RATE, buffer_size: BufferSize::Default };
    let mut ready: VecDeque<i16> = VecDeque::new();
    let play = move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
        for frame in out.chunks_mut(channels as usize) {
            if ready.is_empty() {
                let block = locked(&mixer).block();
                if let Some(echo) = &echo {
                    // Sem esta cópia, o eco só deixaria de ser cortado por 10 ms.
                    let _ = locked(echo).process_reverse_stream(&mut block.clone(), RATE as i32, 1);
                }
                ready.extend(block);
            }
            let sample = ready.pop_front().unwrap_or(0) as f32 / 32768.0;
            // Em caixas com mais de dois canais, só as da frente falam.
            frame.iter_mut().enumerate().for_each(|(channel, out)| *out = if channel < 2 { sample } else { 0.0 });
        }
    };
    let stream = device.build_output_stream(config, play, trouble(broken), None);
    let stream = stream.map_err(|_| "Não foi possível usar a saída de som. Escolha outra em Ajustes de voz.")?;
    stream.play().map_err(|_| "Não foi possível usar a saída de som. Escolha outra em Ajustes de voz.")?;
    Ok(stream)
}

/// Entrega blocos de 10 ms já sem eco enquanto `open` estiver ligado.
pub fn open_microphone(
    wanted: &str,
    echo: Echo,
    open: Arc<AtomicBool>,
    heard: impl Fn(Vec<i16>) + Send + 'static,
    broken: impl Fn() + Send + 'static,
) -> Result<Stream, String> {
    let missing = "Nenhum microfone encontrado. Ligue um e tente de novo.";
    let refused = |error: cpal::Error| match error.kind() {
        ErrorKind::PermissionDenied => "O Windows não liberou o microfone. Permita em Configurações, Privacidade e segurança, Microfone.",
        ErrorKind::DeviceBusy => "Outro programa está usando o microfone.",
        _ => "Não foi possível usar o microfone. Escolha outro em Ajustes de voz.",
    };
    let device = chosen(wanted, |host| host.default_input_device()).ok_or(missing)?;
    let config = device.default_input_config().map_err(refused)?.config();
    let (rate, channels) = (config.sample_rate, config.channels as u32);
    let step = (rate / 100 * channels) as usize;
    let mut waiting: Vec<i16> = Vec::new();
    let mut resampler = AudioResampler::default();
    let listen = move |samples: &[f32], _: &cpal::InputCallbackInfo| {
        waiting.extend(samples.iter().map(|sample| (sample * 32767.0) as i16));
        while waiting.len() >= step {
            let mut block = resampler.remix_and_resample(&waiting[..step], rate / 100, channels, rate, 1, RATE).to_vec();
            waiting.drain(..step);
            // O cancelador escuta sempre, para já estar afinado quando a pessoa falar.
            let clean = block.len() == BLOCK && locked(&echo).process_stream(&mut block, RATE as i32, 1).is_ok();
            if clean && open.load(Ordering::Relaxed) {
                heard(block);
            }
        }
    };
    let stream = device.build_input_stream(config, listen, trouble(broken), None).map_err(refused)?;
    stream.play().map_err(refused)?;
    Ok(stream)
}

/// Um corte passageiro não derruba o som; o resto pede para abrir o aparelho de novo.
fn trouble(broken: impl Fn() + Send + 'static) -> impl FnMut(cpal::Error) + Send + 'static {
    move |error| {
        if !matches!(error.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged) {
            broken();
        }
    }
}

/// Toca um som fora da chamada, na saída escolhida.
pub fn play(name: &'static str, wanted: String) {
    thread::spawn(move || {
        let samples = tones(name, 0.2);
        let length = Duration::from_millis(samples.len() as u64 * 1000 / RATE as u64 + 200);
        let mut mixer = Mixer::default();
        mixer.effect(samples);
        // Sem saída de som, a tela já mostra o que aconteceu.
        if let Ok(_speaker) = open_speaker(&wanted, Arc::new(Mutex::new(mixer)), None, || {}) {
            thread::sleep(length);
        }
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Wave {
    Sine,
    Triangle,
    Saw,
    /// Chiado filtrado em volta da frequência.
    Noise,
}

/// Frequência no começo e no fim, em Hz; início, duração e força.
struct Tone(Wave, f32, f32, f32, f32, f32);

/// Painel de sons, na ordem da tela. Os nomes são os que o servidor aceita.
pub const SOUNDS: [(&str, &str); 8] = [
    ("sino", "Sino"),
    ("tambor", "Tambor"),
    ("cuica", "Cuíca"),
    ("palmas", "Palmas"),
    ("grilo", "Grilo"),
    ("corneta", "Corneta"),
    ("vitoria", "Vitória"),
    ("queda", "Queda"),
];

/// Sons de aviso, na ordem dos ajustes.
pub const CUES: [(&str, &str); 6] = [
    ("mensagem", "Mensagem nova"),
    ("chamar", "Ligação"),
    ("entrar", "Entrar na chamada"),
    ("sair", "Sair da chamada"),
    ("mudo", "Desligar o microfone"),
    ("aberto", "Ligar o microfone"),
];

fn recipe(name: &str) -> Vec<Tone> {
    use Wave::*;
    let notes = |wave: Wave, step: f32, length: f32, pitches: &[f32]| {
        pitches.iter().enumerate().map(|(i, pitch)| Tone(wave, *pitch, *pitch, i as f32 * step, length, 1.0)).collect::<Vec<_>>()
    };
    match name {
        "sino" => vec![Tone(Sine, 880.0, 880.0, 0.0, 1.4, 1.0), Tone(Sine, 2217.0, 2217.0, 0.0, 0.8, 0.35), Tone(Sine, 3520.0, 3520.0, 0.0, 0.4, 0.2)],
        "tambor" => vec![Tone(Sine, 170.0, 48.0, 0.0, 0.35, 1.6), Tone(Noise, 900.0, 900.0, 0.0, 0.06, 1.0), Tone(Sine, 170.0, 48.0, 0.22, 0.4, 1.6)],
        "cuica" => vec![
            Tone(Triangle, 320.0, 760.0, 0.0, 0.16, 1.0),
            Tone(Triangle, 760.0, 380.0, 0.2, 0.2, 1.0),
            Tone(Triangle, 340.0, 820.0, 0.44, 0.16, 1.0),
        ],
        "palmas" => (0..9)
            .map(|i| {
                let pitch = 1300.0 + (i % 3) as f32 * 350.0;
                Tone(Noise, pitch, pitch, i as f32 * 0.13 + (i % 2) as f32 * 0.02, 0.07, 1.6)
            })
            .collect(),
        "grilo" => (0..9).map(|i| Tone(Sine, 4300.0, 4300.0, (i / 3) as f32 * 0.45 + (i % 3) as f32 * 0.06, 0.045, 1.4)).collect(),
        "corneta" => vec![Tone(Saw, 392.0, 392.0, 0.0, 0.18, 0.4), Tone(Saw, 392.0, 392.0, 0.22, 0.18, 0.4), Tone(Saw, 523.0, 523.0, 0.44, 0.6, 0.4)],
        "vitoria" => notes(Triangle, 0.12, 0.35, &[523.0, 659.0, 784.0, 1047.0]),
        "queda" => vec![Tone(Triangle, 620.0, 90.0, 0.0, 0.9, 1.0)],
        "entrar" => notes(Sine, 0.09, 0.14, &[440.0, 660.0]),
        "sair" => notes(Sine, 0.09, 0.14, &[660.0, 440.0]),
        "chamar" => notes(Triangle, 0.16, 0.24, &[587.0, 740.0, 880.0, 740.0]),
        "mensagem" => notes(Sine, 0.07, 0.16, &[784.0, 1047.0]),
        "mudo" => notes(Sine, 0.0, 0.1, &[392.0]),
        "aberto" => notes(Sine, 0.0, 0.1, &[587.0]),
        _ => Vec::new(),
    }
}

/// Todos os sons são gerados aqui, sem arquivo nenhum.
pub fn tones(name: &str, volume: f32) -> Vec<i16> {
    let tones = recipe(name);
    let rate = RATE as f32;
    let length = tones.iter().map(|tone| tone.3 + tone.4).fold(0.0, f32::max);
    let mut out = vec![0f32; (length * rate) as usize];
    for Tone(wave, from, to, at, length, gain) in tones {
        let samples = (length * rate) as usize;
        let (mut phase, mut seed) = (0f32, 0x2545_f491u32);
        // Filtro passa-faixa do chiado.
        let turn = TAU * from / rate;
        let width = turn.sin() / 2.0;
        let (mut inputs, mut outputs) = ([0f32; 2], [0f32; 2]);
        for (index, out) in out.iter_mut().skip((at * rate) as usize).take(samples).enumerate() {
            let time = index as f32 / rate;
            let sample = match wave {
                Wave::Sine => (phase * TAU).sin(),
                Wave::Triangle => 1.0 - 4.0 * (phase - 0.5).abs(),
                Wave::Saw => 2.0 * phase - 1.0,
                Wave::Noise => {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    let input = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                    let sample = (width * (input - inputs[1]) + 2.0 * turn.cos() * outputs[0] - (1.0 - width) * outputs[1]) / (1.0 + width);
                    inputs = [input, inputs[0]];
                    outputs = [sample, outputs[0]];
                    sample
                }
            };
            phase = (phase + from * (to / from).powf(time / length) / rate).fract();
            // Sobe em 8 ms, para não estalar, e some até o fim.
            let level = (time / 0.008).min(1.0) * 0.0001f32.powf(time / length);
            *out += sample * level * gain * volume;
        }
    }
    out.into_iter().map(|sample| (sample * 32767.0) as i16).collect()
}
