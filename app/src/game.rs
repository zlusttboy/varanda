//! O que o Windows precisa para uma janela ficar por cima do jogo. Nada entra no jogo: são janelas comuns, só que transparentes.

use slint::Window;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{COLORREF, CloseHandle, HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, LWA_ALPHA,
    LWA_COLORKEY, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use windows::core::PWSTR;

/// A cor de fundo de `Overlay`, que some.
const KEY: COLORREF = COLORREF(0x0001_0101);
/// Programas que ocupam a tela inteira sem ser jogo.
const OTHERS: [&str; 9] = ["explorer", "chrome", "msedge", "firefox", "opera", "brave", "vivaldi", "vlc", "powerpnt"];

/// Um jogo na frente: a janela dele e a tela que ocupa.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Game {
    window: isize,
    pub area: (i32, i32, i32, i32),
}

fn program(process: u32) -> String {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) else { return String::new() };
        let mut name = [0u16; 512];
        let mut length = name.len() as u32;
        let asked = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut length);
        let _ = CloseHandle(handle);
        if asked.is_err() { String::new() } else { String::from_utf16_lossy(&name[..length as usize]) }
    }
}

/// Se o programa pode ser um jogo, pelo nome do arquivo dele.
pub fn plays(path: &str) -> bool {
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default().to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    !name.is_empty() && !OTHERS.contains(&name)
}

// shortcut: jogo é o que ocupa a tela inteira e não está em `OTHERS`; trocar por uma lista da pessoa se aparecer onde não deve.
pub fn in_front() -> Option<Game> {
    unsafe {
        let window = GetForegroundWindow();
        let (mut area, mut process) = (RECT::default(), 0);
        GetWindowRect(window, &mut area).ok()?;
        GetWindowThreadProcessId(window, Some(&mut process));
        let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONULL), &mut screen).as_bool() {
            return None;
        }
        let whole = screen.rcMonitor;
        let fills = area.left <= whole.left && area.top <= whole.top && area.right >= whole.right && area.bottom >= whole.bottom;
        if !fills || process == std::process::id() {
            return None;
        }
        let mut class = [0u16; 32];
        let length = GetClassNameW(window, &mut class) as usize;
        let desktop = ["Progman", "WorkerW"].contains(&String::from_utf16_lossy(&class[..length]).as_str());
        let area = (whole.left, whole.top, whole.right - whole.left, whole.bottom - whole.top);
        (!desktop && plays(&program(process))).then_some(Game { window: window.0 as isize, area })
    }
}

impl Game {
    /// Devolve o teclado ao jogo.
    pub fn resume(&self) {
        let _ = unsafe { SetForegroundWindow(HWND(self.window as *mut _)) };
    }
}

pub fn handle(window: &Window) -> Option<HWND> {
    window.with_winit_window(|window| match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut _)),
        _ => None,
    })?
}

/// Põe a janela por cima de tudo, na área pedida, sem tirar o teclado de ninguém. Sem área, ela sai da vista.
/// `strength` vai de 0 a 255; `see_through` deixa os cliques passarem para o jogo. Devolve se a janela já existe.
pub fn lay(window: &Window, area: Option<(i32, i32, i32, i32)>, strength: u8, see_through: bool) -> bool {
    let Some(window) = handle(window) else { return false };
    unsafe {
        let old = GetWindowLongPtrW(window, GWL_EXSTYLE);
        let through = if see_through { WS_EX_TRANSPARENT | WS_EX_NOACTIVATE } else { Default::default() };
        // Toda janela nasce com `WS_EX_APPWINDOW`, que a põe na barra de tarefas e vale mais que `WS_EX_TOOLWINDOW`.
        let style = (old & !((WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_APPWINDOW).0 as isize)) | (WS_EX_LAYERED | WS_EX_TOOLWINDOW | through).0 as isize;
        if style != old {
            if old & WS_EX_APPWINDOW.0 as isize != 0 {
                // A barra de tarefas só tira o botão de quem some e volta.
                let _ = ShowWindow(window, SW_HIDE);
            }
            SetWindowLongPtrW(window, GWL_EXSTYLE, style);
        }
        let _ = SetLayeredWindowAttributes(window, KEY, strength, LWA_COLORKEY | LWA_ALPHA);
        let (x, y, width, height) = area.unwrap_or((-32_000, -32_000, 1, 1));
        let _ = SetWindowPos(window, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    true
}

/// Traz o teclado e solta o mouse do jogo, para usar os quadros.
pub fn focus(window: &Window) {
    let Some(window) = handle(window) else { return };
    unsafe {
        // O Windows só deixa passar à frente quem divide o teclado com o programa que está nela.
        let (front, own) = (GetWindowThreadProcessId(GetForegroundWindow(), None), GetCurrentThreadId());
        let joined = front != 0 && front != own && AttachThreadInput(own, front, true).as_bool();
        let _ = SetForegroundWindow(window);
        if joined {
            let _ = AttachThreadInput(own, front, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_and_the_desktop_are_not_games() {
        assert!(plays(r"D:\Jogos\Rota77\rota77.exe") && plays("jogo"));
        assert!(!plays(r"C:\Windows\explorer.exe") && !plays(r"C:\Program Files\Google\Chrome\Application\CHROME.EXE") && !plays(""));
        // Procurar não pode quebrar, haja ou não um jogo.
        let _ = in_front();
    }
}
