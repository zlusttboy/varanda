//! Acha `@nome` no texto. O app lê este mesmo arquivo: quem o servidor avisa é quem a conversa destaca.

use std::cmp::Reverse;
use std::ops::Range;

/// Chama todo mundo do canal, se quem escreveu pode.
pub const EVERYONE: &str = "todos";

/// Se `rest` começa com um trecho de código, quantas crases o abrem e o tamanho dele inteiro.
pub fn code(rest: &str) -> Option<(usize, usize)> {
    if let Some(inside) = rest.strip_prefix("```")
        && let Some(end) = inside.find("```").filter(|end| *end > 0)
    {
        return Some((3, end + 6));
    }
    let inside = rest.strip_prefix('`')?;
    let end = inside.find(['`', '\n']).filter(|end| *end > 0)?;
    inside[end..].starts_with('`').then_some((1, end + 2))
}

pub fn is_word(letter: char) -> bool {
    letter.is_alphanumeric() || letter == '_'
}

/// Tamanho do nome no começo de `rest`, sem diferenciar maiúsculas. A palavra precisa acabar junto com ele.
fn starts(rest: &str, name: &str) -> Option<usize> {
    let mut letters = rest.chars();
    for wanted in name.chars() {
        if !letters.next()?.to_lowercase().eq(wanted.to_lowercase()) {
            return None;
        }
    }
    let left = letters.as_str();
    (!left.starts_with(is_word)).then_some(rest.len() - left.len())
}

/// Onde está cada menção, com o `@`, e a posição do nome em `names`. Dentro de código, nada é menção.
pub fn find(text: &str, names: &[&str]) -> Vec<(Range<usize>, usize)> {
    // "ana.maria" vem antes de "ana".
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by_key(|index| Reverse(names[*index].len()));
    let (mut found, mut at, mut before) = (Vec::new(), 0, ' ');
    while let Some(letter) = text[at..].chars().next() {
        let rest = &text[at..];
        if let Some((_, size)) = code(rest) {
            at += size;
            before = '`';
            continue;
        }
        if letter == '@'
            && !is_word(before)
            && let Some((index, size)) = order.iter().find_map(|index| Some((*index, starts(&rest[1..], names[*index])?)))
        {
            found.push((at..at + 1 + size, index));
            at += 1 + size;
            before = 'a';
            continue;
        }
        at += letter.len_utf8();
        before = letter;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mention_is_a_whole_known_name_outside_code() {
        let names = ["ana", "ana.maria", "Moderação", EVERYONE];
        let named = |text: &str| find(text, &names).into_iter().map(|(place, index)| (text[place].to_owned(), index)).collect::<Vec<_>>();
        assert_eq!(named("oi @ana, e @Ana.Maria!"), [("@ana".into(), 0), ("@Ana.Maria".into(), 1)]);
        assert_eq!(named("(@moderação) @todos."), [("@moderação".into(), 2), ("@todos".into(), 3)]);
        for nothing in ["email@ana", "@anabela", "@ana_", "`@ana`", "```\n@ana\n```", "@", "@ninguem"] {
            assert!(named(nothing).is_empty(), "{nothing}");
        }
        // Crase sem par não esconde o resto.
        assert_eq!(named("` @ana").len(), 1);
        assert_eq!(named("``` @ana").len(), 1);
    }
}
