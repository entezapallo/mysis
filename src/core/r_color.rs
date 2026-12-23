//! Lexer de una línea de R para colorear texto plano (consola, DataViewer,
//! `str()`). Respeta el texto tal cual: solo clasifica tokens.

use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

use crate::core::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    Plain,
    String,
    Number,
    Constant,
    Keyword,
    Comment,
    Date,
    Na,
    Operator,
}

const KEYWORDS: &[&str] = &[
    "function", "if", "else", "for", "while", "repeat", "break", "next", "return", "in",
];

/// Clasifica `text` en tokens consecutivos (concatenados dan el texto original).
pub fn tokenize(text: &str) -> Vec<(Tok, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<(Tok, String)> = Vec::new();
    let mut plain = String::new();
    let mut i = 0;
    let push = |out: &mut Vec<(Tok, String)>, plain: &mut String, tok: Tok, s: String| {
        if !plain.is_empty() {
            out.push((Tok::Plain, std::mem::take(plain)));
        }
        out.push((tok, s));
    };
    while i < chars.len() {
        let c = chars[i];
        let prev = if i == 0 { None } else { Some(chars[i - 1]) };
        // Comentario hasta el final.
        if c == '#' {
            let rest: String = chars[i..].iter().collect();
            push(&mut out, &mut plain, Tok::Comment, rest);
            i = chars.len();
            continue;
        }
        // String con escapes.
        if c == '"' || c == '\'' {
            let quote = c;
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let s: String = chars[start..i.min(chars.len())].iter().collect();
            push(&mut out, &mut plain, Tok::String, s);
            continue;
        }
        // Fecha YYYY-MM-DD.
        if c.is_ascii_digit() && is_date(&chars[i..]) {
            let s: String = chars[i..i + 10].iter().collect();
            push(&mut out, &mut plain, Tok::Date, s);
            i += 10;
            continue;
        }
        // Número (incluye signo, decimales, exponente y sufijos L/i).
        let number_start = c.is_ascii_digit()
            || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit))
            || (c == '-'
                && chars.get(i + 1).is_some_and(char::is_ascii_digit)
                && prev.is_none_or(|p| p.is_whitespace() || "([{=,;:+-*/^<>&|!".contains(p)));
        if number_start {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_digit()
                    || chars[i] == '.'
                    || chars[i] == 'e'
                    || chars[i] == 'E'
                    || ((chars[i] == '+' || chars[i] == '-')
                        && matches!(chars[i - 1], 'e' | 'E'))
                    || chars[i] == 'L'
                    || chars[i] == 'i')
            {
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            push(&mut out, &mut plain, Tok::Number, s);
            continue;
        }
        // Identificador / constante / keyword.
        if c.is_alphabetic() || c == '.' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let tok = match word.as_str() {
                "NA" | "NaN" => Tok::Na,
                "Inf" | "TRUE" | "FALSE" | "NULL" => Tok::Constant,
                w if KEYWORDS.contains(&w) => Tok::Keyword,
                _ => Tok::Plain,
            };
            if tok == Tok::Plain {
                plain.push_str(&word);
            } else {
                push(&mut out, &mut plain, tok, word);
            }
            continue;
        }
        // Operadores y puntuación.
        let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
        if matches!(
            two.as_str(),
            "<-" | "->" | "=>" | "<=" | ">=" | "==" | "!=" | "::" | "|>" | "&&" | "||"
        ) {
            push(&mut out, &mut plain, Tok::Operator, two);
            i += 2;
            continue;
        }
        if "+-*/^~!&|<>=:$()[]{},".contains(c) {
            push(&mut out, &mut plain, Tok::Operator, c.to_string());
            i += 1;
            continue;
        }
        plain.push(c);
        i += 1;
    }
    if !plain.is_empty() {
        out.push((Tok::Plain, plain));
    }
    out
}

fn is_date(chars: &[char]) -> bool {
    chars.len() >= 10
        && chars[..4].iter().all(char::is_ascii_digit)
        && chars[4] == '-'
        && chars[5].is_ascii_digit()
        && chars[6].is_ascii_digit()
        && chars[7] == '-'
        && chars[8].is_ascii_digit()
        && chars[9].is_ascii_digit()
}

pub fn token_color(tok: Tok, theme: &Theme) -> Color {
    match tok {
        Tok::Plain => theme.fg.0,
        Tok::String => theme.string.0,
        Tok::Number => theme.number.0,
        Tok::Constant => theme.constant.0,
        Tok::Keyword => theme.keyword.0,
        Tok::Comment => theme.comment.0,
        Tok::Date => theme.date.0,
        Tok::Na => theme.na.0,
        Tok::Operator => theme.muted.0,
    }
}

/// Línea coloreada con el tema.
pub fn colorize_line(text: &str, theme: &Theme) -> Line<'static> {
    let spans: Vec<Span<'static>> = tokenize(text)
        .into_iter()
        .map(|(tok, s)| Span::styled(s, Style::default().fg(token_color(tok, theme))))
        .collect();
    Line::from(spans)
}

/// ¿La línea viene sin ningún estilo (texto plano del kernel)?
pub fn is_plain(line: &Line) -> bool {
    line.spans.iter().all(|s| s.style == Style::default())
}

/// Texto plano concatenado de una línea.
pub fn line_text(line: &Line) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(text: &str) -> Vec<(Tok, String)> {
        tokenize(text)
    }

    #[test]
    fn strings_numbers_and_constants() {
        let t = toks(r#"x <- "hola" ; y <- -1.3e+05 ; TRUE"#);
        assert!(t.contains(&(Tok::String, "\"hola\"".into())));
        assert!(t.contains(&(Tok::Number, "-1.3e+05".into())));
        assert!(t.contains(&(Tok::Constant, "TRUE".into())));
        // La concatenación preserva el texto.
        let joined: String = t.into_iter().map(|(_, s)| s).collect();
        assert_eq!(joined, r#"x <- "hola" ; y <- -1.3e+05 ; TRUE"#);
    }

    #[test]
    fn na_date_comment_and_keywords() {
        let t = toks("NA 2024-03-04 # ojo function");
        assert!(t.contains(&(Tok::Na, "NA".into())));
        assert!(t.contains(&(Tok::Date, "2024-03-04".into())));
        assert!(t.contains(&(Tok::Comment, "# ojo function".into())));
        let t = toks("function(x) if (x) 1");
        assert!(t.contains(&(Tok::Keyword, "function".into())));
        assert!(t.contains(&(Tok::Keyword, "if".into())));
    }

    #[test]
    fn operators_and_identifiers() {
        let t = toks("df$col <- pkg::fn(1)");
        assert!(t.contains(&(Tok::Operator, "<-".into())));
        assert!(t.contains(&(Tok::Operator, "::".into())));
        assert!(t.contains(&(Tok::Operator, "$".into())));
        let joined: String = t.into_iter().map(|(_, s)| s).collect();
        assert_eq!(joined, "df$col <- pkg::fn(1)");
    }

    #[test]
    fn plain_check() {
        assert!(is_plain(&Line::from("hola")));
        assert!(!is_plain(&Line::from(Span::styled(
            "hola",
            Style::default().fg(Color::Red)
        ))));
    }
}
