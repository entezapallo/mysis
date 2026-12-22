//! Consola de R: salida del kernel con ANSI, input editable e historial.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::core::{ansi::AnsiState, theme::Theme};

const MAX_LINES: usize = 5000;
const MAX_HISTORY: usize = 500;

pub struct ConsoleState {
    pub lines: Vec<Line<'static>>,
    pub input: String,
    /// Offset en bytes dentro de `input`.
    pub input_cursor: usize,
    pub history: Vec<String>,
    pub hist_idx: Option<usize>,
    pub busy: bool,
    pub input_request: Option<String>,
    pending: Vec<Span<'static>>,
    ansi_out: AnsiState,
    ansi_err: AnsiState,
}

impl Default for ConsoleState {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            input: String::new(),
            input_cursor: 0,
            history: Vec::new(),
            hist_idx: None,
            busy: false,
            input_request: None,
            pending: Vec::new(),
            ansi_out: AnsiState::new(),
            ansi_err: AnsiState::with_base(
                Style::default().fg(Color::LightRed),
            ),
        }
    }
}

impl ConsoleState {
    pub fn new() -> Self {
        Self::default()
    }

    fn cap(&mut self) {
        if self.lines.len() > MAX_LINES {
            let excess = self.lines.len() - MAX_LINES;
            self.lines.drain(0..excess);
        }
    }

    pub fn push_line(&mut self, line: Line<'static>) {
        self.lines.push(line);
        self.cap();
    }

    pub fn system(&mut self, msg: impl AsRef<str>) {
        self.push_line(Line::from(Span::styled(
            msg.as_ref().to_string(),
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
        )));
    }

    pub fn echo(&mut self, code: &str) {
        let style = Style::default()
            .fg(Color::LightGreen)
            .add_modifier(Modifier::BOLD);
        for (i, line) in code.lines().enumerate() {
            let prefix = if i == 0 { "> " } else { "+ " };
            self.push_line(Line::from(Span::styled(format!("{prefix}{line}"), style)));
        }
    }

    pub fn append_stream(&mut self, stderr: bool, text: &str) {
        let ansi = if stderr {
            &mut self.ansi_err
        } else {
            &mut self.ansi_out
        };
        ansi.feed(text, &mut self.pending, &mut self.lines);
        self.cap();
    }

    pub fn append_plain(&mut self, text: &str) {
        self.append_stream(false, text);
    }

    pub fn append_error(&mut self, ename: &str, evalue: &str, traceback: &[String]) {
        let style = Style::default()
            .fg(Color::LightRed)
            .add_modifier(Modifier::BOLD);
        self.push_line(Line::from(Span::styled(
            format!("Error: {ename}: {evalue}"),
            style,
        )));
        for line in traceback {
            self.append_stream(true, line);
            self.append_stream(true, "\n");
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.pending.clear();
    }

    pub fn insert_char(&mut self, c: char) {
        self.input.insert(self.input_cursor, c);
        self.input_cursor += c.len_utf8();
    }

    pub fn insert_str(&mut self, s: &str) {
        self.input.insert_str(self.input_cursor, s);
        self.input_cursor += s.len();
    }

    pub fn backspace(&mut self) {
        if let Some((idx, _)) = self.input[..self.input_cursor].char_indices().next_back() {
            self.input.remove(idx);
            self.input_cursor = idx;
        }
    }

    pub fn delete(&mut self) {
        if self.input_cursor < self.input.len() {
            self.input.remove(self.input_cursor);
        }
    }

    pub fn move_left(&mut self) {
        if let Some((idx, _)) = self.input[..self.input_cursor].char_indices().next_back() {
            self.input_cursor = idx;
        }
    }

    pub fn move_right(&mut self) {
        if let Some(c) = self.input[self.input_cursor..].chars().next() {
            self.input_cursor += c.len_utf8();
        }
    }

    pub fn home(&mut self) {
        self.input_cursor = 0;
    }

    pub fn end(&mut self) {
        self.input_cursor = self.input.len();
    }

    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let idx = match self.hist_idx {
            None => self.history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.hist_idx = Some(idx);
        self.input = self.history[idx].clone();
        self.end();
    }

    pub fn history_next(&mut self) {
        let Some(i) = self.hist_idx else { return };
        if i + 1 >= self.history.len() {
            self.hist_idx = None;
            self.input.clear();
        } else {
            self.hist_idx = Some(i + 1);
            self.input = self.history[i + 1].clone();
        }
        self.end();
    }

    /// Agrega al historial respetando el tope (como R).
    pub fn push_history(&mut self, code: String) {
        if code.trim().is_empty() {
            return;
        }
        self.history.push(code);
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(0..excess);
        }
        self.hist_idx = None;
    }

    pub fn take_input(&mut self) -> String {
        self.hist_idx = None;
        self.input_cursor = 0;
        std::mem::take(&mut self.input)
    }

    pub fn prompt(&self) -> &str {
        self.input_request.as_deref().unwrap_or("> ")
    }

    pub fn render(
        &self,
        f: &mut Frame,
        area: Rect,
        focused: bool,
        cursor: &mut Option<(u16, u16)>,
    ) {
        let mut all: Vec<Line<'static>> = self.lines.clone();
        if !self.pending.is_empty() {
            all.push(Line::from(self.pending.clone()));
        }
        let prompt = self.prompt().to_string();
        let mut input_spans = vec![Span::styled(
            prompt.clone(),
            Style::default()
                .fg(Theme::get().prompt.0)
                .add_modifier(Modifier::BOLD),
        )];
        input_spans.push(Span::raw(self.input.clone()));
        all.push(Line::from(input_spans));

        let height = area.height as usize;
        let total = all.len();
        let skip = total.saturating_sub(height.max(1));
        let visible: Vec<Line> = all.into_iter().skip(skip).collect();
        f.render_widget(Paragraph::new(visible), area);

        if focused {
            let row = (total.saturating_sub(1 + skip)) as u16;
            let col = prompt.chars().count() + self.input[..self.input_cursor].chars().count();
            let x = area.x + (col as u16).min(area.width.saturating_sub(1));
            let y = area.y + row.min(area.height.saturating_sub(1));
            *cursor = Some((x, y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_editing_and_history() {
        let mut c = ConsoleState::new();
        c.insert_str("abc");
        c.move_left();
        c.insert_char('X');
        assert_eq!(c.input, "abXc");
        c.backspace();
        assert_eq!(c.input, "abc");
        c.history.push("uno".into());
        c.history.push("dos".into());
        c.history_prev();
        assert_eq!(c.input, "dos");
        c.history_prev();
        assert_eq!(c.input, "uno");
        c.history_next();
        assert_eq!(c.input, "dos");
    }

    #[test]
    fn stream_lines_accumulate() {
        let mut c = ConsoleState::new();
        c.append_stream(false, "hola\n");
        assert_eq!(c.lines.len(), 1);
        c.append_stream(true, "err\n");
        assert_eq!(c.lines.len(), 2);
    }

    #[test]
    fn ansi_in_stream_is_parsed() {
        let mut c = ConsoleState::new();
        c.append_stream(false, "\x1b[31mrojo\x1b[0m\n");
        let span = &c.lines[0].spans[0];
        assert_eq!(span.style.fg, Some(Color::Red));
        assert_eq!(span.content, "rojo");
    }
}
