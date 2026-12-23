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
    Structure,
}

impl DataMode {
    pub fn label(self) -> &'static str {
        match self {
            DataMode::Data => "data",
            DataMode::Describe => "describe",
            DataMode::Frequency => "frequency",
            DataMode::Structure => "structure",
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
    /// Filtro de filas (`f`/`/`).
    pub filter: String,
    pub filtering: bool,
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
        self.filter.clear();
        self.filtering = false;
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
        self.visible().len().div_ceil(self.page_size).max(1)
    }

    /// Filas que pasan el filtro.
    pub fn visible(&self) -> Vec<&Vec<String>> {
        if self.filter.is_empty() {
            return self.rows.iter().collect();
        }
        let needle = self.filter.to_lowercase();
        self.rows
            .iter()
            .filter(|row| {
                row.iter()
                    .any(|cell| cell.to_lowercase().contains(&needle))
            })
            .collect()
    }

    pub fn page_rows(&self) -> Vec<&Vec<String>> {
        let visible = self.visible();
        let start = (self.page * self.page_size).min(visible.len());
        let end = (start + self.page_size).min(visible.len());
        visible[start..end].to_vec()
    }

    /// Ancho por columna según header y celdas (3..=24).
    pub fn col_widths(&self) -> Vec<usize> {
        let mut widths: Vec<usize> = self.header.iter().map(|h| h.chars().count()).collect();
        for row in &self.rows {
            for (i, cell) in row.iter().enumerate() {
                if i >= widths.len() {
                    widths.push(0);
                }
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
        widths.into_iter().map(|w| w.clamp(3, 24)).collect()
    }

    /// Columnas numéricas (todas sus celdas parsean como número o NA).
    pub fn numeric_cols(&self) -> Vec<bool> {
        (0..self.header.len())
            .map(|i| {
                let mut any = false;
                for row in &self.rows {
                    let Some(cell) = row.get(i) else { continue };
                    let cell = cell.trim();
                    if cell.is_empty() || cell == "NA" {
                        continue;
                    }
                    if cell.parse::<f64>().is_err() {
                        return false;
                    }
                    any = true;
                }
                any
            })
            .collect()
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
                " {} · {} · página {}/{} · {}{}{}{}",
                self.source,
                self.mode.label(),
                self.page + 1,
                self.page_count(),
                if dims.is_empty() {
                    format!("{} filas", self.visible().len())
                } else {
                    dims
                },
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
                let widths = self.col_widths();
                let numeric = self.numeric_cols();
                let shown = widths.len().saturating_sub(self.hscroll);
                let header: Vec<String> = self
                    .header
                    .iter()
                    .enumerate()
                    .skip(self.hscroll)
                    .map(|(i, h)| pad(h, widths[i], numeric.get(i).copied().unwrap_or(false)))
                    .collect();
                lines.push(Line::from(Span::styled(
                    header.join("│"),
                    Style::default().add_modifier(Modifier::BOLD),
                )));
                for (i, row) in self.page_rows().iter().enumerate() {
                    let base = if i == self.selected {
                        Style::default()
                            .bg(Color::Blue)
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    let mut spans: Vec<Span> = Vec::new();
                    for (j, (cell, width)) in row
                        .iter()
                        .zip(&widths)
                        .enumerate()
                        .skip(self.hscroll)
                    {
                        if j > self.hscroll {
                            spans.push(Span::styled("│", base.fg(Color::DarkGray)));
                        }
                        spans.push(Span::styled(
                            pad(cell, *width, numeric.get(j).copied().unwrap_or(false)),
                            base.fg(cell_color(cell, &base)),
                        ));
                    }
                    if shown < widths.len() {
                        spans.push(Span::styled("›", base.fg(Color::DarkGray)));
                    }
                    lines.push(Line::from(spans));
                }
                if self.rows.is_empty() && !self.loading {
                    lines.push(Line::from(" (sin filas)"));
                }
            }
            _ => {
                for line in &self.lines {
                    lines.push(crate::core::r_color::colorize_line(
                        line,
                        crate::core::theme::Theme::get(),
                    ));
                }
                if self.lines.is_empty() && !self.loading {
                    lines.push(Line::from(" (sin resultados)"));
                }
            }
        }
        if self.filtering || !self.filter.is_empty() {
            lines.push(Line::from(vec![
                Span::styled("/", Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(self.filter.clone()),
                Span::styled(
                    if self.filtering { "  (Enter aplica · Esc limpia)" } else { "" },
                    Style::default().add_modifier(Modifier::DIM),
                ),
            ]));
        }
        f.render_widget(Paragraph::new(lines), area);
    }
}

fn pad(s: &str, width: usize, right: bool) -> String {
    let text = truncate(s, width);
    let fill = " ".repeat(width.saturating_sub(text.chars().count()));
    if right {
        format!("{fill}{text}")
    } else {
        format!("{text}{fill}")
    }
}

/// Color por tipo de celda (respeta el fondo de la fila seleccionada).
fn cell_color(cell: &str, base: &Style) -> Color {
    if base.bg.is_some() {
        return Color::White;
    }
    let t = cell.trim();
    if t == "NA" || t.is_empty() {
        return Color::DarkGray;
    }
    if t.parse::<f64>().is_ok() {
        return Color::LightCyan;
    }
    if t == "TRUE" || t == "FALSE" {
        return Color::LightMagenta;
    }
    Color::LightGreen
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
  x <- get("{name}")  # .GlobalEnv y luego el search path (iris, mtcars, ...)
  mode <- "{mode}"
  if (mode == "data") {{
    d <- as.data.frame(x)
    writeLines(paste("@@CLS", paste(class(x), collapse = ", "), sep = "\t"), con)
    writeLines(paste("@@DIM", nrow(d), ncol(d), sep = "\t"), con)
    d <- utils::head(d, 1000)
    write.table(d, con, sep = "\t", quote = FALSE, row.names = FALSE, na = "NA")
  }} else if (mode == "describe") {{
    writeLines(utils::capture.output(print(summary(x))), con)
  }} else if (mode == "structure") {{
    writeLines(
      utils::capture.output(utils::str(x, max.level = 2, give.attr = FALSE, vec.len = 4)),
      con
    )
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
    fn widths_alignment_and_filter() {
        let mut d = DataViewerState::default();
        d.open("iris".into(), DataMode::Data);
        d.finish("@@DIM\t3\t2\nSepal.Length\tSpecies\n5.1\tsetosa\n4.9\tversicolor\nNA\tsetosa\n");
        let widths = d.col_widths();
        assert_eq!(widths[0], 12); // "Sepal.Length"
        assert_eq!(widths[1], 10); // "versicolor"
        assert_eq!(d.numeric_cols(), vec![true, false]);
        // Filtro por texto.
        d.filter = "versi".into();
        assert_eq!(d.visible().len(), 1);
        assert_eq!(d.page_rows()[0][1], "versicolor");
        // Padding numérico a la derecha.
        let cell = pad("5.1", 12, true);
        assert_eq!(cell, "         5.1");
        assert_eq!(cell.chars().count(), 12);
    }

    #[test]
    fn structure_mode_keeps_lines() {
        let mut d = DataViewerState::default();
        d.open("iris".into(), DataMode::Structure);
        d.finish("'data.frame':\t150 obs. of  5 variables:\n $ Sepal.Length: num  5.1 4.9\n");
        assert_eq!(d.mode, DataMode::Structure);
        assert_eq!(d.lines.len(), 2);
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
