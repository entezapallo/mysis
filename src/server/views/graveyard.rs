//! Graveyard: drafts de cambios sin guardar, recuperables.
//!
//! Los drafts los escribe el autosave (y el cierre de un editor sucio); esta
//! vista los lista para reabrir o descartar.

use std::path::PathBuf;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::core::autosave::Draft;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraveEntry {
    pub path: PathBuf,
    pub lines: usize,
    pub bytes: usize,
}

#[derive(Default)]
pub struct GraveyardState {
    pub entries: Vec<GraveEntry>,
    pub selected: usize,
}

impl GraveyardState {
    pub fn load(&mut self, drafts: Vec<Draft>) {
        self.entries = drafts
            .into_iter()
            .map(|d| GraveEntry {
                path: PathBuf::from(d.path),
                lines: d.text.lines().count().max(1),
                bytes: d.text.len(),
            })
            .collect();
        self.entries.sort_by(|a, b| a.path.cmp(&b.path));
        if self.selected >= self.entries.len() {
            self.selected = self.entries.len().saturating_sub(1);
        }
    }

    pub fn select(&mut self, delta: i32) {
        if self.entries.is_empty() {
            return;
        }
        let n = self.entries.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    pub fn selected_entry(&self) -> Option<&GraveEntry> {
        self.entries.get(self.selected)
    }

    pub fn render(&self, f: &mut Frame, area: Rect) {
        let mut lines = vec![Line::from(vec![
            Span::styled(
                format!("{:<48}", "Archivo"),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:>6}  {:>6}", "líneas", "bytes"),
                Style::default().add_modifier(Modifier::BOLD),
            ),
        ])];
        if self.entries.is_empty() {
            lines.push(Line::from(Span::styled(
                "sin drafts (los archivos sucios aparecen acá al cerrarse)",
                Style::default().add_modifier(Modifier::DIM),
            )));
        }
        let height = area.height.saturating_sub(2) as usize;
        let start = if height == 0 || self.selected < height {
            0
        } else {
            self.selected + 1 - height
        };
        for (i, e) in self.entries.iter().enumerate().skip(start) {
            let style = if i == self.selected {
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{:<48}", truncate(&e.path.display().to_string(), 48)),
                    style,
                ),
                Span::styled(format!("{:>6}  {:>6}", e.lines, e.bytes), style),
            ]));
        }
        lines.push(Line::from(Span::styled(
            "j/k elegir · Enter reabre · x descarta · r recarga",
            Style::default().fg(Color::DarkGray),
        )));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(path: &str, text: &str) -> Draft {
        Draft {
            path: path.into(),
            base_mtime_ns: 0,
            base_size: 0,
            text: text.into(),
        }
    }

    #[test]
    fn loads_sorted_and_clamps_selection() {
        let mut g = GraveyardState::default();
        g.load(vec![draft("/b.R", "1\n2\n"), draft("/a.R", "x <- 1\n")]);
        assert_eq!(g.entries[0].path, PathBuf::from("/a.R"));
        assert_eq!(g.entries[1].lines, 2);
        g.selected = 10;
        g.load(vec![]);
        assert_eq!(g.selected, 0);
        assert!(g.selected_entry().is_none());
    }

    #[test]
    fn selection_wraps() {
        let mut g = GraveyardState::default();
        g.load(vec![draft("/a.R", "1"), draft("/b.R", "2")]);
        g.select(-1);
        assert_eq!(g.selected, 1);
        g.select(1);
        assert_eq!(g.selected, 0);
    }
}
