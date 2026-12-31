//! Ícone ao lado do relógio e avisos do Windows.

use std::cell::OnceCell;
use std::io::Cursor;
use std::sync::mpsc::channel;
use std::thread;

use image::imageops::overlay;
use image::{ImageFormat, RgbaImage};
use slint::Window;
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    ITaskbarList3, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
    ShellExecuteW, Shell_NotifyIconW, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, HICON, LR_DEFAULTCOLOR, MF_STRING, MSG, PostMessageW, RegisterClassW,
    RegisterWindowMessageW, SW_SHOWNORMAL, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TrackPopupMenu, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_LBUTTONUP,
    WM_RBUTTONUP, WNDCLASSW,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::{art, game};

/// O mesmo desenho de `icone.svg`, no tamanho que o Windows usa.
const ICON: &[u8] = include_bytes!("../ui/icone.png");
const CLASS: PCWSTR = w!("MesinhaAoLadoDoRelogio");
const FROM_ICON: u32 = WM_APP + 1;
/// Outra cópia do programa pede para esta aparecer.
const CALLED: u32 = WM_APP + 2;

/// O que a pessoa fez fora da janela.
#[derive(Debug, PartialEq)]
pub enum Tap {
    Open,
    /// Clicou no último aviso.
    Alert,
    Quit,
}

struct Inside {
    taps: UnboundedSender<Tap>,
    icon: HICON,
    /// Mensagem que o Windows manda quando a barra de tarefas reinicia.
    taskbar: u32,
}

thread_local! {
    static INSIDE: OnceCell<Inside> = const { OnceCell::new() };
}

#[derive(Clone, Copy)]
pub struct Tray {
    window: isize,
    icon: isize,
    /// O Windows aceitou o ícone. Sem ele, não há como voltar para uma janela fechada.
    pub shown: bool,
}

fn data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: window, uID: 1, ..Default::default() }
}

/// Copia o que couber, com o zero que marca o fim e sem partir um emoji.
pub fn write(place: &mut [u16], text: &str) {
    let mut at = 0;
    for letter in text.chars() {
        if at + letter.len_utf16() >= place.len() {
            break;
        }
        at += letter.encode_utf16(&mut place[at..]).len();
    }
}

fn add(window: HWND) -> bool {
    let mut data = data(window);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = FROM_ICON;
    data.hIcon = INSIDE.with(|inside| inside.get().map(|inside| inside.icon)).unwrap_or_default();
    write(&mut data.szTip, "Mesinha");
    unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool()
}

fn tap(tap: Tap) {
    INSIDE.with(|inside| {
        if let Some(inside) = inside.get() {
            // Falha só se o programa está fechando.
            let _ = inside.taps.send(tap);
        }
    });
}

fn menu(window: HWND) -> Option<Tap> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("Abrir a Mesinha"));
        let _ = AppendMenuW(menu, MF_STRING, 2, w!("Fechar a Mesinha"));
        let mut place = POINT::default();
        let _ = GetCursorPos(&mut place);
        // Sem isto, o menu não some ao clicar fora dele.
        let _ = SetForegroundWindow(window);
        let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, place.x, place.y, None, window, None);
        let _ = DestroyMenu(menu);
        match choice.0 {
            1 => Some(Tap::Open),
            2 => Some(Tap::Quit),
            _ => None,
        }
    }
}

unsafe extern "system" fn answer(window: HWND, message: u32, wide: WPARAM, long: LPARAM) -> LRESULT {
    match message {
        FROM_ICON => match long.0 as u32 {
            WM_LBUTTONUP => tap(Tap::Open),
            NIN_BALLOONUSERCLICK => tap(Tap::Alert),
            WM_RBUTTONUP => {
                if let Some(choice) = menu(window) {
                    tap(choice);
                }
            }
            _ => {}
        },
        CALLED => tap(Tap::Open),
        _ if INSIDE.with(|inside| inside.get().is_some_and(|inside| inside.taskbar == message)) => {
            add(window);
        }
        _ => return unsafe { DefWindowProcW(window, message, wide, long) },
    }
    LRESULT(0)
}

fn icon(png: &[u8]) -> windows::core::Result<HICON> {
    unsafe { CreateIconFromResourceEx(png, true, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR) }
}

fn drawn(picture: &RgbaImage) -> Option<HICON> {
    let mut png = Cursor::new(Vec::new());
    picture.write_to(&mut png, ImageFormat::Png).ok()?;
    icon(png.get_ref()).ok()
}

/// Põe o número sobre o botão da janela na barra de tarefas. Zero tira.
pub fn mark(window: &Window, count: usize) {
    let Some(window) = game::handle(window) else { return };
    let ball = if count == 0 { None } else { drawn(&art::badge(count, 32)) };
    unsafe {
        if let Ok(bar) = CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            && bar.HrInit().is_ok()
        {
            let _ = bar.SetOverlayIcon(window, ball.unwrap_or_default(), &HSTRING::from(format!("{count} novidades")));
        }
        // O Windows fica com uma cópia.
        if let Some(ball) = ball {
            let _ = DestroyIcon(ball);
        }
    }
}

/// Janela que nunca aparece: é por ela que o Windows conta os cliques no ícone.
fn open(taps: UnboundedSender<Tap>) -> windows::core::Result<(HWND, HICON)> {
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null())?;
        let icon = icon(ICON)?;
        let class = WNDCLASSW { lpfnWndProc: Some(answer), hInstance: module.into(), lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&class);
        let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
        INSIDE.with(|inside| drop(inside.set(Inside { taps, icon, taskbar })));
        let window =
            CreateWindowExW(WINDOW_EX_STYLE::default(), CLASS, w!("Mesinha"), WINDOW_STYLE::default(), 0, 0, 0, 0, None, None, Some(module.into()), None)?;
        Ok((window, icon))
    }
}

/// O ícone tem a própria linha de execução, porque o menu dele para tudo enquanto está aberto.
pub fn start(taps: UnboundedSender<Tap>) -> Option<Tray> {
    let (ready, place) = channel();
    thread::spawn(move || {
        let Ok((window, icon)) = open(taps) else { return };
        let tray = Tray { window: window.0 as isize, icon: icon.0 as isize, shown: add(window) };
        if ready.send(tray).is_err() {
            return;
        }
        let mut message = MSG::default();
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            unsafe { DispatchMessageW(&message) };
        }
    });
    place.recv().ok()
}

impl Tray {
    fn window(&self) -> HWND {
        HWND(self.window as *mut _)
    }

    // shortcut: clicar em um aviso antigo abre a conversa do mais recente; trocar pelo aviso moderno do Windows se incomodar.
    pub fn alert(&self, title: &str, body: &str) {
        let mut data = data(self.window());
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_USER;
        data.hBalloonIcon = HICON(self.icon as *mut _);
        write(&mut data.szInfoTitle, title);
        write(&mut data.szInfo, body);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    /// Põe o número sobre o ícone. Zero volta ao desenho limpo.
    // shortcut: se a barra de tarefas reiniciar, o número só volta quando mudar; rever se incomodar.
    pub fn count(&self, count: usize) {
        let ball = if count == 0 { None } else { image::load_from_memory(ICON).ok() }.and_then(|whole| {
            let mut whole = whole.into_rgba8();
            overlay(&mut whole, &art::badge(count, 20), 12, 12);
            drawn(&whole)
        });
        let mut data = data(self.window());
        data.uFlags = NIF_ICON;
        data.hIcon = ball.unwrap_or(HICON(self.icon as *mut _));
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        if let Some(ball) = ball {
            let _ = unsafe { DestroyIcon(ball) };
        }
    }

    /// Sem isto, o ícone fica lá até o mouse passar por cima.
    pub fn remove(&self) {
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data(self.window())) };
    }

    #[cfg(test)]
    pub fn pretend(&self, balloon: bool) {
        let long = if balloon { NIN_BALLOONUSERCLICK } else { WM_LBUTTONUP };
        unsafe { PostMessageW(Some(self.window()), FROM_ICON, WPARAM(0), LPARAM(long as isize)) }.unwrap();
    }
}

/// Abre o endereço no navegador da pessoa. Quem chama garante que ele é da web.
pub fn browse(address: &str) -> bool {
    let place = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(address), None, None, SW_SHOWNORMAL) };
    // Até 32 é código de erro.
    place.0 as usize > 32
}

/// Se outra Mesinha está aberta.
pub fn one_is_open() -> bool {
    unsafe { FindWindowW(CLASS, PCWSTR::null()) }.is_ok()
}

/// Mostra a janela da Mesinha que já está aberta. Devolve se havia uma.
pub fn wake_open_one() -> bool {
    unsafe {
        let Ok(window) = FindWindowW(CLASS, PCWSTR::null()) else { return false };
        // Só quem a pessoa acabou de abrir pode deixar outro programa passar para a frente.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        PostMessageW(Some(window), CALLED, WPARAM(0), LPARAM(0)).is_ok()
    }
}
