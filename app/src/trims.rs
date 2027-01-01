//! Letras e cores que cada um escolhe para o próprio perfil. Os enfeites desenhados ficam em `enfeites`.

/// Letras que todo Windows 10 e 11 já tem.
pub const FONTS: [(&str, &str); 8] = [
    ("Normal", ""),
    ("Cursiva", "Segoe Script"),
    ("Caneta", "Ink Free"),
    ("Quadrinhos", "Comic Sans MS"),
    ("Cartaz", "Impact"),
    ("Livro", "Georgia"),
    ("Máquina", "Consolas"),
    ("Convite", "Gabriola"),
];
/// Cores para o cartão e o nome.
pub const TONES: [&str; 15] = [
    "#0b0b0c", "#f5f5f7", "#5b2bff", "#b7a2ff", "#ff2d95", "#ff9ffc", "#d6336c", "#7a0026", "#f23f43", "#ff7a1a", "#f5c04e", "#23a55a", "#7cff67", "#0ea5e9", "#1e3a8a",
];
