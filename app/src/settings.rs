//! Ajustes deste computador, em um arquivo de poucas letras na pasta de dados do Windows.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::call::Gadgets;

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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub gadgets: Gadgets,
    /// Tecla de falar; 0 deixa o microfone sempre aberto.
    pub talk_key: i32,
    /// Em por cento, só de quem não está no normal.
    pub volumes: HashMap<i64, i32>,
    /// Fechar a janela fecha o programa, em vez de ele ficar ao lado do relógio.
    pub closes: bool,
    /// Já contou que continua aberto ao lado do relógio.
    pub explained: bool,
    /// Tema e fundo da entrada, na ordem em que aparecem nos ajustes.
    pub look: i32,
    pub scene: i32,
    /// Não mostrar a chamada por cima do jogo.
    pub no_overlay: bool,
    pub places: Places,
}

fn place() -> Option<PathBuf> {
    // O nome antigo do programa: quem já usava não perde os ajustes.
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Varanda").join("ajustes.json"))
}

impl Settings {
    pub fn read(text: &str) -> Settings {
        let saved: Value = serde_json::from_str(text).unwrap_or_default();
        let name = |field: &str| saved[field].as_str().unwrap_or_default().to_owned();
        let volumes = saved["volumes"].as_object().into_iter().flatten();
        let volumes = volumes.filter_map(|(person, volume)| Some((person.parse().ok()?, volume.as_i64()?.clamp(0, 200) as i32)));
        let choice = |field: &str, count: i64| saved[field].as_i64().filter(|at| (0..count).contains(at)).unwrap_or(0) as i32;
        Settings {
            gadgets: Gadgets { microphone: name("microfone"), speaker: name("saida"), camera: name("camera") },
            talk_key: saved["tecla"].as_i64().filter(|key| (1..255).contains(key)).unwrap_or(0) as i32,
            volumes: volumes.collect(),
            closes: saved["fechar"] == true,
            explained: saved["explicado"] == true,
            look: choice("tema", 5),
            scene: choice("fundo", 6),
            no_overlay: saved["semOverlay"] == true,
            places: serde_json::from_value(saved["quadros"].clone()).map(Places).unwrap_or_default(),
        }
    }

    pub fn text(&self) -> String {
        let volumes: HashMap<String, i32> = self.volumes.iter().map(|(person, volume)| (person.to_string(), *volume)).collect();
        let Gadgets { microphone, speaker, camera } = &self.gadgets;
        let saved = json!({
            "microfone": microphone, "saida": speaker, "camera": camera, "tecla": self.talk_key, "volumes": volumes,
            "fechar": self.closes, "explicado": self.explained,
            "tema": self.look, "fundo": self.scene, "semOverlay": self.no_overlay, "quadros": self.places.0,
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
