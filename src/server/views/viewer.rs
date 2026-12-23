//! Viewer: Markdown (o Rmd convertido) renderizado a texto con estilos.
//! Sin HTML: solo los bloques que entiende `core::markdown`.

use std::path::{Path, PathBuf};

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::core::markdown::{self, Block};

#[derive(Default)]
pub struct ViewerState {
    pub title: String,
    pub source_path: Option<PathBuf>,
    pub markdown: String,
    pub blocks: Vec<Block>,
    pub scroll: usize,
    /// Chunks de código en orden de aparición, para correrlos con Enter.
    pub code_chunks: Vec<String>,
    pub chunk_idx: usize,
}

impl ViewerState {
    pub fn show_markdown(&mut self, title: String, source: Option<PathBuf>, md: &str) {
        self.title = title;
        self.source_path = source;
        self.markdown = md.to_string();
        self.blocks = markdown::parse(md);
        self.code_chunks = self
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Code { lines, .. } => Some(lines.join("\n")),
                _ => None,
            })
            .collect();
        self.chunk_idx = 0;
        self.scroll = 0;
    }

    pub fn show_rmd(&mut self, title: String, source: Option<PathBuf>, text: &str) {
        let md = markdown::rmd_to_md(text);
        self.show_markdown(title, source, &md);
    }

    /// Abre un archivo del disco (Rmd/R/otros como Markdown).
    pub fn open_file(&mut self, path: &Path) -> bool {
        let Ok(bytes) = std::fs::read(path) else {
            return false;
        };
        let text = String::from_utf8_lossy(&bytes);
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Viewer")
            .to_string();
        let rmd = matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("Rmd") | Some("rmd") | Some("qmd")
        );
        if rmd {
            self.show_rmd(title, Some(path.to_path_buf()), &text);
        } else {
            self.show_markdown(title, Some(path.to_path_buf()), &text);
        }
        true
    }

    pub fn scroll_by(&mut self, delta: i32) {
        self.scroll = (self.scroll as i32 + delta).max(0) as usize;
    }

    pub fn next_chunk(&mut self, delta: i32) {
        if self.code_chunks.is_empty() {
            return;
        }
        let n = self.code_chunks.len() as i32;
        self.chunk_idx = ((self.chunk_idx as i32 + delta).rem_euclid(n)) as usize;
    }

    pub fn current_chunk(&self) -> Option<String> {
        self.code_chunks.get(self.chunk_idx).cloned()
    }

    pub fn chunk_label(&self) -> String {
        if self.code_chunks.is_empty() {
            "sin chunks".into()
        } else {
            format!("chunk {}/{}", self.chunk_idx + 1, self.code_chunks.len())
        }
    }

    pub fn render(&self, f: &mut Frame, area: Rect) {
        let width = area.width.max(20) as usize;
        let mut lines: Vec<Line<'static>> = Vec::new();
        if !self.title.is_empty() {
            lines.push(Line::from(Span::styled(
                format!(" {} ", self.title),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )));
            if !self.code_chunks.is_empty() {
                lines.push(Line::from(Span::styled(
                    format!(" {} · n/N cambia · Enter corre", self.chunk_label()),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            lines.push(Line::from(""));
        }
        for block in &self.blocks {
            render_block(block, width, &mut lines);
        }
        let skip = self.scroll.min(lines.len());
        let visible: Vec<Line> = lines.into_iter().skip(skip).collect();
        f.render_widget(Paragraph::new(visible).wrap(ratatui::widgets::Wrap { trim: false }), area);
    }
}

fn render_block(block: &Block, width: usize, out: &mut Vec<Line<'static>>) {
    match block {
        Block::Heading { level, text } => {
            let color = match level {
                1 => Color::Yellow,
                2 => Color::Cyan,
                _ => Color::LightBlue,
            };
            let style = Style::default()
                .fg(color)
                .add_modifier(Modifier::BOLD);
            for (i, line) in wrap(text, width).into_iter().enumerate() {
                if i == 0 && *level == 1 {
                    out.push(Line::from(Span::styled(
                        "═".repeat(width.min(60)),
                        Style::default().fg(color),
                    )));
                }
                out.push(Line::from(Span::styled(line, style)));
            }
            out.push(Line::from(""));
        }
        Block::Paragraph(text) => {
            for line in wrap(text, width) {
                out.push(Line::from(inline_spans(&line)));
            }
            out.push(Line::from(""));
        }
        Block::Code { lang, lines } => {
            out.push(Line::from(Span::styled(
                format!(" {lang} "),
                Style::default().fg(Color::Black).bg(Color::DarkGray),
            )));
            for line in lines {
                let text: String = line.chars().take(width.saturating_sub(2)).collect();
                out.push(Line::from(Span::styled(
                    format!("  {text}"),
                    Style::default().fg(Color::LightGreen),
                )));
            }
            out.push(Line::from(""));
        }
        Block::List { ordered, items } => {
            for (i, item) in items.iter().enumerate() {
                let marker = if *ordered {
                    format!("{}. ", i + 1)
                } else {
                    "• ".to_string()
                };
                let indent = marker.chars().count();
                let wrapped = wrap(item, width.saturating_sub(indent));
                for (j, line) in wrapped.into_iter().enumerate() {
                    let prefix = if j == 0 {
                        marker.clone()
                    } else {
                        " ".repeat(indent)
                    };
                    let mut spans = vec![Span::styled(prefix, Style::default().fg(Color::Cyan))];
                    spans.extend(inline_spans(&line));
                    out.push(Line::from(spans));
                }
            }
            out.push(Line::from(""));
        }
        Block::Quote(text) => {
            for line in wrap(text, width.saturating_sub(2)) {
                out.push(Line::from(Span::styled(
                    format!("│ {line}"),
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                )));
            }
            out.push(Line::from(""));
        }
        Block::Table { header, rows } => {
            let cols = header
                .len()
                .max(rows.iter().map(Vec::len).max().unwrap_or(0));
            let mut widths = vec![3usize; cols];
            for (i, h) in header.iter().enumerate() {
                widths[i] = widths[i].max(h.chars().count());
            }
            for row in rows {
                for (i, c) in row.iter().enumerate() {
                    widths[i] = widths[i].max(c.chars().count()).min(24);
                }
            }
            let total: usize = widths.iter().map(|w| w + 3).sum();
            if total > width {
                let factor = width as f64 / total as f64;
                for w in &mut widths {
                    *w = ((*w as f64 * factor) as usize).max(3);
                }
            }
            let fmt = |cells: &[String]| -> String {
                let mut s = String::new();
                for (i, w) in widths.iter().enumerate() {
                    let cell = cells.get(i).map(String::as_str).unwrap_or("");
                    s.push_str(&format!(" {:<w$} ", cell, w = w));
                    s.push('│');
                }
                s
            };
            out.push(Line::from(Span::styled(
                fmt(header),
                Style::default().add_modifier(Modifier::BOLD),
            )));
            let sep: String = widths.iter().map(|w| "─".repeat(w + 1)).collect::<Vec<_>>().join("┼")
                + "─";
            out.push(Line::from(Span::styled(sep, Style::default().fg(Color::DarkGray))));
            for row in rows {
                out.push(Line::from(fmt(row)));
            }
            out.push(Line::from(""));
        }
        Block::Image { alt, path } => {
            let box_w = width.min(60).max(10);
            let inner = box_w.saturating_sub(4);
            let border = Style::default().fg(Color::Magenta);
            out.push(Line::from(Span::styled(
                format!("┌{}┐", "─".repeat(box_w.saturating_sub(2))),
                border,
            )));
            out.push(Line::from(vec![
                Span::styled("│ ", border),
                Span::styled(
                    format!("[img] {}", truncate(alt, inner)),
                    Style::default()
                        .fg(Color::Magenta)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            out.push(Line::from(vec![
                Span::styled("│ ", border),
                Span::styled(
                    truncate(path, inner),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
            out.push(Line::from(Span::styled(
                format!("└{}┘", "─".repeat(box_w.saturating_sub(2))),
                border,
            )));
            out.push(Line::from(""));
        }
        Block::Rule => {
            out.push(Line::from(Span::styled(
                "─".repeat(width.min(80)),
                Style::default().fg(Color::DarkGray),
            )));
            out.push(Line::from(""));
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        if !current.is_empty() && current.chars().count() + 1 + wlen > width {
            out.push(std::mem::take(&mut current));
        }
        if wlen > width {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            let chars: Vec<char> = word.chars().collect();
            for chunk in chars.chunks(width) {
                out.push(chunk.iter().collect());
            }
            continue;
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        out.push(current);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Inline: **bold**, *italic*, `code`, [texto](url).
fn inline_spans(text: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    let flush = |plain: &mut String, spans: &mut Vec<Span<'static>>| {
        if !plain.is_empty() {
            spans.push(Span::raw(std::mem::take(plain)));
        }
    };
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix("**") {
            if let Some(end) = stripped.find("**") {
                flush(&mut plain, &mut spans);
                spans.push(Span::styled(
                    stripped[..end].to_string(),
                    Style::default().add_modifier(Modifier::BOLD),
                ));
                rest = &stripped[end + 2..];
                continue;
            }
        }
        if let Some(stripped) = rest.strip_prefix('`') {
            if let Some(end) = stripped.find('`') {
                flush(&mut plain, &mut spans);
                spans.push(Span::styled(
                    stripped[..end].to_string(),
                    Style::default().fg(Color::LightGreen),
                ));
                rest = &stripped[end + 1..];
                continue;
            }
        }
        if let Some(stripped) = rest.strip_prefix('[') {
            if let Some(close) = stripped.find("](") {
                if let Some(end) = stripped[close + 2..].find(')') {
                    flush(&mut plain, &mut spans);
                    spans.push(Span::styled(
                        stripped[..close].to_string(),
                        Style::default().fg(Color::LightBlue).add_modifier(Modifier::UNDERLINED),
                    ));
                    rest = &stripped[close + 2 + end + 1..];
                    continue;
                }
            }
        }
        if let Some(stripped) = rest.strip_prefix('*') {
            if let Some(end) = stripped.find('*') {
                if end > 0 {
                    flush(&mut plain, &mut spans);
                    spans.push(Span::styled(
                        stripped[..end].to_string(),
                        Style::default().add_modifier(Modifier::ITALIC),
                    ));
                    rest = &stripped[end + 1..];
                    continue;
                }
            }
        }
        let c = rest.chars().next().unwrap();
        plain.push(c);
        rest = &rest[c.len_utf8()..];
    }
    flush(&mut plain, &mut spans);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_long_text() {
        let lines = wrap("uno dos tres cuatro cinco", 10);
        assert!(lines.iter().all(|l| l.chars().count() <= 10));
        assert!(lines.len() > 1);
    }

    #[test]
    fn inline_styles_are_split() {
        let spans = inline_spans("a **b** y `c`");
        assert_eq!(spans.len(), 4);
        assert_eq!(spans[1].content, "b");
        assert!(spans[1].style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn chunk_navigation_wraps() {
        let mut v = ViewerState::default();
        v.show_rmd(
            "t".into(),
            None,
            "```{r}\na <- 1\n```\n\ntexto\n\n```{r}\nb <- 2\n```\n",
        );
        assert_eq!(v.code_chunks.len(), 2);
        assert_eq!(v.current_chunk().as_deref(), Some("a <- 1"));
        v.next_chunk(1);
        assert_eq!(v.current_chunk().as_deref(), Some("b <- 2"));
        v.next_chunk(1);
        assert_eq!(v.chunk_idx, 0);
        v.next_chunk(-1);
        assert_eq!(v.chunk_idx, 1);
    }

    #[test]
    fn image_block_is_parsed() {
        let mut v = ViewerState::default();
        v.show_markdown("t".into(), None, "![alt](fig.png)\n");
        assert!(v
            .blocks
            .iter()
            .any(|b| matches!(b, Block::Image { .. })));
    }

    #[test]
    fn viewer_opens_rmd() {
        let mut v = ViewerState::default();
        v.show_rmd("t".into(), None, "x `r 1+1`\n\n```{r}\n1\n```\n");
        assert!(v.markdown.contains("`1+1`"));
        assert!(v.blocks.iter().any(|b| matches!(b, Block::Code { .. })));
    }
}
