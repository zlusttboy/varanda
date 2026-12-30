//! Abrir junto com o Windows: uma linha no lugar em que ele procura os programas de cada pessoa.

use std::path::Path;

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
use windows::core::{PCWSTR, w};

const PLACE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("Mesinha");

pub fn is_on() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, PLACE, NAME, RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

/// Devolve se deu certo.
pub fn set(program: Option<&Path>) -> bool {
    let Some(program) = program else { return unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, PLACE, NAME) }.is_ok() };
    let line: Vec<u16> = format!("\"{}\"", program.display()).encode_utf16().chain([0]).collect();
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PLACE, NAME, REG_SZ.0, Some(line.as_ptr().cast()), (line.len() * 2) as u32) }.is_ok()
}
