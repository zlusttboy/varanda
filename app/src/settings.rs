//! Ajustes deste computador, em um arquivo de poucas letras na pasta de dados do Windows.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::call::{Gadgets, Quality};
use crate::home::SHORTCUTS;
use crate::sound::{ISOLATED, Tuning};

/// Quadro por cima do jogo: ligado, fixo durante o jogo, da direita, de baixo e a distância das bordas.
pub type Place = (bool, bool, bool, bool, i32, i32);
/// Voz, ações rápidas, avisos e conversa, como vêm de fábrica.
pub const PLACES: [Place; 4] =
    [(true, true, false, false, 24, 88), (true, false, false, true, 24, 24), (true, true, true, false, 24, 170), (true, false, true, true, 24, 24)];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Places(pub [Place; 4]);

impl Default for Places {
    fn default() -> Self {
        Places(PLACES)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub gadgets: Gadgets,
    /// Tecla de falar; 0 deixa o microfone sempre aberto.
    pub talk_key: i32,
    /// Tecla que liga e desliga o microfone; 0 não há.
    pub mute_key: i32,
    pub tuning: Tuning,
    /// Tamanho das mensagens: 0 é o normal, -1 menor, 1 e 2 maiores.
    pub letter: i32,
    /// Opções ligadas, pelo nome que a tela usa.
    pub options: Vec<String>,
    pub quality: Quality,
    /// Uma combinação por ação; vazia, a ação fica sem atalho.
    pub shortcuts: Vec<String>,
    /// Quantas vezes a pessoa usou cada emoji.
    pub emojis: HashMap<String, i32>,
    /// Quem a pessoa marcou, por marca: hushed (não ouve), quiet (sem sons do painel), blind (sem vídeo) e ignored.
    pub marks: HashMap<String, HashSet<i64>>,
    /// Anotações sobre os outros.
    // shortcut: ficam neste computador; levar ao servidor se alguém usar dois.
    pub notes: HashMap<i64, String>,
    /// Em por cento, só de quem não está no normal.
    pub volumes: HashMap<i64, i32>,
    /// Fechar a janela fecha o programa, em vez de ele ficar ao lado do relógio.
    pub closes: bool,
    /// Já contou que continua aberto ao lado do relógio.
    pub explained: bool,
    /// Tema e fundo da entrada, na ordem em que aparecem nos ajustes.
    pub look: i32,
    pub scene: i32,
    /// Fundo do app: 0 nenhum, os da entrada a partir de 1 e, por último, a imagem da pessoa.
    pub wall: i32,
    /// Quanto ele escurece, de 0 a 90.
    pub dim: i32,
    /// Como a sala da chamada se arruma, na ordem do menu.
    pub stage: i32,
    /// Não mostrar a chamada por cima do jogo.
    pub no_overlay: bool,
    pub places: Places,
}

impl Default for Settings {
    /// Os de fábrica são os de um arquivo vazio.
    fn default() -> Self {
        Settings::read("")
    }
}

fn folder() -> Option<PathBuf> {
    // O nome antigo do programa: quem já usava não perde os ajustes.
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Varanda"))
}

fn place() -> Option<PathBuf> {
    Some(folder()?.join("ajustes.json"))
}

/// A imagem que a pessoa pôs de fundo, já reduzida.
pub fn wallpaper() -> Option<PathBuf> {
    Some(folder()?.join("fundo.jpg"))
}

/// A sessão, entre uma versão do programa e a seguinte.
pub fn handoff() -> Option<PathBuf> {
    Some(folder()?.join("sessao"))
}

impl Settings {
    pub fn read(text: &str) -> Settings {
        let saved: Value = serde_json::from_str(text).unwrap_or_default();
        let name = |field: &str| saved[field].as_str().unwrap_or_default().to_owned();
        let volumes = saved["volumes"].as_object().into_iter().flatten();
        let volumes = volumes.filter_map(|(person, volume)| Some((person.parse().ok()?, volume.as_i64()?.clamp(0, 200) as i32)));
        let key = |field: &str| saved[field].as_i64().filter(|key| (1..255).contains(key)).unwrap_or(0) as i32;
        let percent = |field: &str, most: i64, usual: i64| saved["som"][field].as_i64().unwrap_or(usual).clamp(0, most) as i32;
        let choice = |field: &str, count: i64| saved[field].as_i64().filter(|at| (0..count).contains(at)).unwrap_or(0) as i32;
        Settings {
            gadgets: Gadgets { microphone: name("microfone"), speaker: name("saida"), camera: name("camera") },
            talk_key: key("tecla"),
            mute_key: key("teclaMudo"),
            tuning: Tuning {
                microphone: percent("microfone", 200, 100),
                speaker: percent("saida", 200, 100),
                board: percent("painel", 200, 100),
                gate: percent("corte", 100, 0),
                echo: saved["som"]["eco"] != false,
                // Até a versão 99 era só ligada ou desligada: quem tinha ligada passa para a voz isolada.
                noise: saved["som"]["ruido"].as_i64().map_or(if saved["som"]["ruido"] == false { 0 } else { ISOLATED }, |kind| kind.clamp(0, 2) as i32),
                silent: serde_json::from_value(saved["som"]["calados"].clone()).unwrap_or_default(),
            },
            letter: saved["letra"].as_i64().unwrap_or(0).clamp(-1, 2) as i32,
            options: serde_json::from_value(saved["opcoes"].clone()).unwrap_or_default(),
            quality: Quality {
                camera: saved["qualidadeCamera"].as_i64().unwrap_or(1).clamp(0, 1) as i32,
                screen: saved["qualidadeTela"].as_i64().unwrap_or(1).clamp(0, 1) as i32,
                // Na versão 80, a fluida era a terceira qualidade da tela.
                pace: saved["quadrosTela"].as_i64().unwrap_or(i64::from(saved["qualidadeTela"] == 2)).clamp(0, 2) as i32,
            },
            shortcuts: SHORTCUTS.iter().enumerate().map(|(index, (_, usual))| saved["atalhos"][index].as_str().unwrap_or(usual).to_owned()).collect(),
            emojis: serde_json::from_value(saved["emojis"].clone()).unwrap_or_default(),
            marks: serde_json::from_value(saved["marcas"].clone()).unwrap_or_default(),
            notes: serde_json::from_value(saved["notas"].clone()).unwrap_or_default(),
            volumes: volumes.collect(),
            closes: saved["fechar"] == true,
            explained: saved["explicado"] == true,
            look: choice("tema", 5),
            scene: choice("fundo", crate::art::SCENES.len() as i64),
            wall: choice("fundoApp", crate::art::SCENES.len() as i64 + 2),
            dim: saved["escurecer"].as_i64().unwrap_or(40).clamp(0, 90) as i32,
            stage: choice("sala", 4),
            no_overlay: saved["semOverlay"] == true,
            places: serde_json::from_value(saved["quadros"].clone()).map(Places).unwrap_or_default(),
        }
    }

    pub fn marked(&self, mark: &str, person: i64) -> bool {
        self.marks.get(mark).is_some_and(|people| people.contains(&person))
    }

    /// Altura da voz de alguém: 1 é o normal.
    pub fn loudness(&self, person: i64) -> f32 {
        if self.marked("hushed", person) { 0.0 } else { self.volumes.get(&person).copied().unwrap_or(100) as f32 / 100.0 }
    }

    pub fn has(&self, option: &str) -> bool {
        self.options.iter().any(|on| on == option)
    }

    pub fn text(&self) -> String {
        let volumes: HashMap<String, i32> = self.volumes.iter().map(|(person, volume)| (person.to_string(), *volume)).collect();
        let Gadgets { microphone, speaker, camera } = &self.gadgets;
        let tuning = &self.tuning;
        let saved = json!({
            "microfone": microphone, "saida": speaker, "camera": camera, "tecla": self.talk_key, "volumes": volumes, "teclaMudo": self.mute_key, "letra": self.letter, "emojis": self.emojis, "marcas": self.marks, "notas": self.notes,
            "opcoes": self.options, "qualidadeCamera": self.quality.camera, "qualidadeTela": self.quality.screen, "quadrosTela": self.quality.pace, "atalhos": self.shortcuts,
            "som": {
                "microfone": tuning.microphone, "saida": tuning.speaker, "painel": tuning.board, "corte": tuning.gate,
                "eco": tuning.echo, "ruido": tuning.noise, "calados": tuning.silent,
            },
            "fechar": self.closes, "explicado": self.explained,
            "tema": self.look, "fundo": self.scene, "fundoApp": self.wall, "escurecer": self.dim, "sala": self.stage, "semOverlay": self.no_overlay, "quadros": self.places.0,
        });
        saved.to_string()
    }

    pub fn load() -> Settings {
        Settings::read(&place().and_then(|place| fs::read_to_string(place).ok()).unwrap_or_default())
    }

    /// Se não der para salvar, os ajustes valem até fechar o programa.
    pub fn save(&self) {
        if let Some(place) = place() {
            let _ = place.parent().map(fs::create_dir_all);
            let _ = fs::write(place, self.text());
        }
    }
}
