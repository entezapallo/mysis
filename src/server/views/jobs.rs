//! Vista Jobs: lista de procesos R en background y salida del seleccionado.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::core::jobs::{Job, JobStatus};

#[derive(Default)]
pub struct JobsState {
    pub selected: usize,
    pub scroll: usize,
}

impl JobsState {
    pub fn clamp(&mut self, len: usize) {
        self.selected = self.selected.min(len.saturating_sub(1));
    }

    pub fn select(&mut self, delta: i32, len: usize) {
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = ((self.selected as i32 + delta).clamp(0, len as i32 - 1)) as usize;
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, jobs: &[Job]) {
        self.clamp(jobs.len());
        let rows = Layout::vertical([Constraint::Length(6), Constraint::Min(1)]).split(area);

        let mut lines: Vec<Line> = Vec::new();
        if jobs.is_empty() {
            lines.push(Line::from(Span::styled(
                " sin jobs · J sobre un .R en Files lanza uno",
                Style::default().add_modifier(Modifier::DIM),
            )));
        }
        for (i, job) in jobs.iter().enumerate() {
            let style = if i == self.selected {
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let (icon, color) = match job.status {
                JobStatus::Running => ("●", Color::Yellow),
                JobStatus::Exited(0) => ("✔", Color::Green),
                JobStatus::Exited(_) => ("✘", Color::Red),
                JobStatus::Killed => ("■", Color::DarkGray),
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {icon} "), Style::default().fg(color)),
                Span::styled(
                    format!("{:<4} {:<22} {:<10}", job.id, truncate(&job.name, 22), job.status.label()),
                    style,
                ),
                Span::styled(
                    format!(" {} líneas", job.lines.len()),
                    Style::default().add_modifier(Modifier::DIM),
                ),
            ]));
        }
        f.render_widget(Paragraph::new(lines), rows[0]);

        let mut out: Vec<Line> = Vec::new();
        if let Some(job) = jobs.get(self.selected) {
            out.push(Line::from(Span::styled(
                format!(
                    " {} · {} {} ",
                    job.script.display(),
                    job.status.label(),
                    if job.dropped > 0 {
                        format!("· {} líneas descartadas", job.dropped)
                    } else {
                        String::new()
                    }
                ),
                Style::default().add_modifier(Modifier::BOLD),
            )));
            let height = rows[1].height.saturating_sub(1) as usize;
            let total = job.lines.len();
            // `scroll` = líneas hacia arriba desde el final (0 sigue la cola).
            let max_scroll = total.saturating_sub(height);
            self.scroll = self.scroll.min(max_scroll);
            let start = max_scroll - self.scroll;
            for line in job.lines.iter().skip(start).take(height) {
                out.push(Line::from(line.clone()));
            }
        } else {
            out.push(Line::from(Span::styled(
                " sin salida",
                Style::default().add_modifier(Modifier::DIM),
            )));
        }
        f.render_widget(Paragraph::new(out).wrap(ratatui::widgets::Wrap { trim: false }), rows[1]);
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}
