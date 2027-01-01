//! Troca do próprio programa por uma versão nova: confere, guarda ao lado e troca ao reiniciar.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

use flate2::read::GzDecoder;
use serde_json::Value;
use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
use windows::core::PCWSTR;

use crate::settings;

/// Número desta compilação, dado pelo GitHub. Sem ele, o programa nunca se troca.
pub const BUILD: i64 = match option_env!("MESINHA_BUILD") {
    Some(text) => number(text),
    None => i64::MAX,
};
/// O programa novo é aberto com isto e espera o antigo sair.
pub const RENEWED: &str = "--atualizada";
/// Bem acima do tamanho do programa: um arquivo que não acaba não enche a memória.
const MOST: u64 = 300 * 1024 * 1024;

const fn number(text: &str) -> i64 {
    let (bytes, mut at, mut value) = (text.as_bytes(), 0, 0);
    if bytes.is_empty() {
        return i64::MAX;
    }
    while at < bytes.len() {
        assert!(bytes[at].is_ascii_digit(), "MESINHA_BUILD precisa ser um número");
        value = value * 10 + (bytes[at] - b'0') as i64;
        at += 1;
    }
    value
}

/// Uma versão mais nova que esta.
#[derive(Clone, Debug, PartialEq)]
pub struct News {
    pub build: i64,
    /// Tamanho do arquivo compactado, para a barra de progresso.
    pub packed: u64,
    sum: String,
    /// De onde baixar sem gastar o tráfego do nosso servidor. O arquivo é conferido pela soma que ele deu.
    pub url: Option<String>,
}

impl News {
    pub fn read(info: &Value, own: i64) -> Option<News> {
        let build = info["build"].as_i64().filter(|build| *build > own)?;
        let url = info["url"].as_str().filter(|url| url.starts_with("https://")).map(str::to_owned);
        Some(News { build, packed: info["packed"].as_u64()?, sum: info["sha256"].as_str()?.to_owned(), url })
    }

    // shortcut: a confiança é na conexão com o nosso servidor; assinar as versões se ele passar a ser cuidado por mais gente.
    /// Abre e confere o que chegou.
    pub fn unpack(&self, packed: &[u8]) -> Result<Vec<u8>, String> {
        let mut program = Vec::new();
        let read = GzDecoder::new(packed).take(MOST).read_to_end(&mut program);
        let sum: String = Sha256::digest(&program).iter().map(|byte| format!("{byte:02x}")).collect();
        if read.is_err() || sum != self.sum || !program.starts_with(b"MZ") {
            return Err("A versão nova chegou com defeito. Tente de novo.".into());
        }
        Ok(program)
    }
}

/// Embaralha ou abre com a chave que o Windows guarda para esta pessoa: copiado para outro computador ou lido por outra conta, não serve.
fn locked(data: &[u8], open: bool) -> Option<Vec<u8>> {
    let from = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut to = CRYPT_INTEGER_BLOB::default();
    unsafe {
        let done = if open {
            CryptUnprotectData(&from, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut to)
        } else {
            CryptProtectData(&from, PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut to)
        };
        done.ok()?;
        let out = std::slice::from_raw_parts(to.pbData, to.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(to.pbData as *mut _)));
        Some(out)
    }
}

/// Deixa a sessão para a versão nova. Se não der, a pessoa só entra com a senha de novo.
pub fn hand_over(session: &str) {
    if let (Some(place), Some(data)) = (settings::handoff(), locked(session.as_bytes(), false)) {
        let _ = place.parent().map(fs::create_dir_all);
        let _ = fs::write(place, data);
    }
}

/// Pega a sessão que a versão anterior deixou. Ela serve uma vez só.
pub fn take_over() -> Option<String> {
    let place = settings::handoff()?;
    let data = fs::read(&place).ok();
    let _ = fs::remove_file(place);
    String::from_utf8(locked(&data?, true)?).ok()
}

fn beside(own: &Path, kind: &str) -> PathBuf {
    own.with_extension(kind)
}

/// Guarda a versão nova ao lado desta, na mesma pasta.
pub fn keep(own: &Path, program: &[u8]) -> Result<(), String> {
    fs::write(beside(own, "novo"), program).map_err(|_| {
        let _ = fs::remove_file(beside(own, "novo"));
        "Não deu para guardar a versão nova. Confira se há espaço e se a pasta da Mesinha aceita arquivos.".into()
    })
}

/// O Windows não deixa apagar um programa aberto, mas deixa mudar o nome dele.
pub fn swap(own: &Path) -> Result<(), String> {
    let (old, new) = (beside(own, "antigo"), beside(own, "novo"));
    let refused = |_| "Não deu para trocar o programa. Feche a Mesinha e abra de novo para tentar outra vez.".to_owned();
    let _ = fs::remove_file(&old);
    if !new.exists() {
        return Err("A versão nova não está mais na pasta. Baixe de novo.".into());
    }
    fs::rename(own, &old).map_err(refused)?;
    fs::rename(&new, own).map_err(|error| {
        // Sem isto, a pessoa ficaria sem programa nenhum.
        let _ = fs::rename(&old, own);
        refused(error)
    })
}

/// Abre a versão que acabou de tomar o lugar desta. Se ela não abrir, volta tudo.
pub fn relaunch(own: &Path) -> Result<(), String> {
    swap(own)?;
    Command::new(own).arg(RENEWED).spawn().map(drop).map_err(|_| {
        let _ = fs::rename(own, beside(own, "novo"));
        let _ = fs::rename(beside(own, "antigo"), own);
        "O Windows não abriu a versão nova. Continue nesta e tente mais tarde.".into()
    })
}

/// Apaga o que sobrou da troca. O programa antigo pode levar um instante para soltar o arquivo.
pub fn tidy(own: &Path) {
    let _ = fs::remove_file(beside(own, "novo"));
    for _ in 0..20 {
        match fs::remove_file(beside(own, "antigo")) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => sleep(Duration::from_millis(500)),
            _ => return,
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use serde_json::json;

    use super::*;

    /// Um programa de mentira, como o GitHub publica: o que dizer dele e o arquivo compactado.
    pub fn published(build: i64, program: &[u8]) -> (Value, Vec<u8>) {
        let mut packer = GzEncoder::new(Vec::new(), Compression::fast());
        packer.write_all(program).unwrap();
        let packed = packer.finish().unwrap();
        let sum: String = Sha256::digest(program).iter().map(|byte| format!("{byte:02x}")).collect();
        (json!({ "build": build, "packed": packed.len(), "sha256": sum }), packed)
    }

    #[test]
    fn only_a_newer_and_whole_version_is_taken() {
        let (info, packed) = published(8, b"MZ versao nova");
        assert_eq!((News::read(&info, 8), News::read(&info, i64::MAX), News::read(&json!({}), 1)), (None, None, None));
        let news = News::read(&info, 7).unwrap();
        assert_eq!(news.unpack(&packed).unwrap(), b"MZ versao nova");
        let from = |url: &str| {
            let mut info = info.clone();
            info["url"] = url.into();
            News::read(&info, 7).unwrap().url
        };
        assert_eq!((news.url.clone(), from("http://a.b/c"), from("https://a.b/c")), (None, None, Some("https://a.b/c".into())));
        assert!(news.unpack(&packed[..packed.len() - 4]).is_err());
        assert!(news.unpack(&published(8, b"MZ outra coisa").1).is_err());
        let (info, packed) = published(8, b"nem programa e");
        assert!(News::read(&info, 7).unwrap().unpack(&packed).is_err());
        assert_eq!((number("120"), number("")), (120, i64::MAX));
    }

    #[test]
    fn a_session_is_unreadable_on_disk_and_serves_once() {
        let closed = locked(b"varanda_sid=segredo", false).unwrap();
        assert!(!closed.windows(7).any(|part| part == b"segredo"));
        assert_eq!(locked(&closed, true).unwrap(), b"varanda_sid=segredo");
        assert!(locked(b"lixo", true).is_none());
    }

    #[test]
    fn the_swap_keeps_a_working_program_at_every_step() {
        let folder = std::env::temp_dir().join(format!("mesinha-troca-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        // O nome que a pessoa deu ao arquivo não muda.
        let own = folder.join("Minha Mesinha (1).exe");
        fs::write(&own, "antiga").unwrap();
        assert!(swap(&own).is_err());
        assert_eq!(fs::read(&own).unwrap(), b"antiga");
        keep(&own, b"nova").unwrap();
        swap(&own).unwrap();
        assert_eq!(fs::read(&own).unwrap(), b"nova");
        tidy(&own);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        // Uma versão que o Windows não abre devolve a que funcionava.
        keep(&own, b"nao abre").unwrap();
        assert!(relaunch(&own).is_err());
        assert_eq!(fs::read(&own).unwrap(), b"nova");
        fs::remove_dir_all(folder).unwrap();
        assert!(keep(&own, b"nova").is_err());
    }
}
