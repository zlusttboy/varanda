//! Formatação das mensagens: o que a pessoa digitou vira o Markdown que a tela desenha, com todo o resto protegido.

use std::fmt::Write;
use std::ops::Range;

use reqwest::Url;
use slint::StyledText;

use crate::mentions::{self, code, is_word};

/// O que se digita e o que a tela entende.
const MARKS: [(&str, &str); 4] = [("**", "**"), ("~~", "~~"), ("*", "*"), ("_", "*")];
const SECRET: &str = "||";
/// Uma mensagem feita só de marcas não pode afundar a leitura.
const DEEP: usize = 8;
/// Espaço que não some no começo da linha.
const FIXED: char = '\u{a0}';
/// Espaço quase invisível: sem ele, `**oi!**ana` não fica em negrito.
const HAIR: char = '\u{200a}';

/// Quem pode ser chamado: `key` é o que se digita depois do `@`, e `shown`, o que aparece.
pub struct Named {
    pub key: String,
    pub shown: String,
    /// 0 em cargo e em "todos".
    pub person: i64,
    pub color: String,
}

struct Writer<'a> {
    body: &'a str,
    calls: Vec<(Range<usize>, usize)>,
    named: &'a [Named],
    /// Mensagem, para o clique no spoiler saber qual mostrar.
    id: i64,
    open: bool,
    /// Sem formatação, para citar.
    flat: bool,
    depth: usize,
    out: String,
}

/// Tamanho do que está entre duas marcas, na mesma linha.
fn between(rest: &str, mark: &str) -> Option<usize> {
    let inside = rest.strip_prefix(mark)?;
    let line = &inside[..inside.find('\n').unwrap_or(inside.len())];
    let from = line.chars().next()?.len_utf8();
    let mut end = line[from..].find(mark)? + from;
    // Em `***oi***`, o itálico fica dentro do negrito.
    while mark.len() == 2 && line[end + 2..].starts_with(&mark[..1]) {
        end += 1;
    }
    let inner = &line[..end];
    let tight = !inner.starts_with(char::is_whitespace) && !inner.ends_with(char::is_whitespace);
    (tight && (mark.len() == 2 || !inner.starts_with(mark))).then_some(end)
}

/// Pontuação no fim da frase não faz parte do link; parêntese só faz se abriu dentro dele.
fn trim(mut link: &str) -> &str {
    while let Some(last) = link.chars().next_back() {
        let unopened = last == ')' && link.matches(')').count() > link.matches('(').count();
        if !".,;:!?'\"*_~|]".contains(last) && !unopened {
            break;
        }
        link = &link[..link.len() - last.len_utf8()];
    }
    link
}

impl<'a> Writer<'a> {
    fn raw(&mut self, text: &str) {
        if !self.flat {
            self.out.push_str(text);
        }
    }

    fn letter(&mut self, letter: char) {
        let starting = self.out.is_empty() || self.out.ends_with('\n');
        match letter {
            _ if self.flat => self.out.push(letter),
            '\n' => {
                if starting {
                    self.out.push(FIXED);
                }
                self.out.push_str("\\\n");
            }
            '\t' => self.out.extend([FIXED; 4]),
            ' ' if starting || self.out.ends_with(FIXED) => self.out.push(FIXED),
            _ => {
                if letter.is_ascii_punctuation() {
                    self.out.push('\\');
                }
                self.out.push(letter);
            }
        }
    }

    fn text(&mut self, text: &str) {
        text.chars().for_each(|letter| self.letter(letter));
    }

    fn code(&mut self, line: &str) {
        if self.flat {
            return self.out.push_str(line);
        }
        let words = line.trim_start();
        let longest = words.split(|letter| letter != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat(longest + 1);
        let mut margin = String::from(FIXED).repeat(line.chars().count() - words.chars().count());
        if words.is_empty() && margin.is_empty() {
            margin.push(FIXED);
        }
        let _ = write!(self.out, "{fence} {margin}{} {fence}", words.trim_end());
    }

    fn block(&mut self, inside: &str) {
        // Depois das crases pode vir o nome da linguagem.
        let named = |first: &str| first.chars().all(|letter| letter.is_ascii_alphanumeric() || "+-_#".contains(letter));
        let inside = inside.split_once('\n').filter(|(first, rest)| named(first) && !rest.trim().is_empty()).map_or(inside, |(_, rest)| rest);
        for (index, line) in inside.trim_end_matches('\n').split('\n').enumerate() {
            if index > 0 {
                self.letter('\n');
            }
            self.code(line);
        }
    }

    fn run(&mut self, place: Range<usize>) {
        let body = self.body;
        let mut at = place.start;
        while let Some(letter) = body[at..place.end].chars().next() {
            let size = self.piece(&body[at..place.end], at, letter);
            if size == 0 {
                self.letter(letter);
                at += letter.len_utf8();
            } else {
                at += size;
            }
        }
    }

    /// Escreve o que começa em `at` e devolve quanto leu, ou 0 se é uma letra comum.
    fn piece(&mut self, rest: &str, at: usize, letter: char) -> usize {
        let before = self.body[..at].chars().next_back().unwrap_or('\n');
        if before == '\n' && letter == '>' {
            let line = rest.find('\n').unwrap_or(rest.len());
            let skip = if rest[1..].starts_with(' ') { 2 } else { 1 };
            self.raw("<font color=\"#a0a1a9\">▎ ");
            self.run(at + skip..at + line);
            self.raw("</font>");
            return line;
        }
        if let Some((fence, size)) = code(rest) {
            let inside = &rest[fence..size - fence];
            if fence == 1 {
                self.code(inside);
                return size;
            }
            if before != '\n' {
                self.letter('\n');
            }
            self.block(inside);
            if !rest[size..].is_empty() && !rest[size..].starts_with('\n') {
                self.letter('\n');
            }
            return size;
        }
        if self.depth < DEEP {
            let size = self.styled(rest, at, before);
            if size > 0 {
                return size;
            }
        }
        if (rest.starts_with("https://") || rest.starts_with("http://")) && !is_word(before) {
            let end = rest.find(|letter: char| letter.is_whitespace() || "<>".contains(letter)).unwrap_or(rest.len());
            let link = trim(&rest[..end]);
            if let Ok(url) = Url::parse(link) {
                self.raw("[");
                self.text(link);
                self.raw(&format!("](<{}>)", url.as_str().replace('&', "&amp;")));
                return link.len();
            }
        }
        let call = self.calls.iter().find(|(place, _)| place.start == at && place.len() <= rest.len()).cloned();
        if let Some((place, index)) = call {
            let named = self.named;
            let who = &named[index];
            let (start, end) = match who.person {
                0 => (format!("<font color=\"{}\">", who.color), "</font>".into()),
                person => ("[".into(), format!("](<pessoa:{person}>)")),
            };
            self.raw(&start);
            self.letter('@');
            self.text(&who.shown);
            self.raw(&end);
            return place.len();
        }
        0
    }

    fn styled(&mut self, rest: &str, at: usize, before: char) -> usize {
        self.depth += 1;
        let mut size = 0;
        if let Some(inner) = between(rest, SECRET) {
            if self.flat {
                self.out.push_str("(spoiler)");
            } else if self.open {
                self.run(at + 2..at + 2 + inner);
            } else {
                let link = format!("[mostrar spoiler](<segredo:{}>)", self.id);
                self.out.push_str(&link);
            }
            size = inner + 4;
        }
        for (typed, drawn) in MARKS {
            if size > 0 {
                break;
            }
            let Some(inner) = between(rest, typed) else { continue };
            let after = rest[inner + 2 * typed.len()..].chars().next().unwrap_or(' ');
            // `nome_do_arquivo` não é itálico.
            if typed == "_" && (is_word(before) || is_word(after)) {
                continue;
            }
            let inside = &rest[typed.len()..typed.len() + inner];
            if before.is_alphanumeric() && !inside.starts_with(char::is_alphanumeric) {
                self.raw(&HAIR.to_string());
            }
            self.raw(drawn);
            self.run(at + typed.len()..at + typed.len() + inner);
            self.raw(drawn);
            if after.is_alphanumeric() && !inside.ends_with(char::is_alphanumeric) {
                self.raw(&HAIR.to_string());
            }
            size = inner + 2 * typed.len();
        }
        self.depth -= 1;
        size
    }
}

fn write(body: &str, named: &[Named], id: i64, open: bool, flat: bool) -> String {
    let names: Vec<&str> = named.iter().map(|who| who.key.as_str()).collect();
    let mut writer = Writer { body, calls: mentions::find(body, &names), named, id, open, flat, depth: 0, out: String::new() };
    writer.run(0..body.len());
    writer.out
}

/// `open` mostra os spoilers.
pub fn rich(body: &str, named: &[Named], id: i64, open: bool) -> StyledText {
    if !body.contains(['*', '_', '~', '`', '|', '@', '\n', '>']) && !body.contains("http") {
        return StyledText::from_plain_text(body);
    }
    StyledText::from_markdown(&write(body, named, id, open, false)).unwrap_or_else(|_| StyledText::from_plain_text(body))
}

/// Sem as marcas, para citar a mensagem em outro lugar. O spoiler continua escondido.
pub fn plain(body: &str, named: &[Named]) -> String {
    write(body, named, 0, false, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named() -> [Named; 2] {
        let who = |key: &str, shown: &str, person| Named { key: key.into(), shown: shown.into(), person, color: "#ff8593".into() };
        [who("ana", "Ana *Clara*", 2), who("Festa", "Festa", 0)]
    }

    #[test]
    fn what_is_typed_becomes_only_what_was_meant() {
        let drawn = |body: &str| write(body, &named(), 7, false, false);
        assert_eq!(drawn("**oi** *a* ~~b~~ _c_ ***d***"), "**oi** *a* ~~b~~ *c* ***d***");
        assert_eq!(drawn("# 1. a_b_c <u>x</u> & ** 2 * 3"), r"\# 1\. a\_b\_c \<u\>x\<\/u\> \& \*\* 2 \* 3");
        assert_eq!(drawn("oi @ana, @festa"), r##"oi [\@Ana \*Clara\*](<pessoa:2>)\, <font color="#ff8593">\@Festa</font>"##);
        assert_eq!(drawn("(https://a.b/c?d=1&e=2)."), r"\([https\:\/\/a\.b\/c\?d\=1\&e\=2](<https://a.b/c?d=1&amp;e=2>)\)\.");
        assert_eq!(drawn("[banco](http://mau.br)"), r"\[banco\]\([http\:\/\/mau\.br](<http://mau.br/>)\)");
        assert_eq!(drawn("`a*b*` ||segredo||"), "` a*b* ` [mostrar spoiler](<segredo:7>)");
        assert_eq!(drawn("a\n\n  b"), "a\\\n\u{a0}\\\n\u{a0}\u{a0}b");
        assert_eq!(drawn("```rs\nlet a;\n  b\n```fim"), "` let a; `\\\n` \u{a0}\u{a0}b `\\\nfim");
        assert_eq!(drawn("> *oi*\nfim"), "<font color=\"#a0a1a9\">▎ *oi*</font>\\\nfim");
        assert_eq!(drawn("**oi!**ana"), "**oi\\!**\u{200a}ana");
        assert_eq!(write("||a **b**||", &[], 7, true, false), "a **b**");
    }

    #[test]
    fn a_quote_has_no_marks_and_keeps_the_secret() {
        assert_eq!(plain("**oi** @ana ||fim|| `x`", &named()), "oi @Ana *Clara* (spoiler) x");
    }

    #[test]
    fn every_message_can_be_drawn() {
        let strange = ["*".repeat(4000), "**~~_||".repeat(500), "```".into(), "> > >".into(), ">".into(), "\n\n".into(), "`` ` ``".into(), "é**ã**é ||||".into()];
        for body in strange.iter().map(String::as_str).chain(["**a", "http://", "https://[", "@", "<font color=\"x\">a</font>", "- a\n- b", "    a", "1) a", "***", "* * *", "a\n---"]) {
            for open in [false, true] {
                let drawn = write(body, &named(), 1, open, false);
                assert!(StyledText::from_markdown(&drawn).is_ok(), "{body:.40} virou {drawn:.80}");
            }
        }
    }
}
