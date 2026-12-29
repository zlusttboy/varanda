//! Tecla de falar: vale com o Varanda atrás de outra janela, como um jogo.

use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyNameTextW, MAPVK_VK_TO_VSC, MapVirtualKeyW};

pub fn held(key: i32) -> bool {
    // O sinal do número diz se ela está apertada agora.
    unsafe { GetAsyncKeyState(key) < 0 }
}

/// Primeira tecla ou botão do mouse apertado agora, fora os dois cliques comuns.
pub fn pressed() -> Option<i32> {
    // 16 a 18 repetem Shift, Ctrl e Alt sem dizer o lado.
    (3..=254).filter(|key| !(16..=18).contains(key)).find(|key| held(*key))
}

pub fn name(key: i32) -> String {
    match key {
        4 => return "botão do meio do mouse".into(),
        5 | 6 => return format!("botão {} do mouse", key - 1),
        _ => {}
    }
    let mut text = [0u16; 64];
    let length = unsafe {
        let place = MapVirtualKeyW(key as u32, MAPVK_VK_TO_VSC) as i32;
        // Ctrl e Alt da direita, setas e o bloco acima delas só têm nome certo com este sinal.
        let far = matches!(key, 0x21..=0x2e | 0xa3 | 0xa5) as i32;
        GetKeyNameTextW(place << 16 | far << 24, &mut text)
    };
    if length > 0 { String::from_utf16_lossy(&text[..length as usize]) } else { format!("tecla {key}") }
}
