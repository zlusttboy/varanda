//! Mensagem de voz: gravar, guardar em um arquivo pequeno, desenhar as ondas e tocar.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::Stream;
use livekit::webrtc::native::audio_resampler::AudioResampler;

use crate::files;
use crate::sound::{self, BLOCK, Gate, Mixer, RATE, Tuning, locked};

/// Nome com que ela vai na mensagem.
pub const NAME: &str = "Mensagem de voz.wav";
/// Amostras por segundo da gravação: bastam para a voz, com um terço do tamanho.
// shortcut: sem compressão são 2 MB por minuto; comprimir se os 4 GB de arquivos começarem a encher.
const KEPT: u32 = 16_000;
/// Cabeçalho do arquivo que sai daqui.
const HEAD: usize = 44;
/// Maior gravação e o máximo de um áudio que se toca, em segundos.
pub const LONGEST: usize = 300;
const PLAYED: usize = 600;
/// Desenho das ondas: barras de 4 pontos, com 4 de intervalo.
const BARS: usize = 60;
const TALL: u32 = 64;

/// WAV de um canal, 16 bits.
pub fn pack(samples: &[i16]) -> Vec<u8> {
    let size = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(HEAD + size as usize);
    out.extend(b"RIFF");
    out.extend((HEAD as u32 - 8 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    // Sem compressão, um canal.
    out.extend([1, 0, 1, 0]);
    out.extend(KEPT.to_le_bytes());
    out.extend((KEPT * 2).to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    samples.iter().for_each(|sample| out.extend(sample.to_le_bytes()));
    out
}

/// Amostras em um canal só e quantas há por segundo. Nada se não é um WAV comum, de 16 bits.
fn open(data: &[u8]) -> Option<(Vec<i16>, u32)> {
    if data.get(..4)? != b"RIFF" || data.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut shape) = (12, None);
    loop {
        let name = data.get(at..at + 4)?;
        let size = u32::from_le_bytes(data.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        let start = at + 8;
        if name == b"fmt " {
            let part = data.get(start..start + 16)?;
            let word = |at: usize| u16::from_le_bytes([part[at], part[at + 1]]);
            let rate = u32::from_le_bytes([part[4], part[5], part[6], part[7]]);
            let common = word(0) == 1 && word(14) == 16 && (1..=2).contains(&word(2));
            // O conversor anda de 10 em 10 ms, que precisam dar um número inteiro de amostras.
            if !common || !(8_000..=96_000).contains(&rate) || rate % 100 != 0 {
                return None;
            }
            shape = Some((usize::from(word(2)), rate));
        } else if name == b"data" {
            let (channels, rate) = shape?;
            let end = start.saturating_add(size).min(data.len());
            let mix = |frame: &[u8]| {
                let sum: i32 = frame.chunks_exact(2).map(|pair| i32::from(i16::from_le_bytes([pair[0], pair[1]]))).sum();
                (sum / channels as i32) as i16
            };
            return Some((data[start..end].chunks_exact(2 * channels).take(PLAYED * rate as usize).map(mix).collect(), rate));
        }
        at = start.checked_add(size)?.checked_add(size % 2)?;
    }
}

/// O áudio pronto para tocar.
pub fn sounds(data: &[u8]) -> Option<Vec<i16>> {
    let (mut samples, rate) = open(data)?;
    if samples.is_empty() {
        return None;
    }
    let step = rate as usize / 100;
    samples.resize(samples.len().next_multiple_of(step), 0);
    let mut resampler = AudioResampler::default();
    Some(samples.chunks_exact(step).flat_map(|block| resampler.remix_and_resample(block, rate / 100, 1, rate, 1, RATE).to_vec()).collect())
}

/// As ondas, em branco sobre nada: a tela escolhe a cor. Nada se não é um áudio que se toca aqui.
pub fn waves(data: &[u8]) -> Option<Vec<u8>> {
    let (samples, _) = open(data)?;
    let part = samples.len().div_ceil(BARS).max(1);
    let levels: Vec<f32> = samples.chunks(part).map(|part| part.iter().map(|sample| f32::from(*sample).abs()).fold(0.0, f32::max)).collect();
    // Um quase silêncio continua baixo no desenho.
    let most = levels.iter().copied().fold(2000.0, f32::max);
    let width = BARS as u32 * 8;
    let dot = |x: u32, y: u32| {
        let level = levels.get(x as usize / 8).copied().unwrap_or(0.0) / most;
        let inside = x % 8 < 4 && (y as f32 - (TALL as f32 - 1.0) / 2.0).abs() < (level * TALL as f32).max(4.0) / 2.0;
        [255, 255, 255, if inside { 255 } else { 0 }]
    };
    let pixels = (0..TALL).flat_map(|y| (0..width).flat_map(move |x| dot(x, y))).collect();
    files::from_pixels(width as usize, TALL as usize, pixels)
}

pub fn clock(seconds: usize) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// Duração de uma mensagem de voz gravada aqui, pelo tamanho do arquivo.
pub fn length(size: usize) -> String {
    clock((size.saturating_sub(HEAD)).div_ceil(KEPT as usize * 2))
}

/// O microfone aberto para uma mensagem. Soltar fecha.
pub struct Recorder {
    _microphone: Stream,
    samples: Arc<Mutex<Vec<i16>>>,
    level: Arc<AtomicI32>,
}

impl Recorder {
    pub fn start(wanted: &str, tuning: &Tuning) -> Result<Recorder, String> {
        // Na mensagem entra tudo: o corte entre as falas é só da chamada.
        let tuning = Tuning { gate: 0, ..tuning.clone() };
        let (samples, level) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicI32::new(0)));
        let (kept, shown, echo) = (samples.clone(), level.clone(), sound::echo(&tuning));
        let tools = Mutex::new((AudioResampler::default(), Gate::default()));
        let hear = move |mut block: Vec<i16>| {
            let mut tools = locked(&tools);
            let (resampler, gate) = &mut *tools;
            shown.store(gate.pass(&mut block, &tuning), Ordering::Relaxed);
            let mut kept = locked(&kept);
            if kept.len() < LONGEST * KEPT as usize {
                kept.extend_from_slice(resampler.remix_and_resample(&block, BLOCK as u32, 1, RATE, 1, KEPT));
            }
        };
        let microphone = sound::open_microphone(wanted, echo, Arc::new(true.into()), hear, || {})?;
        Ok(Recorder { _microphone: microphone, samples, level })
    }

    pub fn seconds(&self) -> usize {
        locked(&self.samples).len() / KEPT as usize
    }

    /// De 0 a 100.
    pub fn level(&self) -> i32 {
        self.level.load(Ordering::Relaxed)
    }

    /// O arquivo pronto, ou nada se mal deu para dizer algo.
    pub fn finish(self) -> Option<Vec<u8>> {
        let samples = locked(&self.samples);
        (samples.len() >= KEPT as usize / 2).then(|| pack(&samples))
    }
}

/// Um áudio tocando. Soltar para.
pub struct Player {
    _speaker: Stream,
    mixer: Arc<Mutex<Mixer>>,
    total: usize,
}

impl Player {
    /// `from` vai de 0 a 1.
    pub fn start(wanted: &str, sounds: &[i16], from: f32) -> Result<Player, String> {
        let mut mixer = Mixer::default();
        mixer.effect(sounds[((sounds.len() as f32 * from) as usize).min(sounds.len())..].to_vec());
        let mixer = Arc::new(Mutex::new(mixer));
        let speaker = sound::open_speaker(wanted, mixer.clone(), None, || {})?;
        Ok(Player { _speaker: speaker, mixer, total: sounds.len() })
    }

    /// Quanto já tocou, de 0 a 1.
    pub fn share(&self) -> f32 {
        1.0 - locked(&self.mixer).left() as f32 / self.total.max(1) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_voice_message_comes_back_whole_with_its_length_and_waves() {
        let tone: Vec<i16> = (0..KEPT * 3 / 2).map(|at| ((at as f32 * 0.17).sin() * 9000.0) as i16).collect();
        let data = pack(&tone);
        assert_eq!(open(&data), Some((tone.clone(), KEPT)));
        assert_eq!((length(data.len()), clock(75)), ("0:02".into(), "1:15".into()));
        // Três vezes mais amostras para a caixa de som, e a voz não some no caminho.
        let sounds = sounds(&data).unwrap();
        assert_eq!(sounds.len(), tone.len() * 3);
        assert!(sounds[RATE as usize / 2..RATE as usize].iter().any(|sample| *sample > 7000));
        let drawn = files::picture(&waves(&data).unwrap(), files::SMALL).unwrap();
        assert_eq!((drawn.width(), drawn.height()), (480, TALL));
        assert!(drawn.as_slice()[(TALL / 2 * 480) as usize].a == 255 && drawn.as_slice()[4].a == 0);
    }

    #[test]
    fn a_broken_or_strange_audio_is_refused_without_falling() {
        let data = pack(&[5; 400]);
        for cut in 0..HEAD {
            assert!(open(&data[..cut]).is_none());
        }
        // O tamanho declarado passa do arquivo: toca o que há.
        let mut long = data.clone();
        long[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(open(&long).unwrap().0.len(), 400);
        let mut strange = data.clone();
        strange[24..28].copy_from_slice(&11_025u32.to_le_bytes());
        assert!(open(&strange).is_none() && waves(b"texto").is_none() && sounds(&pack(&[])).is_none());
    }
}
