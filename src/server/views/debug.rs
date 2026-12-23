//! Panel de debug: frames del stack y variables del frame seleccionado.

use std::path::PathBuf;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::core::dap::{StackFrame, Variable};

#[derive(Default)]
pub struct DebugState {
    pub stopped: bool,
    pub reason: String,
    pub thread_id: i64,
    pub frames: Vec<StackFrame>,
    pub selected: usize,
    pub variables: Vec<Variable>,
    /// Ubicación actual para el gutter del editor (path, línea 1-based).
    pub current: Option<(PathBuf, usize)>,
}

impl DebugState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn frame(&self) -> Option<&StackFrame> {
        self.frames.get(self.selected)
    }

    pub fn select(&mut self, delta: i32) {
        if self.frames.is_empty() {
            self.selected = 0;
            return;
        }
        let n = self.frames.len() as i32;
        self.selected = ((self.selected as i32 + delta).clamp(0, n - 1)) as usize;
    }

    pub fn render(&self, f: &mut Frame, area: Rect) {
        let rows = Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)]).split(area);

        let mut lines: Vec<Line> = Vec::new();
        if !self.stopped {
            lines.push(Line::from(Span::styled(
                match self.frames.is_empty() {
                    true => "sin sesión de debug activa",
                    false => "continuando…",
                },
                Style::default().add_modifier(Modifier::DIM),
            )));
        } else {
            lines.push(Line::from(vec![
                Span::styled(
                    format!(" detenido: {} ", self.reason),
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" j/k frame · Enter abrir · n/s/o/c · Q terminar"),
            ]));
            for (i, frame) in self.frames.iter().enumerate() {
                let style = if i == self.selected {
                    Style::default()
                        .bg(Color::Blue)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let loc = frame
                    .path
                    .as_ref()
                    .map(|p| {
                        format!(
                            "{}:{}",
                            p.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
                            frame.line
                        )
                    })
                    .unwrap_or_default();
                lines.push(Line::from(Span::styled(
                    format!(" {} {:<30} {}", if i == 0 { "▶" } else { " " }, frame.name, loc),
                    style,
                )));
            }
        }
        f.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), rows[0]);

        let mut vars: Vec<Line> = Vec::new();
        vars.push(Line::from(Span::styled(
            format!(" Locals ({}) ", self.variables.len()),
            Style::default().add_modifier(Modifier::BOLD),
        )));
        if self.variables.is_empty() && self.stopped {
            vars.push(Line::from(Span::styled(
                " (sin variables o cargando…)",
                Style::default().add_modifier(Modifier::DIM),
            )));
        }
        for v in &self.variables {
            vars.push(Line::from(vec![
                Span::styled(format!(" {} ", v.name), Style::default().fg(Color::Cyan)),
                Span::raw("= "),
                Span::raw(truncate(&v.value, 80)),
                if v.kind.is_empty() {
                    Span::raw("")
                } else {
                    Span::styled(format!(" : {}", v.kind), Style::default().fg(Color::DarkGray))
                },
            ]));
        }
        f.render_widget(Paragraph::new(vars).wrap(ratatui::widgets::Wrap { trim: false }), rows[1]);
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}
