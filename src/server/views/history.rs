//! History: historial de comandos de la consola, navegable.
//!
//! El estado real vive en `ConsoleState.history` (persistido en `session.toml`);
//! esta vista solo guarda la selección y dibuja el listado.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

#[derive(Default)]
pub struct HistoryState {
    pub selected: usize,
}

impl HistoryState {
    pub fn select(&mut self, delta: i32, len: usize) {
        if len == 0 {
            return;
        }
        let n = len as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    pub fn clamp(&mut self, len: usize) {
        if self.selected >= len {
            self.selected = len.saturating_sub(1);
        }
    }

    pub fn render(&self, f: &mut Frame, area: Rect, history: &[String]) {
        let mut lines = Vec::new();
        if history.is_empty() {
            lines.push(Line::from(Span::styled(
                "historial vacío",
                Style::default().add_modifier(Modifier::DIM),
            )));
        }
        let height = area.height as usize;
        let start = if self.selected >= height {
            self.selected + 1 - height
        } else {
            0
        };
        for (i, entry) in history.iter().enumerate().skip(start) {
            let style = if i == self.selected {
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(Span::styled(
                format!("{:>4}  {}", i + 1, entry.replace('\n', " ⏎ ")),
                style,
            )));
        }
        f.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_wraps_and_clamps() {
        let mut h = HistoryState::default();
        h.select(-1, 3);
        assert_eq!(h.selected, 2);
        h.select(1, 3);
        assert_eq!(h.selected, 0);
        h.selected = 9;
        h.clamp(3);
        assert_eq!(h.selected, 2);
        h.clamp(0);
        assert_eq!(h.selected, 0);
    }
}
