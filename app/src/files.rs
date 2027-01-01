//! Arquivos: o que vai na mensagem, as fotos reduzidas e a pasta Downloads.

use std::fs::{self, File};
use std::io::{self, Cursor, ErrorKind, Write};
use std::path::{Path, PathBuf};

use image::codecs::gif::{GifDecoder, GifEncoder, Repeat};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{AnimationDecoder, Delay, DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::memo;

pub const MAX_FILES: usize = 10;
const MAX_FILE: u64 = 25 * 1024 * 1024;
const MAX_PREVIEW: usize = 256 * 1024;
const MAX_EMBLEM: usize = 512 * 1024;
/// GIF de capa e de figurinha, e o de avatar, que todo mundo do servidor baixa.
const MAX_MOVING: usize = 1000 * 1000;
const MAX_MOVING_FACE: usize = 400 * 1000;
const UNREADABLE: &str = "Não foi possível abrir essa imagem. Escolha outra.";
/// Foto de perfil e ícone, quadrados, e o espaço da capa.
const FACE: u32 = 256;
const COVER: (u32, u32) = (900, 500);
const BANNER: (u32, u32) = (680, 280);
const EMOJI: (u32, u32) = (96, 96);
/// Sem compressão nenhuma, ela ainda cabe no limite.
const STICKER: (u32, u32) = (240, 240);
/// Espaço da foto na conversa e na tela inteira.
pub const SMALL: (u32, u32) = (480, 360);
pub const LARGE: (u32, u32) = (1600, 1200);

#[derive(Clone)]
enum Source {
    Path(PathBuf),
    Pasted(Vec<u8>),
}

/// Arquivo escolhido, que só é lido na hora de enviar.
#[derive(Clone)]
pub struct Attachment {
    pub name: String,
    pub size: u64,
    source: Source,
}

impl Attachment {
    pub fn open(path: &Path) -> Result<Self, String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let about = fs::metadata(path).map_err(|_| format!("Não foi possível ler {name}."))?;
        if !about.is_file() {
            return Err(format!("{name} é uma pasta. Compacte a pasta para enviar."));
        }
        Self::new(name, about.len(), Source::Path(path.to_owned()))
    }

    pub fn pasted(data: Vec<u8>) -> Result<Self, String> {
        Self::new("imagem.png".into(), data.len() as u64, Source::Pasted(data))
    }

    /// O que a pessoa acabou de gravar.
    pub fn spoken(data: Vec<u8>) -> Result<Self, String> {
        Self::new(memo::NAME.into(), data.len() as u64, Source::Pasted(data))
    }

    fn new(name: String, size: u64, source: Source) -> Result<Self, String> {
        match size {
            0 => Err(format!("{name} está vazio.")),
            1..=MAX_FILE => Ok(Self { name, size, source }),
            _ => Err(format!("{name} tem {} e o limite é 25 MB.", size_label(size))),
        }
    }

    pub fn read(self) -> Result<Vec<u8>, String> {
        match self.source {
            Source::Path(path) => fs::read(path).map_err(|_| format!("Não foi possível ler {}. Anexe de novo.", self.name)),
            Source::Pasted(data) => Ok(data),
        }
    }
}

pub fn size_label(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0).replace('.', ","),
    }
}

/// Um arquivo feito de má-fé não pode ocupar toda a memória.
pub fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits
}

fn decode(data: &[u8]) -> Option<DynamicImage> {
    let mut limits = limits();
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?;
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    limits.reserve(decoder.total_bytes()).ok()?;
    // Foto de celular vem deitada, com o lado certo anotado.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    Some(image)
}

fn shrink(image: DynamicImage, (width, height): (u32, u32)) -> DynamicImage {
    if image.width() > width || image.height() > height { image.thumbnail(width, height) } else { image }
}

pub fn picture(data: &[u8], room: (u32, u32)) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    Some(fit(decode(data)?, room))
}

/// Pontos para a tela, sem passar do espaço dado.
pub fn fit(image: DynamicImage, room: (u32, u32)) -> SharedPixelBuffer<Rgba8Pixel> {
    let image = shrink(image, room).into_rgba8();
    SharedPixelBuffer::clone_from_slice(image.as_raw(), image.width(), image.height())
}

pub fn moves(data: &[u8]) -> bool {
    data.starts_with(b"GIF8")
}

/// Foto reduzida que vai junto com a original, ou o desenho das ondas de um áudio. Nada se não é um nem outro.
pub fn preview(data: &[u8]) -> Option<Vec<u8>> {
    if let Some(waves) = memo::waves(data) {
        return Some(waves);
    }
    pack(&shrink(decode(data)?, SMALL), MAX_PREVIEW)
}

/// O GIF inteiro, menor e com menos quadros até caber no limite. Um que já cabe vai como veio.
fn lighter(data: &[u8], (width, height): (u32, u32), most: usize) -> Option<Vec<u8>> {
    if data.len() <= most {
        return Some(data.to_vec());
    }
    for (share, skip) in [(1.0, 1), (0.8, 2), (0.6, 2), (0.45, 3), (0.3, 4)] {
        let room = ((width as f32 * share) as u32, (height as f32 * share) as u32);
        let mut decoder = GifDecoder::new(Cursor::new(data)).ok()?;
        decoder.set_limits(limits()).ok()?;
        let mut small = Vec::new();
        let mut encoder = GifEncoder::new_with_speed(&mut small, 30);
        encoder.set_repeat(Repeat::Infinite).ok()?;
        for frame in decoder.into_frames().step_by(skip) {
            let Ok(frame) = frame else { break };
            let (over, under) = frame.delay().numer_denom_ms();
            let picture = shrink(frame.into_buffer().into(), room).into_rgba8();
            encoder.encode_frame(Frame::from_parts(picture, 0, 0, Delay::from_numer_denom_ms(over * skip as u32, under))).ok()?;
        }
        drop(encoder);
        if small.len() <= most {
            return Some(small);
        }
    }
    None
}

/// Imagem escolhida para a pessoa ou o servidor, já reduzida. `what`: avatar, banner, icon, cover, emoji ou sticker.
pub fn emblem(data: &[u8], what: &str) -> Result<Vec<u8>, String> {
    let image = decode(data).ok_or(UNREADABLE)?;
    let room = match what {
        "avatar" => Some((FACE, FACE)),
        "banner" => Some(BANNER),
        "sticker" => Some(STICKER),
        _ => None,
    };
    if let Some(room) = room.filter(|_| moves(data)) {
        let most = if what == "avatar" { MAX_MOVING_FACE } else { MAX_MOVING };
        return lighter(data, room, most).ok_or_else(|| "Esse GIF é pesado demais, mesmo reduzido. Escolha um mais curto.".into());
    }
    let image = match what {
        "cover" => shrink(image, COVER),
        "banner" => shrink(image, BANNER),
        "emoji" => shrink(image, EMOJI),
        "sticker" => shrink(image, STICKER),
        _ => image.resize_to_fill(FACE, FACE, FilterType::Triangle),
    };
    pack(&image, MAX_EMBLEM).ok_or_else(|| UNREADABLE.into())
}

/// Fundo do app escolhido pela pessoa, em um JPEG que cabe em `room`.
pub fn backdrop(data: &[u8], room: (u32, u32)) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 88).encode_image(&shrink(decode(data)?, room).to_rgb8()).ok()?;
    Some(out)
}

pub fn pixels(data: &[u8]) -> Option<RgbaImage> {
    Some(decode(data)?.into_rgba8())
}

/// Com transparência, PNG; sem ela, ou se ficar grande, JPEG.
fn pack(image: &DynamicImage, most: usize) -> Option<Vec<u8>> {
    if image.color().has_alpha()
        && let Some(small) = png(image).filter(|small| small.len() <= most)
    {
        return Some(small);
    }
    let mut small = Vec::new();
    JpegEncoder::new_with_quality(&mut small, 82).encode_image(&image.to_rgb8()).ok()?;
    (small.len() <= most).then_some(small)
}

fn png(image: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Imagem crua da área de transferência.
pub fn from_pixels(width: usize, height: usize, pixels: Vec<u8>) -> Option<Vec<u8>> {
    png(&RgbaImage::from_raw(width as u32, height as u32, pixels)?.into())
}

/// Nome que o Windows aceita, sem sair da pasta.
pub fn clean(name: &str) -> String {
    let allowed = |letter: char| if letter.is_control() || "\\/:*?\"<>|".contains(letter) { '_' } else { letter };
    let name: String = name.chars().map(allowed).take(180).collect();
    let name = name.trim_matches([' ', '.']);
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let port = stem.chars().count() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT"));
    match name {
        "" => "arquivo".into(),
        _ if port || ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) => format!("_{name}"),
        _ => name.into(),
    }
}

/// Devolve o nome com que ficou em Downloads.
pub fn save(name: &str, data: &[u8]) -> io::Result<String> {
    // shortcut: usa a pasta padrão do Windows; rever se alguém tiver mudado Downloads de lugar.
    let folder = std::env::home_dir().ok_or(ErrorKind::NotFound)?.join("Downloads");
    save_in(&folder, name, data)
}

pub fn save_in(folder: &Path, name: &str, data: &[u8]) -> io::Result<String> {
    fs::create_dir_all(folder)?;
    let name = clean(name);
    let (stem, end) = name.rfind('.').map_or((name.as_str(), ""), |at| name.split_at(at));
    for copy in 1..1000 {
        let name = if copy == 1 { name.clone() } else { format!("{stem} ({copy}){end}") };
        let path = folder.join(&name);
        let mut file = match File::options().write(true).create_new(true).open(&path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            file => file?,
        };
        if let Err(error) = file.write_all(data) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        // Marca de arquivo vindo da internet: o Windows avisa antes de abrir um programa.
        #[cfg(windows)]
        {
            let mut mark = path.into_os_string();
            mark.push(":Zone.Identifier");
            let _ = fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
        }
        return Ok(name);
    }
    Err(ErrorKind::AlreadyExists.into())
}
