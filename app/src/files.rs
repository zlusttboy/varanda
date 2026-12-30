//! Arquivos: o que vai na mensagem, as fotos reduzidas e a pasta Downloads.

use std::fs::{self, File};
use std::io::{self, Cursor, ErrorKind, Write};
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use slint::{Rgba8Pixel, SharedPixelBuffer};

pub const MAX_FILES: usize = 10;
const MAX_FILE: u64 = 25 * 1024 * 1024;
const MAX_PREVIEW: usize = 256 * 1024;
const MAX_EMBLEM: usize = 512 * 1024;
/// Foto de perfil e ícone, quadrados, e o espaço da capa.
const FACE: u32 = 256;
const COVER: (u32, u32) = (900, 500);
const EMOJI: (u32, u32) = (96, 96);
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

/// Lê a foto sem deixar um arquivo feito de má-fé ocupar toda a memória.
fn decode(data: &[u8]) -> Option<DynamicImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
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
    let image = shrink(decode(data)?, room).into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(image.as_raw(), image.width(), image.height()))
}

/// Foto reduzida que vai junto com a original. Nada se o arquivo não é foto.
pub fn preview(data: &[u8]) -> Option<Vec<u8>> {
    pack(&shrink(decode(data)?, SMALL), MAX_PREVIEW)
}

/// Imagem escolhida para a pessoa ou o servidor, já reduzida. `what`: avatar, icon, cover ou emoji.
pub fn emblem(data: &[u8], what: &str) -> Option<Vec<u8>> {
    let image = decode(data)?;
    let image = match what {
        "cover" => shrink(image, COVER),
        "emoji" => shrink(image, EMOJI),
        _ => image.resize_to_fill(FACE, FACE, FilterType::Triangle),
    };
    pack(&image, MAX_EMBLEM)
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
