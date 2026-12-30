//! O som de cada programa do computador, para passar junto com a tela só o que a pessoa permitir.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Media::Audio::*;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use windows::core::{HRESULT, HSTRING, IUnknown, Interface, PWSTR, Ref, Result, implement, w};

use crate::camera::Switch;
use crate::sound::{BLOCK, RATE, locked};

/// De quanto em quanto tempo procura programas que começaram ou pararam de tocar.
const LOOK: Duration = Duration::from_secs(1);
/// Som guardado de cada programa; passou disso, o mais velho sai, para não atrasar da imagem.
const KEPT: usize = BLOCK * 12;

/// Que programas os outros podem ouvir, pelo caminho do arquivo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Allowed {
    pub chosen: HashMap<String, bool>,
    /// Vale para quem não está em `chosen`, como um programa aberto depois.
    pub others: bool,
}

impl Allowed {
    pub fn passes(&self, path: &str) -> bool {
        self.chosen.get(path).copied().unwrap_or(self.others)
    }

    /// Só o programa dono da janela.
    pub fn only(window: u64) -> Allowed {
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(HWND(window as *mut _), Some(&mut process)) };
        Allowed { chosen: path_of(process).into_iter().map(|path| (path, true)).collect(), others: false }
    }
}

/// Programa que está com som aberto.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub path: String,
    pub name: String,
}

struct Session;

impl Session {
    fn start() -> Result<Session> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn path_of(process: u32) -> Option<String> {
    if process == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let (mut text, mut length) = ([0u16; 1024], 1024);
        let found = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(text.as_mut_ptr()), &mut length);
        let _ = CloseHandle(handle);
        found.ok()?;
        Some(String::from_utf16_lossy(&text[..length as usize]))
    }
}

/// Nome que o próprio programa se dá, como "Google Chrome", ou o do arquivo.
fn name_of(path: &str) -> String {
    let described = || unsafe {
        let file = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, data.as_mut_ptr() as _).ok()?;
        let (mut place, mut length) = (std::ptr::null_mut(), 0);
        if !VerQueryValueW(data.as_ptr() as _, w!("\\VarFileInfo\\Translation"), &mut place, &mut length).as_bool() || length < 4 {
            return None;
        }
        let (language, page) = (*(place as *const u16), *(place as *const u16).add(1));
        let query = HSTRING::from(format!("\\StringFileInfo\\{language:04x}{page:04x}\\FileDescription"));
        if !VerQueryValueW(data.as_ptr() as _, &query, &mut place, &mut length).as_bool() || length < 2 {
            return None;
        }
        let text = std::slice::from_raw_parts(place as *const u16, length as usize);
        let text = String::from_utf16_lossy(text);
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    described().unwrap_or_else(|| Path::new(path).file_stem().unwrap_or_default().to_string_lossy().into_owned())
}

/// Processos com som aberto em qualquer saída. O do Windows em si não tem processo e fica de fora.
fn sounding() -> Result<Vec<(u32, String)>> {
    let mut found = HashMap::new();
    unsafe {
        let every: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = every.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for index in 0..devices.GetCount()? {
            let Ok(manager) = devices.Item(index)?.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
            for index in 0..sessions.GetCount()? {
                let Ok(session) = sessions.GetSession(index).and_then(|session| session.cast::<IAudioSessionControl2>()) else { continue };
                let process = session.GetProcessId().unwrap_or(0);
                if session.GetState()? != AudioSessionStateExpired
                    && let Some(path) = path_of(process)
                {
                    found.insert(process, path);
                }
            }
        }
    }
    Ok(found.into_iter().collect())
}

/// Programas que estão com som aberto agora, sem o Varanda.
pub fn programs() -> Vec<Program> {
    // Em outra linha de execução, para não mudar como a janela fala com o Windows.
    let work = || {
        let _session = Session::start().ok()?;
        let own = path_of(std::process::id());
        let paths: HashSet<String> = sounding().ok()?.into_iter().map(|(_, path)| path).filter(|path| Some(path) != own.as_ref()).collect();
        let mut programs: Vec<Program> = paths.into_iter().map(|path| Program { name: name_of(&path), path }).collect();
        programs.sort_by_key(|program| (program.name.to_lowercase(), program.path.clone()));
        Some(programs)
    };
    thread::spawn(work).join().ok().flatten().unwrap_or_default()
}

/// Quem abriu cada processo.
fn parents() -> HashMap<u32, u32> {
    let mut found = HashMap::new();
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut next = Process32FirstW(list, &mut entry);
        while next.is_ok() {
            found.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            next = Process32NextW(list, &mut entry);
        }
        let _ = CloseHandle(list);
    }
    found
}

/// Processos a capturar. O Windows entrega o som do processo e de todos os que ele abriu: quem abriu um programa proibido
/// fica de fora, para o som dele não vazar, e quem já vem com outro não é capturado duas vezes.
pub fn plan(sounding: &[(u32, bool)], parents: &HashMap<u32, u32>) -> Vec<u32> {
    let under = |process: u32, wanted: u32| {
        let mut at = process;
        // O número de um processo fechado pode ser reaproveitado e formar um ciclo.
        (0..64).any(|_| {
            at = parents.get(&at).copied().unwrap_or(0);
            at == wanted
        })
    };
    let clean = |process: u32| !sounding.iter().any(|(other, allowed)| !allowed && under(*other, process));
    let good: Vec<u32> = sounding.iter().filter(|(process, allowed)| *allowed && clean(*process)).map(|(process, _)| *process).collect();
    good.iter().copied().filter(|process| !good.iter().any(|other| other != process && under(*process, *other))).collect()
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Ready(Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
    fn ActivateCompleted(&self, _: Ref<'_, IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// O som de um processo e dos que ele abriu, qualquer que seja a saída.
struct Capture {
    client: IAudioClient,
    packets: IAudioCaptureClient,
    waiting: VecDeque<i16>,
}

impl Capture {
    fn open(process: u32) -> Result<Capture> {
        let mut wanted = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: process,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        let blob = BLOB { cbSize: size_of_val(&wanted) as u32, pBlobData: &mut wanted as *mut _ as *mut u8 };
        // Descartar isto faria o Windows liberar `wanted`, que é daqui.
        let inside = PROPVARIANT_0_0 { vt: VT_BLOB, wReserved1: 0, wReserved2: 0, wReserved3: 0, Anonymous: PROPVARIANT_0_0_0 { blob } };
        let options = std::mem::ManuallyDrop::new(PROPVARIANT { Anonymous: PROPVARIANT_0 { Anonymous: std::mem::ManuallyDrop::new(inside) } });
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        unsafe {
            let (done, ready) = channel();
            let handler: IActivateAudioInterfaceCompletionHandler = Ready(done).into();
            let operation = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*options), &handler)?;
            if ready.recv_timeout(Duration::from_secs(3)).is_err() {
                return Err(windows::core::Error::empty());
            }
            let (mut result, mut opened) = (HRESULT(0), None::<IUnknown>);
            operation.GetActivateResult(&mut result, &mut opened)?;
            result.ok()?;
            let client: IAudioClient = opened.ok_or_else(windows::core::Error::empty)?.cast()?;
            let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
            // 100 ms de folga, em unidades de 100 ns.
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format, None)?;
            let packets = client.GetService::<IAudioCaptureClient>()?;
            client.Start()?;
            Ok(Capture { client, packets, waiting: VecDeque::new() })
        }
    }

    fn drain(&mut self) -> Result<()> {
        unsafe {
            while self.packets.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.packets.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    self.waiting.extend(std::iter::repeat_n(0, frames as usize));
                } else {
                    let samples = std::slice::from_raw_parts(data as *const i16, frames as usize * 2);
                    self.waiting.extend(samples.chunks_exact(2).map(|both| ((both[0] as i32 + both[1] as i32) / 2) as i16));
                }
                self.packets.ReleaseBuffer(frames)?;
            }
        }
        let extra = self.waiting.len().saturating_sub(KEPT);
        self.waiting.drain(..extra);
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

/// Junta o som dos programas permitidos, em blocos, até o `Switch` ser descartado.
/// `allowed` pode mudar a qualquer hora. `refused` conta uma vez, se o Windows não deixa ouvir nenhum.
pub fn start(allowed: Arc<Mutex<Allowed>>, mut block: impl FnMut(Vec<i16>) + Send + 'static, refused: impl FnOnce() + Send + 'static) -> Switch {
    let stop = Arc::new(AtomicBool::new(false));
    let switch = Switch(stop.clone());
    thread::spawn(move || {
        let Ok(_session) = Session::start() else { return refused() };
        let own = path_of(std::process::id());
        let mut refused = Some(refused);
        let mut open: HashMap<u32, Capture> = HashMap::new();
        let mut failed: HashSet<u32> = HashSet::new();
        let (mut looked, mut last) = (None::<Instant>, Allowed::default());
        let mut next = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let now = locked(&allowed).clone();
            if now != last || looked.is_none_or(|at| at.elapsed() > LOOK) {
                (looked, last) = (Some(Instant::now()), now);
                let there: Vec<(u32, bool)> = sounding()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(process, path)| (process, Some(&path) != own.as_ref() && last.passes(&path)))
                    .collect();
                let wanted = plan(&there, &parents());
                open.retain(|process, _| wanted.contains(process));
                failed.retain(|process| wanted.contains(process));
                for process in wanted {
                    if open.contains_key(&process) || failed.contains(&process) {
                        continue;
                    }
                    match Capture::open(process) {
                        Ok(capture) => drop(open.insert(process, capture)),
                        Err(_) => drop(failed.insert(process)),
                    }
                }
                if open.is_empty()
                    && !failed.is_empty()
                    && let Some(refused) = refused.take()
                {
                    refused();
                }
            }
            open.retain(|_, capture| capture.drain().is_ok());
            let mut sum = vec![0i32; BLOCK];
            let mut some = false;
            for capture in open.values_mut().filter(|capture| capture.waiting.len() >= BLOCK) {
                some = true;
                sum.iter_mut().zip(capture.waiting.drain(..BLOCK)).for_each(|(total, sample)| *total += sample as i32);
            }
            if some {
                block(sum.into_iter().map(|sample| sample.clamp(i16::MIN as i32, i16::MAX as i32) as i16).collect());
            }
            next = (next + Duration::from_millis(10)).max(Instant::now() - Duration::from_millis(50));
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });
    switch
}
