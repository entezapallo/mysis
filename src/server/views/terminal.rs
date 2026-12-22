//! Terminal embebida: PTY del shell + parser vt100 + render con tui-term.

use std::{path::PathBuf, sync::mpsc};

use ratatui::{
    Frame,
    layout::Rect,
    widgets::Paragraph,
};
use tui_term::widget::PseudoTerminal;

use crate::core::pty::{PtyEvent, PtyHandle};

pub struct TerminalState {
    pub cwd: PathBuf,
    pub handle: Option<PtyHandle>,
    pub rx: Option<mpsc::Receiver<PtyEvent>>,
    pub error: Option<String>,
    pub exited: bool,
    scroll: usize,
    last_size: (u16, u16),
}

impl TerminalState {
    pub fn new(cwd: PathBuf) -> Self {
        Self {
            cwd,
            handle: None,
            rx: None,
            error: None,
            exited: false,
            scroll: 0,
            last_size: (0, 0),
        }
    }

    pub fn title(&self) -> String {
        if self.exited {
            "Terminal (exit)".into()
        } else {
            "Terminal".into()
        }
    }

    pub fn ensure_started(&mut self, rows: u16, cols: u16) {
        if self.handle.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        match PtyHandle::spawn(&self.cwd, rows, cols, tx) {
            Ok(h) => {
                self.rx = Some(rx);
                self.handle = Some(h);
                self.last_size = (rows, cols);
            }
            Err(e) => self.error = Some(format!("pty: {e}")),
        }
    }

    pub fn started(&self) -> bool {
        self.handle.is_some()
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if self.handle.is_none() {
            // Input puede llegar antes del primer render del pane.
            self.ensure_started(24, 80);
        }
        if let Some(h) = &mut self.handle {
            let _ = h.write(bytes);
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        if self.last_size == (rows, cols) {
            return;
        }
        if let Some(h) = &mut self.handle {
            h.resize(rows, cols);
        }
        self.last_size = (rows, cols);
    }

    /// Procesa bytes pendientes del PTY. True si cambió algo.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(PtyEvent::Data(bytes)) => {
                        if let Some(h) = &mut self.handle {
                            h.parser.process(&bytes);
                            changed = true;
                        }
                    }
                    Ok(PtyEvent::Exit) => {
                        self.exited = true;
                        changed = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        changed
    }

    pub fn scroll(&mut self, delta: i32) {
        let Some(h) = &mut self.handle else { return };
        self.scroll = (self.scroll as i32 + delta).max(0) as usize;
        h.parser.screen_mut().set_scrollback(self.scroll);
        self.scroll = h.parser.screen().scrollback();
    }

    pub fn scroll_to(&mut self, pos: ScrollPos) {
        let Some(h) = &mut self.handle else { return };
        let target = match pos {
            ScrollPos::Top => usize::MAX / 2,
            ScrollPos::Bottom => 0,
        };
        h.parser.screen_mut().set_scrollback(target);
        self.scroll = h.parser.screen().scrollback();
    }

    pub fn render(
        &mut self,
        f: &mut Frame,
        area: Rect,
        focused: bool,
        cursor: &mut Option<(u16, u16)>,
    ) {
        match &self.handle {
            Some(h) => {
                f.render_widget(PseudoTerminal::new(h.parser.screen()), area);
                if focused && !self.exited {
                    let (row, col) = h.parser.screen().cursor_position();
                    *cursor = Some((
                        area.x + col.min(area.width.saturating_sub(1)),
                        area.y + row.min(area.height.saturating_sub(1)),
                    ));
                }
            }
            None => {
                let msg = self
                    .error
                    .clone()
                    .unwrap_or_else(|| "terminal no iniciada · presioná i".into());
                f.render_widget(Paragraph::new(msg), area);
            }
        }
    }

    pub fn kill(&mut self) {
        if let Some(h) = &mut self.handle {
            h.kill();
        }
    }
}

#[derive(Clone, Copy)]
pub enum ScrollPos {
    Top,
    Bottom,
}
