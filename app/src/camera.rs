//! Câmera pelo Media Foundation, que já vem com o Windows.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::core::{GUID, HRESULT, Interface, PWSTR, Result};

use crate::sound::Gadget;

/// Tamanho pedido à câmera; vale o mais próximo que ela tiver.
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const DENIED: HRESULT = HRESULT(0x8007_0005_u32 as i32);

/// Imagem da câmera: brilho e cor (NV12), sem espaço entre as linhas.
pub struct Shot<'a> {
    pub width: u32,
    pub height: u32,
    pub data: &'a [u8],
}

/// Desliga a câmera ao ser descartado.
pub struct Switch(pub Arc<AtomicBool>);

impl Drop for Switch {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Prepara esta linha de execução para falar com a câmera.
struct Session;

impl Session {
    fn start() -> Result<Session> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(error);
            }
        }
        Ok(Session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn attributes() -> Result<IMFAttributes> {
    let mut found = None;
    unsafe { MFCreateAttributes(&mut found, 2)? };
    found.ok_or_else(windows::core::Error::empty)
}

fn label(device: &IMFActivate, key: &GUID) -> String {
    let (mut text, mut length) = (PWSTR::null(), 0);
    unsafe {
        if device.GetAllocatedString(key, &mut text, &mut length).is_err() {
            return String::new();
        }
        let label = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0 as _));
        label
    }
}

fn devices() -> Result<Vec<IMFActivate>> {
    let wanted = attributes()?;
    let (mut list, mut count) = (std::ptr::null_mut(), 0);
    unsafe {
        wanted.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        MFEnumDeviceSources(&wanted, &mut list, &mut count)?;
        if list.is_null() {
            return Ok(Vec::new());
        }
        let devices = std::slice::from_raw_parts_mut(list, count as usize).iter_mut().filter_map(Option::take).collect();
        CoTaskMemFree(Some(list as _));
        Ok(devices)
    }
}

pub fn cameras() -> Vec<Gadget> {
    let list = || -> Result<Vec<Gadget>> {
        let _session = Session::start()?;
        let gadget = |device: &IMFActivate| Gadget {
            id: label(device, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK),
            name: label(device, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME),
        };
        Ok(devices()?.iter().map(gadget).collect())
    };
    // Em outra linha de execução, para não mudar como a janela fala com o Windows.
    thread::spawn(move || list().unwrap_or_default()).join().unwrap_or_default()
}

fn size(kind: &IMFMediaType, key: &GUID) -> (u32, u32) {
    let packed = unsafe { kind.GetUINT64(key) }.unwrap_or(0);
    ((packed >> 32) as u32, packed as u32)
}

/// O formato da câmera mais perto do tamanho pedido, fugindo dos que passam menos de 20 imagens por segundo.
fn best(reader: &IMFSourceReader, pixels: i64) -> Option<IMFMediaType> {
    let formats = (0..).map_while(|index| unsafe { reader.GetNativeMediaType(VIDEO, index) }.ok());
    let known = [MFVideoFormat_NV12, MFVideoFormat_YUY2, MFVideoFormat_MJPG, MFVideoFormat_I420];
    formats.filter(|kind| unsafe { kind.GetGUID(&MF_MT_SUBTYPE) }.is_ok_and(|format| known.contains(&format))).min_by_key(|kind| {
        let (width, height) = size(kind, &MF_MT_FRAME_SIZE);
        let (frames, seconds) = size(kind, &MF_MT_FRAME_RATE);
        let slow = frames < 20 * seconds.max(1);
        (slow, (i64::from(width) * i64::from(height) - pixels).abs())
    })
}

fn film(wanted: &str, pixels: i64, stop: &AtomicBool, mut shot: impl FnMut(Shot)) -> std::result::Result<(), String> {
    let refused = |error: windows::core::Error| {
        match error.code() {
            DENIED => "O Windows não liberou a câmera. Permita em Configurações, Privacidade e segurança, Câmera.",
            MF_E_HW_MFT_FAILED_START_STREAMING | MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED => "Outro programa está usando a câmera.",
            MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED => "A câmera foi desligada.",
            _ => "Não foi possível ligar a câmera.",
        }
        .to_owned()
    };
    let _session = Session::start().map_err(refused)?;
    let devices = devices().map_err(refused)?;
    let chosen = devices.iter().find(|device| label(device, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK) == wanted);
    let device = chosen.or(devices.first()).ok_or("Nenhuma câmera encontrada. Ligue uma e tente de novo.")?;
    let source: IMFMediaSource = unsafe { device.ActivateObject() }.map_err(refused)?;
    let result = (|| -> Result<()> {
        unsafe {
            let options = attributes()?;
            options.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &options)?;
            let wanted = MFCreateMediaType()?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            if let Some(native) = best(&reader, pixels) {
                reader.cast::<IMFSourceReaderEx>()?.SetNativeMediaType(VIDEO, &native)?;
                wanted.SetUINT64(&MF_MT_FRAME_SIZE, native.GetUINT64(&MF_MT_FRAME_SIZE)?)?;
            }
            reader.SetCurrentMediaType(VIDEO, None, &wanted)?;
            let mut shape = size(&reader.GetCurrentMediaType(VIDEO)?, &MF_MT_FRAME_SIZE);
            while !stop.load(Ordering::Relaxed) {
                let (mut flags, mut sample) = (0, None);
                reader.ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                let has = |flag: MF_SOURCE_READER_FLAG| flags & flag.0 as u32 != 0;
                if has(MF_SOURCE_READERF_ERROR) || has(MF_SOURCE_READERF_ENDOFSTREAM) {
                    return Err(MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED.into());
                }
                if has(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) {
                    shape = size(&reader.GetCurrentMediaType(VIDEO)?, &MF_MT_FRAME_SIZE);
                }
                let Some(sample): Option<IMFSample> = sample else { continue };
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut start, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut start, None, Some(&mut length))?;
                let (width, height) = shape;
                if length as usize >= (width * height) as usize * 3 / 2 && width > 0 && height > 0 {
                    shot(Shot { width, height, data: std::slice::from_raw_parts(start, length as usize) });
                }
                buffer.Unlock()?;
            }
            Ok(())
        }
    })();
    // Sem isto, a luz da câmera pode ficar acesa.
    let _ = unsafe { source.Shutdown() };
    result.map_err(refused)
}

/// Filma em outra linha de execução até o `Switch` ser descartado. `over` conta por que parou sozinha.
pub fn start(wanted: String, (width, height): (u32, u32), shot: impl FnMut(Shot) + Send + 'static, over: impl FnOnce(String) + Send + 'static) -> Switch {
    let stop = Arc::new(AtomicBool::new(false));
    let switch = Switch(stop.clone());
    thread::spawn(move || {
        if let Err(problem) = film(&wanted, i64::from(width) * i64::from(height), &stop, shot) {
            over(problem);
        }
    });
    switch
}
