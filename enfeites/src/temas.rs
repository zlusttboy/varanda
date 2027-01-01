//! A coleção: cada tema dá um enfeite da foto, uma placa, um efeito e uma moldura que combinam.
//! O número guardado no perfil sai da posição: tema novo entra sempre no fim, e cor nova no fim das cores do tema.

use crate::bordas::Ring::{self, *};
use crate::cenas::Scene::{self, *};
use crate::pincel::Tones;

/// Como as peças pequenas ficam em volta.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Deck {
    Plain,
    /// Em toda a volta.
    Wreath,
    /// Um buquê embaixo, à esquerda.
    Bunch,
    /// Arco em cima.
    Crown,
    /// Dão a volta devagar.
    Orbit,
    /// Flutuam perto da borda.
    Loose,
}

/// A peça grande que dá a cara ao enfeite.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Top {
    Bare,
    /// Duas orelhas, chifres ou parecidos.
    Ears(&'static str),
    /// Uma de cada lado.
    Wings(&'static str),
    /// Em cima, um pouco de lado.
    Hat(&'static str),
    /// Reta, no meio de cima.
    Crest(&'static str),
    /// Sentado na borda.
    Pet(&'static str),
}

pub struct Theme {
    pub name: &'static str,
    pub group: usize,
    pub ring: Ring,
    pub deck: Deck,
    pub top: Top,
    pub scene: Scene,
    /// As peças, da mais importante para a menos.
    pub bits: &'static [&'static str],
    pub tones: &'static [Tones],
}

pub const GROUPS: [&str; 12] = ["Fogo e raio", "Jardim", "Bichos", "Céu", "Magia", "Assombrados", "Fofuras", "Oriente", "Jogos", "Festas", "Mar", "Luz"];

const fn ink(hex: u32) -> [u8; 3] {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8]
}

const fn tones(main: u32, light: u32, dark: u32, other: u32) -> Tones {
    Tones { main: ink(main), light: ink(light), dark: ink(dark), other: ink(other) }
}

const FIRE: Tones = tones(0xff5a1f, 0xffe27a, 0xa51d02, 0xffc21a);
const BLUE: Tones = tones(0x3b82f6, 0xc4deff, 0x1b3a94, 0x67e8f9);
const SKY: Tones = tones(0x22c3ee, 0xd3f8ff, 0x0c5a78, 0xa7f3d0);
const GREEN: Tones = tones(0x3cc862, 0xccf9d6, 0x14592e, 0xfacc15);
const LIME: Tones = tones(0xa3e635, 0xeefccd, 0x44700f, 0xf5a3ff);
const GOLD: Tones = tones(0xf5b82e, 0xfff0b8, 0x854f0a, 0xff7a45);
const ORANGE: Tones = tones(0xff7f22, 0xffdcb0, 0x8f3206, 0xffd23f);
const RED: Tones = tones(0xef3340, 0xffc6c6, 0x7a1020, 0xffb020);
const PINK: Tones = tones(0xff5ca8, 0xffd9eb, 0x92195f, 0xffd166);
const LILAC: Tones = tones(0xb18cff, 0xecdfff, 0x54309e, 0xff9ffc);
const PURPLE: Tones = tones(0x8b3dff, 0xdcc6ff, 0x36117c, 0x3df5c8);
const WHITE: Tones = tones(0xe4eaf6, 0xffffff, 0x8490ab, 0x9ecbff);
const BLACK: Tones = tones(0x454552, 0xaab0c4, 0x16161d, 0xef3340);
const BROWN: Tones = tones(0xb0763f, 0xf3d8b0, 0x58351a, 0xffb4a2);
const MINT: Tones = tones(0x5fe3b5, 0xdffff3, 0x16684f, 0xffa8c9);
const BLUSH: Tones = tones(0xffa3c4, 0xffeaf2, 0xb8477a, 0xffd9a0);
const AUTUMN: Tones = tones(0xe8622a, 0xffcf87, 0x7d2410, 0xf2b134);
const MIXED: Tones = tones(0xff3b4e, 0xffd23f, 0x2f7bff, 0x35d063);
const PASTEL: Tones = tones(0xff9ecf, 0xfff1a8, 0x8f7bff, 0x8ff0e0);

const fn theme(name: &'static str, group: usize, ring: Ring, deck: Deck, top: Top, scene: Scene, bits: &'static [&'static str], tones: &'static [Tones]) -> Theme {
    Theme { name, group, ring, deck, top, scene, bits, tones }
}

use Deck::*;
use Top::*;

pub const THEMES: &[Theme] = &[
    // Os seis primeiros são os enfeites que já existiam, agora com movimento.
    theme("Néon", 11, Neon, Plain, Bare, Glow, &["brilho", "perola"], &[PINK, BLUE, GREEN, PURPLE, RED, SKY, LIME]),
    theme("Espinhos", 5, Spikes, Plain, Bare, Night, &["lua", "morcego"], &[RED, BLACK, PURPLE, GREEN]),
    theme("Derretendo", 6, Melt, Plain, Bare, Lava, &["gota", "perola"], &[PINK, LIME, BROWN, SKY, PURPLE]),
    theme("Chamas", 0, Fire, Plain, Bare, Blaze, &["chama", "faisca"], &[FIRE, BLUE, PINK, GREEN, PURPLE, WHITE]),
    theme("Cristais", 4, Shards, Plain, Bare, Glow, &["cristal", "brilho"], &[PURPLE, SKY, RED, LIME, WHITE]),
    theme("Nuvens", 3, Clouds, Plain, Bare, Night, &["lua", "estrela"], &[WHITE, BLUSH, BLUE, LILAC]),
    // Fogo e raio
    theme("Alta tensão", 0, Ring::Storm, Plain, Bare, Scene::Storm, &["raio", "faisca"], &[BLUE, GOLD, PURPLE, LIME, RED]),
    theme("Caveira em chamas", 0, Fire, Plain, Crest("caveira"), Blaze, &["caveira", "chama"], &[PINK, FIRE, SKY, LIME]),
    theme("Eclipse", 0, Crescent, Plain, Bare, Portal, &["faisca", "brilho"], &[ORANGE, WHITE, RED, LILAC]),
    theme("Fênix", 0, Fire, Loose, Wings("asa"), Blaze, &["pluma", "chama"], &[FIRE, BLUE, PINK]),
    // Jardim
    theme("Cerejeira", 1, Vine, Crown, Bare, Fall, &["flor", "petala", "petala"], &[BLUSH, WHITE, LILAC, SKY]),
    theme("Roseiral", 1, Vine, Wreath, Bare, Garland, &["rosa", "petala"], &[RED, BLUE, WHITE, BLACK, PURPLE, PINK]),
    theme("Girassóis", 1, Nothing, Wreath, Bare, Garland, &["girassol", "folha"], &[GOLD, ORANGE, BLUSH]),
    theme("Folhas de outono", 1, Vine, Wreath, Bare, Fall, &["bordo", "folha"], &[AUTUMN, RED, GOLD, GREEN]),
    theme("Borboletário", 1, Vine, Loose, Bare, Swarm, &["borboleta", "petala"], &[BLUE, PINK, GOLD, WHITE, PURPLE]),
    theme("Cogumelos", 1, Vine, Bunch, Bare, Rise, &["cogumelo", "perola"], &[RED, BLUE, PINK, BROWN]),
    theme("Trevo da sorte", 1, Vine, Wreath, Bare, Fall, &["trevo", "moeda"], &[GREEN, LIME, MINT]),
    theme("Campo de margaridas", 1, Vine, Crown, Bare, Garland, &["margarida", "folha", "abelha"], &[WHITE, PASTEL, GOLD]),
    theme("Colmeia", 1, Gold, Loose, Pet("abelha"), Swarm, &["abelha", "flor"], &[GOLD, BLUSH, LIME]),
    // Bichos
    theme("Gatinho", 2, Nothing, Plain, Ears("gatinha"), Peek, &["gato", "pata"], &[BLACK, WHITE, ORANGE, PINK, LILAC, BLUE]),
    theme("Raposa", 2, Ring::Fur, Plain, Ears("raposa"), Fall, &["pata", "bordo"], &[ORANGE, WHITE, SKY, RED]),
    theme("Coelhinho", 2, Nothing, Bunch, Ears("coelhinha"), Peek, &["coelho", "margarida", "coracao"], &[WHITE, BLUSH, BROWN, LILAC]),
    theme("Ursinho", 2, Ring::Fur, Plain, Ears("ursinha"), Peek, &["urso", "coracao"], &[BROWN, BLUSH, WHITE, BLACK]),
    theme("Sapinho", 2, Ring::Stream, Plain, Crest("sapo"), Peek, &["sapo", "gota", "folha"], &[GREEN, PINK, SKY]),
    theme("Lobo da lua", 2, Ring::Fur, Loose, Ears("raposa"), Night, &["lua", "brilho"], &[SKY, WHITE, BLACK, LILAC]),
    theme("Patinho", 2, Ring::Stream, Loose, Pet("pato"), Sea, &["pato", "bolha"], &[GOLD, WHITE, PINK]),
    theme("Cervo da floresta", 2, Vine, Crown, Ears("galhada"), Garland, &["flor", "folha"], &[BROWN, MINT, WHITE, AUTUMN]),
    // Céu
    theme("Nebulosa", 3, Ring::Mist, Loose, Bare, Night, &["planeta", "brilho", "estrela"], &[PURPLE, PINK, SKY, WHITE, FIRE]),
    theme("Lua crescente", 3, Crescent, Loose, Bare, Night, &["lua", "estrela"], &[LILAC, GOLD, WHITE, RED, BLUE]),
    theme("Planetas", 3, Gold, Orbit, Bare, Night, &["planeta", "estrela", "perola"], &[BLUE, PINK, GOLD, PURPLE]),
    theme("Aurora boreal", 3, Ribbon, Loose, Bare, Aurora, &["brilho"], &[MINT, LILAC, PINK, SKY]),
    theme("Chuva de estrelas", 3, Nothing, Wreath, Bare, Fall, &["estrela", "brilho", "faisca"], &[GOLD, BLUE, PINK, WHITE]),
    theme("Hiperespaço", 3, Neon, Orbit, Bare, Warp, &["foguete", "faisca"], &[BLUE, PURPLE, RED, LIME]),
    theme("Disco voador", 3, Pixel, Loose, Hat("disco"), Night, &["disco", "estrela"], &[LIME, PURPLE, SKY]),
    // Magia
    theme("Portal", 4, Ribbon, Orbit, Bare, Portal, &["brilho", "faisca"], &[BLUE, PURPLE, GREEN, ORANGE]),
    theme("Fadas", 4, Vine, Loose, Wings("asa"), Rise, &["brilho", "flor"], &[PINK, MINT, LILAC, GOLD]),
    theme("Anjo", 4, Nothing, Loose, Wings("asa"), Rise, &["pluma", "brilho"], &[WHITE, BLACK, BLUSH, BLUE]),
    theme("Diabinho", 4, Fire, Plain, Ears("chifre"), Blaze, &["coracao", "chama"], &[RED, PINK, PURPLE]),
    theme("Coroa real", 4, Gold, Loose, Crest("coroa"), Glow, &["coroa", "brilho", "cristal"], &[GOLD, WHITE, PINK, PURPLE]),
    theme("Dado do destino", 4, Ring::Chain, Orbit, Bare, Portal, &["dado", "brilho"], &[PURPLE, RED, BLUE, GOLD]),
    theme("Relojoaria", 4, Gold, Wreath, Bare, Swarm, &["engrenagem", "perola"], &[BROWN, GOLD, MINT]),
    // Assombrados
    theme("Fantasminhas", 5, Ring::Mist, Loose, Pet("fantasma"), Swarm, &["fantasma", "morcego"], &[LILAC, MINT, WHITE, ORANGE]),
    theme("Abóboras", 5, Vine, Bunch, Bare, Peek, &["abobora", "folha", "morcego"], &[ORANGE, PURPLE, LIME]),
    theme("Teia", 5, Web, Loose, Pet("aranha"), Swarm, &["aranha", "morcego"], &[WHITE, PURPLE, RED, LIME]),
    theme("Revoada de morcegos", 5, Spikes, Loose, Wings("morcego"), Swarm, &["morcego", "lua"], &[PURPLE, BLACK, RED]),
    theme("Ossada", 5, Nothing, Wreath, Bare, Rise, &["caveira", "faisca"], &[PURPLE, SKY, PINK, WHITE]),
    theme("Olhos na escuridão", 5, Brushed, Loose, Bare, Swarm, &["olho"], &[RED, PURPLE, LIME, WHITE]),
    theme("Bruxaria", 5, Ring::Mist, Loose, Hat("chapeu"), Portal, &["vela", "brilho", "lua"], &[PURPLE, GREEN, ORANGE]),
    theme("Velas", 5, Melt, Bunch, Bare, Rise, &["vela", "faisca"], &[WHITE, RED, BLACK]),
    // Fofuras
    theme("Corações", 6, Nothing, Wreath, Bare, Rise, &["coracao", "brilho"], &[PINK, RED, LILAC, BLUE, BLACK]),
    theme("Laços de fita", 6, Ring::Pearls, Plain, Crest("laco"), Rise, &["laco", "coracao"], &[PINK, BLUE, RED, MINT, LILAC]),
    theme("Bolhas", 6, Bubble, Loose, Bare, Rise, &["bolha"], &[SKY, PINK, LILAC, LIME]),
    theme("Lâmpada de lava", 6, Melt, Loose, Bare, Lava, &["perola"], &[SKY, PINK, ORANGE, LIME]),
    theme("Moranguinho", 6, Vine, Wreath, Bare, Fall, &["morango", "flor"], &[RED, PINK, WHITE]),
    theme("Cerejas", 6, Ring::Pearls, Loose, Pet("cereja"), Fall, &["cereja", "coracao"], &[RED, PINK, BLACK]),
    theme("Pérolas", 6, Ring::Pearls, Loose, Bare, Rise, &["perola", "concha"], &[WHITE, BLUSH, SKY, GOLD]),
    // Oriente
    theme("Torii ao luar", 7, Brushed, Loose, Bare, Peek, &["torii", "petala"], &[RED, LILAC, SKY]),
    theme("Máscara oni", 7, Brushed, Plain, Ears("chifre"), Peek, &["oni", "petala"], &[RED, BLUE, BLACK, PURPLE]),
    theme("Carpas", 7, Ring::Stream, Orbit, Bare, Swarm, &["peixe", "petala"], &[ORANGE, WHITE, RED, GOLD]),
    theme("Lanternas", 7, Gold, Crown, Bare, Rise, &["lanterna", "brilho"], &[RED, ORANGE, BLUSH, GOLD]),
    theme("Katana", 7, Brushed, Loose, Wings("katana"), Fall, &["petala", "flor"], &[PINK, RED, SKY, BLACK]),
    theme("Shurikens", 7, Brushed, Orbit, Bare, Fall, &["shuriken", "faisca"], &[BLACK, RED, BLUE, GOLD]),
    // Jogos
    theme("Pixel", 8, Pixel, Loose, Pet("pixel"), Grid, &["pixel"], &[RED, GREEN, SKY, PINK, GOLD]),
    theme("Fliperama", 8, Pixel, Orbit, Bare, Grid, &["controle", "moeda", "pixel"], &[PURPLE, PINK, LIME, BLUE]),
    theme("Saque de moedas", 8, Gold, Loose, Bare, Fall, &["moeda", "cristal"], &[GOLD, WHITE, LIME]),
    theme("Fone de ouvido", 8, Neon, Loose, Crest("fone"), Grid, &["nota"], &[PINK, SKY, PURPLE, LIME]),
    // Festas
    theme("Pisca-pisca", 9, Lights, Plain, Bare, Fall, &["floco", "brilho"], &[MIXED, PASTEL, GOLD, BLUE]),
    theme("Neve", 9, Ring::Fur, Loose, Bare, Fall, &["floco", "perola"], &[WHITE, SKY, LILAC]),
    theme("Presentes", 9, Lights, Bunch, Bare, Peek, &["presente", "sino", "brilho"], &[RED, GREEN, GOLD, BLUE]),
    theme("Fogos de artifício", 9, Ring::Storm, Loose, Bare, Fireworks, &["brilho", "faisca"], &[GOLD, PINK, SKY, MIXED]),
    // Mar
    theme("Maré", 10, Ring::Stream, Loose, Bare, Sea, &["peixe", "bolha"], &[BLUE, SKY, MINT, ORANGE]),
    theme("Baleias", 10, Ring::Stream, Loose, Pet("baleia"), Sea, &["baleia", "bolha"], &[BLUE, LILAC, PINK, WHITE]),
    theme("Conchas", 10, Ring::Pearls, Wreath, Bare, Sea, &["concha", "perola"], &[BLUSH, LILAC, GOLD, SKY]),
    // Luz
    theme("Fitas de luz", 11, Ribbon, Plain, Bare, Glow, &["brilho"], &[PASTEL, BLUE, PINK, GOLD, MIXED]),
    theme("Nanquim", 11, Brushed, Plain, Bare, Scene::Storm, &["gota", "pluma"], &[BLACK, WHITE, RED, BLUE]),
    theme("Ouro puro", 11, Gold, Plain, Bare, Glow, &["brilho", "moeda"], &[GOLD, WHITE, BLUSH, ORANGE]),
    theme("Correntes", 11, Ring::Chain, Plain, Bare, Scene::Storm, &["raio", "elo"], &[WHITE, GOLD, BLACK, RED]),
    theme("Música", 11, Neon, Orbit, Bare, Aurora, &["nota", "brilho"], &[PURPLE, PINK, SKY, GOLD]),
];
