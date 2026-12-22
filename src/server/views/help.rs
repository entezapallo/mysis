//! Help: documentación de R renderizada a texto (`Rd2txt`) con estilos
//! Markdown inline y búsqueda integrada.
//!
//! Como Environment, la consulta escribe a un archivo temporal del session dir
//! y el server lo lee al recibir el `execute_reply` (Ark desordena el iopub).

use std::path::Path;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::{r_escape, r_string_literal};

#[derive(Default)]
pub struct HelpState {
    pub topic: Option<String>,
    pub lines: Vec<String>,
    pub scroll: usize,
    pub loading: bool,
    /// Búsqueda integrada (`/`).
    pub query: String,
    pub searching: bool,
}

impl HelpState {
    pub fn set_topic(&mut self, topic: String) {
        self.topic = Some(topic);
        self.lines.clear();
        self.scroll = 0;
        self.loading = true;
    }

    pub fn finish(&mut self, text: &str) {
        self.lines = text.lines().map(str::to_string).collect();
        self.scroll = 0;
        self.loading = false;
    }

    /// Índices de líneas visibles (todas o las que matchean la búsqueda).
    pub fn matches(&self) -> Vec<usize> {
        if self.query.is_empty() {
            return (0..self.lines.len()).collect();
        }
        let needle = self.query.to_lowercase();
        self.lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.to_lowercase().contains(&needle))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn scroll_by(&mut self, delta: i32) {
        let len = self.matches().len();
        let max = len.saturating_sub(1) as i32;
        self.scroll = (self.scroll as i32 + delta).clamp(0, max) as usize;
    }

    pub fn jump(&mut self, dir: i32) {
        let len = self.matches().len();
        if len == 0 {
            return;
        }
        self.scroll = (self.scroll as i32 + dir).rem_euclid(len as i32) as usize;
    }

    pub fn render(&self, f: &mut Frame, area: Rect) {
        let mut lines: Vec<Line> = Vec::new();
        if let Some(topic) = &self.topic {
            lines.push(Line::from(Span::styled(
                format!(" help({topic}) "),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
        }
        if self.searching || !self.query.is_empty() {
            let matches = self.matches().len();
            lines.push(Line::from(vec![
                Span::styled("/", Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(self.query.clone()),
                Span::styled(
                    if self.searching {
                        format!("  {matches} coincidencia(s) · Enter cierra · Esc limpia")
                    } else {
                        format!("  {matches} coincidencia(s) · n/N salta · Esc limpia")
                    },
                    Style::default().add_modifier(Modifier::DIM),
                ),
            ]));
        }
        if self.loading {
            lines.push(Line::from(Span::styled(
                "cargando…",
                Style::default().add_modifier(Modifier::DIM),
            )));
        } else if self.lines.is_empty() {
            lines.push(Line::from(Span::styled(
                "F1 sobre un símbolo del editor para buscar ayuda",
                Style::default().add_modifier(Modifier::DIM),
            )));
        }
        let matches = self.matches();
        for idx in matches.iter().skip(self.scroll) {
            if let Some(line) = self.lines.get(*idx) {
                lines.push(inline_line(line));
            }
        }
        f.render_widget(Paragraph::new(lines), area);
    }
}

/// Parser inline de Markdown clásico: `**bold**`, `*italic*`, `_italic_`
/// (solo en límite de palabra, como CommonMark), `` `code` `` y `~~tachado~~`.
/// Encabezados `#` se vuelven bold/subrayado según nivel.
pub fn inline_line(text: &str) -> Line<'static> {
    let (level, text) = heading_level(text);
    let chars: Vec<char> = text.chars().collect();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let mut bold = level == 1;
    let mut italic = level >= 3;
    let underline = level == 2;
    let mut strike = false;
    let mut code = false;
    let mut i = 0;
    let flush = |buf: &mut String,
                 spans: &mut Vec<Span<'static>>,
                 bold: bool,
                 italic: bool,
                 underline: bool,
                 strike: bool,
                 code: bool| {
        if buf.is_empty() {
            return;
        }
        let mut style = Style::default();
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        if italic {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if underline {
            style = style.add_modifier(Modifier::UNDERLINED);
        }
        if strike {
            style = style.add_modifier(Modifier::CROSSED_OUT);
        }
        if code {
            style = style.fg(Color::LightYellow);
        }
        spans.push(Span::styled(std::mem::take(buf), style));
    };
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let prev = if i == 0 { None } else { Some(chars[i - 1]) };
        let boundary = prev
            .map(|p| p.is_whitespace() || "([{\"'".contains(p))
            .unwrap_or(true);
        match c {
            '\\' if next.is_some() => {
                buf.push(next.unwrap());
                i += 2;
            }
            '`' => {
                flush(&mut buf, &mut spans, bold, italic, underline, strike, code);
                code = !code;
                i += 1;
            }
            '*' if next == Some('*') => {
                flush(&mut buf, &mut spans, bold, italic, underline, strike, code);
                bold = !bold;
                i += 2;
            }
            '*' => {
                flush(&mut buf, &mut spans, bold, italic, underline, strike, code);
                italic = !italic;
                i += 1;
            }
            '_' if next == Some('_') && (boundary || bold) => {
                flush(&mut buf, &mut spans, bold, italic, underline, strike, code);
                bold = !bold;
                i += 2;
            }
            '_' if boundary || italic => {
                flush(&mut buf, &mut spans, bold, italic, underline, strike, code);
                italic = !italic;
                i += 1;
            }
            '~' if next == Some('~') => {
                flush(&mut buf, &mut spans, bold, italic, underline, strike, code);
                strike = !strike;
                i += 2;
            }
            _ => {
                buf.push(c);
                i += 1;
            }
        }
    }
    flush(&mut buf, &mut spans, bold, italic, underline, strike, code);
    Line::from(spans)
}

fn heading_level(text: &str) -> (u8, &str) {
    let trimmed = text.trim_start();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return (0, text);
    }
    let rest = trimmed[hashes..].strip_prefix(' ').unwrap_or(&trimmed[hashes..]);
    (hashes as u8, rest)
}

/// Snippet R que escribe la ayuda de `topic` a `path` usando `Rd2txt`.
pub fn query_code(topic: &str, path: &Path) -> String {
    let topic = r_escape(topic);
    let path = r_string_literal(path);
    format!(
        r#"local({{
  con <- file("{path}", "w")
  on.exit(close(con))
  topic <- "{topic}"
  h <- tryCatch(utils::help(topic), error = function(e) NULL)
  if (is.null(h) || length(h) == 0) {{
    hs <- tryCatch(utils::help.search(topic), error = function(e) NULL)
    if (!is.null(hs) && length(hs$matches)) {{
      h <- utils::help(hs$matches[1, "Package"], topics = hs$matches[1, "Topic"])
    }}
  }}
  if (is.null(h) || length(h) == 0) {{
    cat("sin ayuda para ", topic, "\\n", file = con, sep = "")
  }} else {{
    tools::Rd2txt(utils:::.getHelpFile(h), out = con)
  }}
}})"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn inline_markdown_styles() {
        let line = inline_line("hola **mundo** y `x <- 1`");
        assert_eq!(text_of(&line), "hola mundo y x <- 1");
        assert!(line.spans.iter().any(|s| s.style.add_modifier.contains(Modifier::BOLD)));
        assert!(line.spans.iter().any(|s| s.content == "x <- 1"));
    }

    #[test]
    fn underscore_does_not_break_identifiers() {
        let line = inline_line("usa ignore_case y _esto_ es itálica");
        assert_eq!(text_of(&line), "usa ignore_case y esto es itálica");
        assert!(
            line.spans
                .iter()
                .any(|s| s.content == "esto" && s.style.add_modifier.contains(Modifier::ITALIC))
        );
    }

    #[test]
    fn strike_and_heading() {
        let line = inline_line("~~viejo~~");
        assert_eq!(text_of(&line), "viejo");
        let h = inline_line("## Título");
        assert_eq!(text_of(&h), "Título");
        assert!(h.spans.iter().all(|s| s.style.add_modifier.contains(Modifier::UNDERLINED)));
    }

    #[test]
    fn search_filters_lines() {
        let mut h = HelpState::default();
        h.finish("alpha\nbeta\nGamma");
        assert_eq!(h.matches().len(), 3);
        h.query = "ga".into();
        assert_eq!(h.matches(), vec![2]);
    }
}
