//! Environment: lista de objetos de `.GlobalEnv`, refrescada tras cada
//! ejecución. El snippet R escribe el listado a un archivo de la sesión: Ark
//! puede desordenar iopub respecto del execute_reply, y el archivo está
//! completo cuando el kernel responde.

use std::path::Path;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::r_string_literal;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvRow {
    pub name: String,
    pub class: String,
    pub length: String,
    pub preview: String,
}

#[derive(Default)]
pub struct EnvState {
    pub rows: Vec<EnvRow>,
    pub selected: usize,
    pub loading: bool,
    pub confirm_delete: Option<String>,
}

impl EnvState {
    pub fn select(&mut self, delta: i32) {
        if self.rows.is_empty() {
            return;
        }
        let n = self.rows.len() as i32;
        let next = (self.selected as i32 + delta).rem_euclid(n);
        self.selected = next as usize;
    }

    pub fn selected_row(&self) -> Option<&EnvRow> {
        self.rows.get(self.selected)
    }

    pub fn render(&self, f: &mut Frame, area: Rect) {
        let mut lines = Vec::new();
        let header = Line::from(vec![
            Span::styled(
                format!("{:<20}", "Name"),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:<16}", "Class"),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled("Value", Style::default().add_modifier(Modifier::BOLD)),
        ]);
        lines.push(header);
        if self.rows.is_empty() {
            let msg = if self.loading {
                "cargando…"
            } else {
                "sin objetos en .GlobalEnv"
            };
            lines.push(Line::from(Span::styled(
                msg,
                Style::default().add_modifier(Modifier::DIM),
            )));
        }
        for (i, row) in self.rows.iter().enumerate() {
            let style = if i == self.selected {
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let marker = if self.confirm_delete.as_deref() == Some(row.name.as_str()) {
                "?"
            } else {
                " "
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{:<20}", truncate(&row.name, 19)), style),
                Span::styled(format!("{:<16}", truncate(&row.class, 15)), style),
                Span::styled(format!("{marker}{}", row.preview), style),
            ]));
        }
        f.render_widget(Paragraph::new(lines), area);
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

/// Snippet R que escribe el listado de `.GlobalEnv` a `path`.
pub fn query_code(path: &Path) -> String {
    let literal = r_string_literal(path);
    format!(
        r#"local({{
  con <- file("{literal}", "w")
  on.exit(close(con))
  for (n in ls(envir = .GlobalEnv)) {{
    x <- get(n, envir = .GlobalEnv)
    cls <- paste(class(x), collapse = ",")
    len <- tryCatch(length(x), error = function(e) NA)
    prev <- tryCatch({{
      out <- utils::capture.output(utils::str(x, max.level = 0, give.attr = FALSE))
      gsub("[\t\r\n]", " ", paste(utils::head(out, 1), collapse = " "))
    }}, error = function(e) "")
    writeLines(paste("@@OBJ", n, cls, len, prev, sep = "\t"), con)
  }}
}})"#
    )
}
/// Parsea líneas `@@OBJ\tname\tclass\tlen\tpreview` (ignora color ANSI).
pub fn parse_output(buf: &str) -> Vec<EnvRow> {
    let clean = crate::core::ansi::strip_ansi(buf);
    clean
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("@@OBJ\t")?;
            let mut parts = rest.splitn(4, '\t');
            let name = parts.next()?.to_string();
            let class = parts.next().unwrap_or("").to_string();
            let length = parts.next().unwrap_or("").to_string();
            let preview = parts.next().unwrap_or("").to_string();
            Some(EnvRow {
                name,
                class,
                length,
                preview,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_marker_lines() {
        let buf = "@@OBJ\tx\tnumeric\t1\t num 42\n@@OBJ\tf\tfunction\t1\tfunction (x)\n";
        let rows = parse_output(buf);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "x");
        assert_eq!(rows[0].class, "numeric");
        assert_eq!(rows[0].preview, " num 42");
        assert_eq!(rows[1].name, "f");
    }

    #[test]
    fn parses_colored_output() {
        let buf = "\x1b[0;38;5;157m@@OBJ\t\x1b[0mz\tnumeric\t1\t z\n";
        let rows = parse_output(buf);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "z");
    }

    #[test]
    fn ignores_plain_output() {
        assert!(parse_output("hola\n[1] 2\n").is_empty());
    }

    #[test]
    fn query_escapes_path() {
        let code = query_code(Path::new("/tmp/a\"b.tsv"));
        assert!(code.contains(r#"/tmp/a\"b.tsv"#));
    }
}
