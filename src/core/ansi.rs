//! Parser mínimo de secuencias ANSI/SGR a spans de ratatui.
//! No es un emulador de terminal: solo estilo de texto y control de línea.

use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

#[derive(Clone, Debug, Default)]
pub struct AnsiState {
    style: Style,
    base: Style,
}

impl AnsiState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Estilo al que vuelve un `SGR 0` (por ejemplo rojo para stderr).
    pub fn with_base(base: Style) -> Self {
        Self { style: base, base }
    }

    pub fn style(&self) -> Style {
        self.style
    }

    /// Consume `text` acumulando spans en `current` y cerrando líneas en `lines`.
    pub fn feed(
        &mut self,
        text: &str,
        current: &mut Vec<Span<'static>>,
        lines: &mut Vec<Line<'static>>,
    ) {
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' => self.escape(&mut chars),
                '\n' => lines.push(Line::from(std::mem::take(current))),
                // R usa \r para progress bars: reinicia la línea visible.
                '\r' => current.clear(),
                '\t' => push_str(current, "    ", self.style),
                c if (c as u32) < 0x20 => {}
                c => {
                    let mut buf = [0u8; 4];
                    push_str(current, c.encode_utf8(&mut buf), self.style);
                }
            }
        }
    }

    fn escape(&mut self, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
        match chars.next() {
            Some('[') => {
                let mut seq = String::new();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        if c == 'm' {
                            self.sgr(&seq);
                        }
                        break;
                    }
                    seq.push(c);
                }
            }
            Some(']') => {
                // OSC ... BEL | ST
                let mut prev = '\0';
                for c in chars.by_ref() {
                    if c == '\x07' || (prev == '\x1b' && c == '\\') {
                        break;
                    }
                    prev = c;
                }
            }
            _ => {}
        }
    }

    fn sgr(&mut self, seq: &str) {
        let params: Vec<u32> = if seq.is_empty() {
            vec![0]
        } else {
            seq.split(';')
                .map(|p| {
                    // Sub-parámetros tipo 38:2::r:g:b se separan con ':'.
                    p.split(':').next().unwrap_or("").parse().unwrap_or(0)
                })
                .collect()
        };
        let mut i = 0;
        while i < params.len() {
            let p = params[i];
            match p {
                0 => self.style = self.base,
                1 => self.style = self.style.add_modifier(Modifier::BOLD),
                2 => self.style = self.style.add_modifier(Modifier::DIM),
                3 => self.style = self.style.add_modifier(Modifier::ITALIC),
                4 => self.style = self.style.add_modifier(Modifier::UNDERLINED),
                7 => self.style = self.style.add_modifier(Modifier::REVERSED),
                22 => {
                    self.style = self
                        .style
                        .remove_modifier(Modifier::BOLD | Modifier::DIM)
                }
                23 => self.style = self.style.remove_modifier(Modifier::ITALIC),
                24 => self.style = self.style.remove_modifier(Modifier::UNDERLINED),
                27 => self.style = self.style.remove_modifier(Modifier::REVERSED),
                30..=37 => self.style = self.style.fg(basic(p as u8 - 30, false)),
                39 => self.style.fg = None,
                40..=47 => self.style = self.style.bg(basic(p as u8 - 40, false)),
                49 => self.style.bg = None,
                90..=97 => self.style = self.style.fg(basic(p as u8 - 90, true)),
                100..=107 => self.style = self.style.bg(basic(p as u8 - 100, true)),
                38 | 48 => {
                    let color = match params.get(i + 1) {
                        Some(5) => params.get(i + 2).map(|&n| Color::Indexed(n as u8)),
                        Some(2) => params.get(i + 4).map(|&b| {
                            Color::Rgb(
                                params[i + 2] as u8,
                                params[i + 3] as u8,
                                b as u8,
                            )
                        }),
                        _ => None,
                    };
                    let consumed = match params.get(i + 1) {
                        Some(5) => 2,
                        Some(2) => 4,
                        _ => 0,
                    };
                    if let Some(color) = color {
                        if p == 38 {
                            self.style = self.style.fg(color);
                        } else {
                            self.style = self.style.bg(color);
                        }
                    }
                    i += consumed;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

fn basic(n: u8, bright: bool) -> Color {
    let base = [
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::Gray,
    ][(n % 8) as usize];
    if !bright {
        return base;
    }
    match n % 8 {
        0 => Color::DarkGray,
        1 => Color::LightRed,
        2 => Color::LightGreen,
        3 => Color::LightYellow,
        4 => Color::LightBlue,
        5 => Color::LightMagenta,
        6 => Color::LightCyan,
        _ => Color::White,
    }
}

/// Quita secuencias ANSI (CSI y OSC) dejando el texto plano.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                let mut prev = '\0';
                for c in chars.by_ref() {
                    if c == '\x07' || (prev == '\x1b' && c == '\\') {
                        break;
                    }
                    prev = c;
                }
            }
            _ => {}
        }
    }
    out
}

fn push_str(spans: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if let Some(last) = spans.last_mut() {
        if last.style == style {
            last.content = format!("{}{}", last.content, text).into();
            return;
        }
    }
    spans.push(Span::styled(text.to_string(), style));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<Line<'static>> {
        let mut state = AnsiState::new();
        let mut lines = Vec::new();
        let mut current = Vec::new();
        state.feed(text, &mut current, &mut lines);
        if !current.is_empty() {
            lines.push(Line::from(current));
        }
        lines
    }

    #[test]
    fn plain_text() {
        let lines = parse("hola");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].spans[0].content, "hola");
    }

    #[test]
    fn bold_and_reset() {
        let lines = parse("\x1b[1mB\x1b[0mN");
        assert!(lines[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert!(!lines[0].spans[1].style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn color_256_and_rgb() {
        let lines = parse("\x1b[38;5;208mX\x1b[38;2;1;2;3mY");
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Indexed(208)));
        assert_eq!(lines[0].spans[1].style.fg, Some(Color::Rgb(1, 2, 3)));
    }

    #[test]
    fn basic_colors() {
        let lines = parse("\x1b[31mR\x1b[92mG");
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Red));
        assert_eq!(lines[0].spans[1].style.fg, Some(Color::LightGreen));
    }

    #[test]
    fn carriage_return_resets_line() {
        let lines = parse("abc\rX");
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "X");
    }

    #[test]
    fn newline_splits() {
        let lines = parse("a\nb");
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn strip_removes_escapes() {
        assert_eq!(strip_ansi("\x1b[31mrojo\x1b[0m y \x1b]0;t\x07fin"), "rojo y fin");
        assert_eq!(strip_ansi("sin escapes"), "sin escapes");
    }

    #[test]
    fn unknown_csi_is_ignored() {
        let lines = parse("\x1b[2Ka");
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "a");
    }
}
