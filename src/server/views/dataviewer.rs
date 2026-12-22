//! DataViewer: tabla paginada de un objeto de `.GlobalEnv`, más describe y
//! frequency. Como Environment, la consulta escribe a un archivo temporal y el
//! server lo lee al recibir el reply.

use std::path::Path;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::r_string_literal;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DataMode {
    #[default]
    Data,
    Describe,
    Frequency,
}

impl DataMode {
    pub fn label(self) -> &'static str {
        match self {
            DataMode::Data => "data",
            DataMode::Describe => "describe",
            DataMode::Frequency => "frequency",
        }
    }

    fn r_code(self) -> &'static str {
        self.label()
    }
}

#[derive(Default)]
pub struct DataViewerState {
    pub source: String,
    pub mode: DataMode,
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub class: Option<String>,
    pub dims: Option<(usize, usize)>,
    pub sort_col: Option<usize>,
    pub sort_desc: bool,
    /// Líneas para Describe/Frequency.
    pub lines: Vec<String>,
    pub selected: usize,
    pub hscroll: usize,
    pub page: usize,
    pub page_size: usize,
    pub loading: bool,
}

impl DataViewerState {
    pub fn open(&mut self, source: String, mode: DataMode) {
        self.source = source;
        self.mode = mode;
        self.header.clear();
        self.rows.clear();
        self.lines.clear();
        self.class = None;
        self.dims = None;
        self.sort_col = None;
        self.sort_desc = false;
        self.selected = 0;
        self.hscroll = 0;
        self.page = 0;
        if self.page_size == 0 {
            self.page_size = 100;
        }
        self.loading = true;
    }

    pub fn title(&self) -> String {
        format!("{} · {}", self.source, self.mode.label())
    }

    pub fn page_count(&self) -> usize {
        if self.page_size == 0 {
            return 1;
        }
        self.rows.len().div_ceil(self.page_size).max(1)
    }

    pub fn page_rows(&self) -> &[Vec<String>] {
        let start = (self.page * self.page_size).min(self.rows.len());
        let end = (start + self.page_size).min(self.rows.len());
        &self.rows[start..end]
    }

    pub fn select(&mut self, delta: i32) {
        let n = self.page_rows().len() as i32;
        if n == 0 {
            return;
        }
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    /// `s`: rota la columna de orden (off → 1ª → 2ª … → off).
    pub fn cycle_sort(&mut self) {
        let n = self.header.len();
        self.sort_col = match self.sort_col {
            None if n > 0 => Some(0),
            Some(c) if c + 1 < n => Some(c + 1),
            _ => None,
        };
        self.apply_sort();
    }

    /// `S`: invierte el orden.
    pub fn toggle_sort_dir(&mut self) {
        if self.sort_col.is_some() {
            self.sort_desc = !self.sort_desc;
            self.apply_sort();
        }
    }

    fn apply_sort(&mut self) {
        if let Some(col) = self.sort_col {
            let desc = self.sort_desc;
            self.rows.sort_by(|a, b| {
                let av = a.get(col).map(String::as_str).unwrap_or("");
                let bv = b.get(col).map(String::as_str).unwrap_or("");
                let ord = match (av.parse::<f64>(), bv.parse::<f64>()) {
                    (Ok(x), Ok(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                    _ => av.cmp(bv),
                };
                if desc { ord.reverse() } else { ord }
            });
        }
        self.selected = 0;
    }

    pub fn next_page(&mut self, delta: i32) {
        let n = self.page_count() as i32;
        self.page = ((self.page as i32 + delta).rem_euclid(n.max(1))) as usize;
        self.selected = 0;
    }

    pub fn finish(&mut self, text: &str) {
        self.loading = false;
        let clean = crate::core::ansi::strip_ansi(text);
        match self.mode {
            DataMode::Data => {
                self.header.clear();
                self.rows.clear();
                self.dims = None;
                for (i, line) in clean.lines().enumerate() {
                    let fields: Vec<String> = line.split('\t').map(str::to_string).collect();
                    if let Some(rest) = line.strip_prefix("@@DIM\t") {
                        let mut it = rest.split('\t');
                        let nrow = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                        let ncol = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                        self.dims = Some((nrow, ncol));
                    } else if let Some(rest) = line.strip_prefix("@@CLS\t") {
                        self.class = Some(rest.to_string());
                    } else if i == 0 || self.header.is_empty() {
                        self.header = fields;
                    } else {
                        self.rows.push(fields);
                    }
                }
            }
            _ => {
                self.lines = clean.lines().map(str::to_string).collect();
            }
        }
    }

    pub fn render(&self, f: &mut Frame, area: Rect) {
        let mut lines: Vec<Line> = Vec::new();
        let dims = self
            .dims
            .map(|(r, c)| format!("{r} x {c}"))
            .unwrap_or_default();
        let class = self
            .class
            .as_ref()
            .map(|c| format!(" · {c}"))
            .unwrap_or_default();
        let sort = match self.sort_col {
            Some(c) => format!(
                " · orden: {}{}",
                self.header.get(c).map(String::as_str).unwrap_or("?"),
                if self.sort_desc { " ↓" } else { " ↑" }
            ),
            None => String::new(),
        };
        lines.push(Line::from(Span::styled(
            format!(
                " {} {} · página {}/{} · {} filas {}{}{}{}",
                self.source,
                self.mode.label(),
                self.page + 1,
                self.page_count(),
                self.rows.len(),
                dims,
                class,
                sort,
                if self.loading { " · cargando…" } else { "" }
            ),
            Style::default()
                .fg(Color::Black)
                .bg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
        )));

        match self.mode {
            DataMode::Data => {
                let header: Vec<String> = self
                    .header
                    .iter()
                    .skip(self.hscroll)
                    .map(|h| format!("{:<14}", truncate(h, 14)))
                    .collect();
                lines.push(Line::from(Span::styled(
                    header.join("│"),
                    Style::default().add_modifier(Modifier::BOLD),
                )));
                for (i, row) in self.page_rows().iter().enumerate() {
                    let style = if i == self.selected {
                        Style::default()
                            .bg(Color::Blue)
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    let cells: Vec<String> = row
                        .iter()
                        .skip(self.hscroll)
                        .map(|c| format!("{:<14}", truncate(c, 14)))
                        .collect();
                    lines.push(Line::from(Span::styled(cells.join("│"), style)));
                }
                if self.rows.is_empty() && !self.loading {
                    lines.push(Line::from(" (sin filas)"));
                }
            }
            _ => {
                for line in &self.lines {
                    lines.push(Line::from(line.clone()));
                }
                if self.lines.is_empty() && !self.loading {
                    lines.push(Line::from(" (sin resultados)"));
                }
            }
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

/// Snippet R que escribe el objeto `name` de `.GlobalEnv` a `path` según modo.
pub fn query_code(name: &str, mode: DataMode, path: &Path) -> String {
    let name = super::r_escape(name);
    let path = r_string_literal(path);
    let mode = mode.r_code();
    format!(
        r#"local({{
  con <- file("{path}", "w")
  on.exit(close(con))
  x <- get("{name}", envir = .GlobalEnv)
  mode <- "{mode}"
  if (mode == "data") {{
    d <- as.data.frame(x)
    writeLines(paste("@@CLS", paste(class(x), collapse = ", "), sep = "\t"), con)
    writeLines(paste("@@DIM", nrow(d), ncol(d), sep = "\t"), con)
    d <- utils::head(d, 1000)
    write.table(d, con, sep = "\t", quote = FALSE, row.names = FALSE, na = "NA")
  }} else if (mode == "describe") {{
    writeLines(utils::capture.output(print(summary(x))), con)
  }} else {{
    writeLines(utils::capture.output(print(table(x, useNA = "ifany"))), con)
  }}
}})"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dim_header_and_rows() {
        let mut d = DataViewerState::default();
        d.open("df".into(), DataMode::Data);
        d.finish("@@DIM\t2\t3\na\tb\tc\n1\t2\t3\n4\t5\t6\n");
        assert_eq!(d.dims, Some((2, 3)));
        assert_eq!(d.header, vec!["a", "b", "c"]);
        assert_eq!(d.rows.len(), 2);
        assert_eq!(d.rows[1][2], "6");
        assert!(!d.loading);
    }

    #[test]
    fn parses_class_and_sorts() {
        let mut d = DataViewerState::default();
        d.open("df".into(), DataMode::Data);
        d.finish("@@CLS\tdata.frame\n@@DIM\t3\t2\na\tb\n10\tx\n2\ty\n1\tz\n");
        assert_eq!(d.class.as_deref(), Some("data.frame"));
        d.cycle_sort();
        assert_eq!(d.sort_col, Some(0));
        // Orden numérico, no lexicográfico.
        assert_eq!(d.rows[0][0], "1");
        assert_eq!(d.rows[1][0], "2");
        assert_eq!(d.rows[2][0], "10");
        d.toggle_sort_dir();
        assert_eq!(d.rows[0][0], "10");
        d.cycle_sort(); // columna b
        d.cycle_sort(); // off
        assert_eq!(d.sort_col, None);
    }

    #[test]
    fn describe_keeps_lines() {
        let mut d = DataViewerState::default();
        d.open("x".into(), DataMode::Describe);
        d.finish("   Min. 1st Qu.\n    1.0     2.0\n");
        assert_eq!(d.lines.len(), 2);
    }

    #[test]
    fn pages_and_selection_wrap() {
        let mut d = DataViewerState::default();
        d.page_size = 2;
        d.rows = vec![vec!["1".into()], vec!["2".into()], vec!["3".into()]];
        assert_eq!(d.page_count(), 2);
        assert_eq!(d.page_rows().len(), 2);
        d.select(-1);
        assert_eq!(d.selected, 1);
        d.next_page(1);
        assert_eq!(d.page, 1);
        assert_eq!(d.page_rows().len(), 1);
        d.select(1);
        assert_eq!(d.selected, 0);
        d.next_page(1);
        assert_eq!(d.page, 0);
    }

    #[test]
    fn query_escapes_name() {
        let code = query_code(r#"a"b"#, DataMode::Data, Path::new("/tmp/x.tsv"));
        assert!(code.contains(r#"get("a\"b""#));
        assert!(code.contains(r#""/tmp/x.tsv""#));
    }
}
