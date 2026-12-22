//! Packages: paquetes instalados, versión y si están cargados.
//!
//! La consulta escribe a archivo temporal (mismo motivo que Environment).

use std::path::Path;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::r_string_literal;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageRow {
    pub name: String,
    pub version: String,
    pub attached: bool,
}

#[derive(Default)]
pub struct PackagesState {
    pub rows: Vec<PackageRow>,
    pub selected: usize,
    pub loading: bool,
    /// Input de instalación abierto (`i`).
    pub input: Option<String>,
    /// Paquetes en instalación, para el pie.
    pub installing: Option<String>,
    /// Último resultado: (mensaje, ok).
    pub last_result: Option<(String, bool)>,
}

impl PackagesState {
    pub fn select(&mut self, delta: i32) {
        if self.rows.is_empty() {
            return;
        }
        let n = self.rows.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    pub fn selected_row(&self) -> Option<&PackageRow> {
        self.rows.get(self.selected)
    }

    pub fn finish(&mut self, mut rows: Vec<PackageRow>) {
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        self.rows = rows;
        self.loading = false;
        if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
    }

    // ---------- instalar desde CRAN ----------

    pub fn open_install_input(&mut self) {
        self.input = Some(String::new());
        self.last_result = None;
    }

    pub fn close_install_input(&mut self) {
        self.input = None;
    }

    pub fn install_push(&mut self, c: char) {
        if let Some(input) = &mut self.input {
            input.push(c);
        }
    }

    pub fn install_backspace(&mut self) {
        if let Some(input) = &mut self.input {
            input.pop();
        }
    }

    pub fn install_error(&mut self, msg: &str) {
        self.last_result = Some((format!("✘ {msg}"), false));
    }

    /// Valida el input y lo cierra. En error lo deja abierto para corregir.
    pub fn take_install_names(&mut self) -> Result<Vec<String>, String> {
        let Some(input) = self.input.clone() else {
            return Err("sin input".into());
        };
        match parse_install_names(&input) {
            Ok(pkgs) => {
                self.input = None;
                Ok(pkgs)
            }
            Err(e) => Err(e),
        }
    }

    pub fn start_install(&mut self, pkgs: &[String]) {
        self.installing = Some(pkgs.join(", "));
        self.last_result = None;
    }

    pub fn finish_install(&mut self, ok: bool, msg: String) {
        self.installing = None;
        self.last_result = Some((msg, ok));
    }

    pub fn install_reset(&mut self) {
        self.input = None;
        self.installing = None;
        self.last_result = None;
    }

    fn footer_line(&self) -> Option<Line<'static>> {
        if let Some(input) = &self.input {
            return Some(Line::from(Span::styled(
                format!(" Instalar: {input}▏  (Enter instala · Esc cancela)"),
                Style::default().fg(Color::Black).bg(Color::Yellow),
            )));
        }
        if let Some(pkgs) = &self.installing {
            return Some(Line::from(Span::styled(
                format!(" Instalando {pkgs}…  (:interrupt interrumpe)"),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::LightYellow)
                    .add_modifier(Modifier::BOLD),
            )));
        }
        self.last_result.as_ref().map(|(msg, ok)| {
            Line::from(Span::styled(
                format!(" {msg}"),
                if *ok {
                    Style::default().fg(Color::LightGreen)
                } else {
                    Style::default().fg(Color::LightRed)
                },
            ))
        })
    }

    pub fn render(&self, f: &mut Frame, area: Rect) {
        let footer = self.footer_line();
        let chunks = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(if footer.is_some() { 1 } else { 0 }),
        ])
        .split(area);
        let area = chunks[0];
        let mut lines = vec![Line::from(vec![
            Span::styled(
                format!("{:<24}", "Package"),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:<12}", "Version"),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled("Estado", Style::default().add_modifier(Modifier::BOLD)),
        ])];
        if self.rows.is_empty() {
            let msg = if self.loading {
                "cargando…"
            } else {
                "sin paquetes (r para consultar)"
            };
            lines.push(Line::from(Span::styled(
                msg,
                Style::default().add_modifier(Modifier::DIM),
            )));
        }
        let height = area.height.saturating_sub(1) as usize;
        let start = if self.selected >= height {
            self.selected + 1 - height
        } else {
            0
        };
        for (i, row) in self.rows.iter().enumerate().skip(start) {
            let style = if i == self.selected {
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let status = if row.attached { "cargado" } else { "" };
            lines.push(Line::from(vec![
                Span::styled(format!("{:<24}", row.name), style),
                Span::styled(format!("{:<12}", row.version), style),
                Span::styled(
                    status.to_string(),
                    if row.attached {
                        style.fg(Color::LightGreen)
                    } else {
                        style
                    },
                ),
            ]));
        }
        f.render_widget(Paragraph::new(lines), area);
        if let Some(line) = footer {
            if let Some(footer_area) = chunks.get(1) {
                f.render_widget(Paragraph::new(line), *footer_area);
            }
        }
    }
}

/// Snippet R que escribe `@@PKG name version attached` por paquete a `path`.
pub fn query_code(path: &Path) -> String {
    let path = r_string_literal(path);
    format!(
        r#"local({{
  con <- file("{path}", "w")
  on.exit(close(con))
  ip <- utils::installed.packages()
  attached <- sub("^package:", "", grep("^package:", search(), value = TRUE))
  for (i in seq_len(nrow(ip))) {{
    n <- ip[i, "Package"]
    writeLines(paste("@@PKG", n, ip[i, "Version"], if (n %in% attached) "1" else "0", sep = "\t"), con)
  }}
}})"#
    )
}

/// Nombres separados por coma o espacios, sin duplicados y validados.
pub fn parse_install_names(input: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for name in input
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
    {
        if !valid_pkg_name(name) {
            return Err(format!("nombre inválido: {name}"));
        }
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    if out.is_empty() {
        return Err("escribí al menos un paquete".into());
    }
    Ok(out)
}

fn valid_pkg_name(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '.')
}

/// Snippet R que instala `pkgs` con `pak` si está, si no `install.packages`,
/// y escribe `ok`/`fail` a `path` al terminar.
pub fn install_code(pkgs: &[String], path: &Path) -> String {
    let path = r_string_literal(path);
    let pkgs = pkgs
        .iter()
        .map(|p| format!("\"{}\"", super::r_escape(p)))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"local({{
  con <- file("{path}", "w")
  on.exit(close(con), add = TRUE)
  pkgs <- c({pkgs})
  repos <- getOption("repos")
  if (is.null(repos) || !length(repos) || any(repos == "@CRAN@")) {{
    options(repos = c(CRAN = "https://cloud.r-project.org"))
  }}
  cores <- parallel::detectCores()
  if (is.na(cores)) cores <- 1L
  options(Ncpus = max(1L, cores))
  ok <- tryCatch({{
    if (requireNamespace("pak", quietly = TRUE)) {{
      pak::pkg_install(pkgs)
    }} else {{
      utils::install.packages(pkgs, dependencies = NA, quiet = TRUE)
    }}
    all(vapply(pkgs, requireNamespace, logical(1), quietly = TRUE))
  }}, error = function(e) {{ message("install: ", conditionMessage(e)); FALSE }})
  writeLines(if (isTRUE(ok)) "ok" else "fail", con)
}})"#
    )
}

/// Resultado de una instalación a partir del marcador escrito por R.
/// `complete` distingue terminar sin marcador de un timeout/interrupción.
pub fn install_outcome(marker: &str, complete: bool) -> (bool, String) {
    match marker.trim() {
        "ok" => (true, "✔ paquete(s) instalado(s)".into()),
        "fail" => (false, "✘ falló la instalación (ver consola)".into()),
        _ if complete => (false, "✘ la instalación no terminó (ver consola)".into()),
        _ => (false, "✘ instalación interrumpida".into()),
    }
}

/// Parsea líneas `@@PKG\tname\tversion\tattached`.
pub fn parse_output(buf: &str) -> Vec<PackageRow> {
    let clean = crate::core::ansi::strip_ansi(buf);
    clean
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("@@PKG\t")?;
            let mut parts = rest.splitn(3, '\t');
            let name = parts.next()?.to_string();
            let version = parts.next().unwrap_or("").to_string();
            let attached = parts.next().unwrap_or("") == "1";
            Some(PackageRow {
                name,
                version,
                attached,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pkg_lines() {
        let buf = "@@PKG\tstats\t4.4.0\t1\n@@PKG\tdplyr\t1.1.4\t0\nruido\n";
        let rows = parse_output(buf);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "stats");
        assert!(rows[0].attached);
        assert_eq!(rows[1].version, "1.1.4");
        assert!(!rows[1].attached);
    }

    #[test]
    fn parses_and_dedupes_install_names() {
        assert_eq!(
            parse_install_names("dplyr, ggplot2").unwrap(),
            vec!["dplyr", "ggplot2"]
        );
        assert_eq!(parse_install_names("dplyr dplyr").unwrap(), vec!["dplyr"]);
        assert!(parse_install_names("").is_err());
        assert!(parse_install_names("dplyr;rm -rf /").is_err());
        assert!(parse_install_names("1abc").is_err());
        assert!(parse_install_names("a-b").is_err());
    }

    #[test]
    fn install_input_lifecycle() {
        let mut p = PackagesState::default();
        p.open_install_input();
        for c in "dplyr".chars() {
            p.install_push(c);
        }
        p.install_push('-');
        assert!(p.take_install_names().is_err());
        // El input queda abierto para corregir.
        assert!(p.input.is_some());
        p.install_backspace();
        let pkgs = p.take_install_names().unwrap();
        assert_eq!(pkgs, vec!["dplyr"]);
        assert!(p.input.is_none());
        p.start_install(&pkgs);
        assert!(p.installing.is_some());
        p.finish_install(true, "ok".into());
        assert!(p.installing.is_none());
        assert_eq!(p.last_result, Some(("ok".into(), true)));
    }

    #[test]
    fn install_code_uses_pak_with_fallback() {
        let code = install_code(
            &["dplyr".into(), "ggplot2".into()],
            Path::new("/tmp/install-marker.txt"),
        );
        assert!(code.contains("pak::pkg_install"));
        assert!(code.contains("utils::install.packages"));
        assert!(code.contains("cloud.r-project.org"));
        assert!(code.contains("c(\"dplyr\", \"ggplot2\")"));
        assert!(code.contains("\"/tmp/install-marker.txt\""));
        assert!(code.contains("writeLines(if (isTRUE(ok)) \"ok\" else \"fail\""));
    }

    #[test]
    fn install_outcome_maps_marker() {
        assert_eq!(install_outcome("ok\n", true).0, true);
        assert_eq!(install_outcome("fail", true).0, false);
        assert!(install_outcome("fail", true).1.contains("falló"));
        assert!(install_outcome("", true).1.contains("no terminó"));
        assert!(install_outcome("", false).1.contains("interrumpida"));
    }

    #[test]
    fn parses_colored_output() {
        let buf = "\x1b[0;38;5;157m@@PKG\t\x1b[0mx\t1.0\t0\n";
        let rows = parse_output(buf);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "x");
    }
}
