//! Help: documentación de R renderizada a texto plano (`Rd2txt`).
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

    pub fn scroll_by(&mut self, delta: i32) {
        let max = self.lines.len().saturating_sub(1) as i32;
        self.scroll = (self.scroll as i32 + delta).clamp(0, max) as usize;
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
        for line in self.lines.iter().skip(self.scroll) {
            lines.push(Line::from(line.clone()));
        }
        f.render_widget(Paragraph::new(lines), area);
    }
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
    m <- if (is.null(hs)) NULL else hs$matches
    if (!is.null(m) && NROW(m) > 0) {{
      cat("sin ayuda exacta para:", topic, "\n\n", file = con)
      cols <- intersect(c("Package", "Topic", "Title"), colnames(m))
      writeLines(utils::capture.output(print(m[, cols, drop = FALSE])), con)
    }} else {{
      cat("sin ayuda para:", topic, "\n", file = con)
    }}
  }} else {{
    rd <- utils:::.getHelpFile(h[1])
    tools::Rd2txt(rd, out = con)
  }}
}})"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_escapes_topic_and_path() {
        let code = query_code(r#""quoted""#, Path::new("/tmp/a\"b.txt"));
        assert!(code.contains(r#"/tmp/a\"b.txt"#));
        assert!(code.contains(r#"\"quoted\""#));
    }

    #[test]
    fn scroll_is_clamped() {
        let mut h = HelpState::default();
        h.finish("uno\ndos\ntres");
        assert_eq!(h.lines.len(), 3);
        h.scroll_by(10);
        assert_eq!(h.scroll, 2);
        h.scroll_by(-10);
        assert_eq!(h.scroll, 0);
    }
}
