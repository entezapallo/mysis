//! Panel de diagnósticos del LSP: todos los archivos con errores/warnings.

use std::path::PathBuf;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::core::lsp::Diagnostic;

pub fn severity_style(severity: u8) -> (Color, &'static str) {
    match severity {
        1 => (Color::Red, "E"),
        2 => (Color::Yellow, "W"),
        3 => (Color::Cyan, "I"),
        _ => (Color::DarkGray, "H"),
    }
}

pub fn render(f: &mut Frame, area: Rect, items: &[(PathBuf, Diagnostic)], selected: usize) {
    let mut lines = vec![Line::from(vec![
        Span::styled("D", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
        Span::raw(format!("iagnósticos ({})", items.len())),
    ])];
    if items.is_empty() {
        lines.push(Line::from(Span::styled(
            "sin diagnósticos (el LSP publica al abrir o editar archivos)",
            Style::default().add_modifier(Modifier::DIM),
        )));
    }
    let height = area.height.saturating_sub(2) as usize;
    let start = if height == 0 || selected < height {
        0
    } else {
        selected + 1 - height
    };
    for (i, (path, d)) in items.iter().enumerate().skip(start) {
        let (color, tag) = severity_style(d.severity);
        let style = if i == selected {
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        lines.push(Line::from(vec![
            Span::styled(format!(" {tag} "), style.fg(color)),
            Span::styled(
                format!("{name}:{}:{} ", d.line + 1, d.start + 1),
                style.fg(Color::Cyan),
            ),
            Span::styled(one_line(&d.message), style),
        ]));
    }
    lines.push(Line::from(Span::styled(
        "j/k elegir · Enter abre en la posición · q cierra",
        Style::default().fg(Color::DarkGray),
    )));
    f.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), area);
}

fn one_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_mapping() {
        assert_eq!(severity_style(1).1, "E");
        assert_eq!(severity_style(2).1, "W");
        assert_eq!(severity_style(9).1, "H");
    }

    #[test]
    fn messages_are_flattened() {
        assert_eq!(one_line("a\n\n  b\n"), "a b");
    }
}
