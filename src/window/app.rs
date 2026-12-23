//! Frontend gráfico del modo `--window`: dibuja la pantalla del terminal
//! embebido y traduce teclado/ratón a bytes para la TUI que corre dentro.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, Event, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Vec2,
};
use tui_term::vt100::{Cell, Color as VtColor, Screen};

use super::term::TerminalHost;

pub struct WindowApp {
    term: TerminalHost,
    font: FontId,
    cell: Vec2,
    last_size: (u16, u16),
    left_down: bool,
    right_down: bool,
    middle_down: bool,
    last_cell: Option<(u16, u16)>,
    /// Ligaduras de Fira Code (por defecto sí; `MYSIS_WINDOW_LIGATURES=0` las apaga).
    ligatures: bool,
    /// Tamaño de fuente de `config.toml`, para `Ctrl+0`.
    base_font_size: f32,
}

impl WindowApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Fira Code embebida (OFL) como monoespaciada de la ventana.
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "fira-code".into(),
            Arc::new(egui::FontData::from_static(include_bytes!(
                "../../assets/fonts/FiraCode-Regular.ttf"
            ))),
        );
        fonts.font_data.insert(
            "fira-code-bold".into(),
            Arc::new(egui::FontData::from_static(include_bytes!(
                "../../assets/fonts/FiraCode-Bold.ttf"
            ))),
        );
        if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
            family.insert(0, "fira-code".into());
        }
        cc.egui_ctx.set_fonts(fonts);

        let cfg = crate::core::config::Config::get();
        // El zoom lo maneja el host (Ctrl+plus/minus/0), no egui.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let base_font_size = cfg.window.font_size.max(6.0);
        let font = FontId::monospace(base_font_size);

        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mysis"));
        let envs: Vec<(String, String)> = std::env::vars()
            .chain([("MYSIS_WINDOW".to_string(), "1".to_string())])
            .collect();
        // Ventana abierta por `:ws new`: arranca en ese workspace.
        let mut args: Vec<String> = Vec::new();
        if let Ok(ws) = std::env::var("MYSIS_START_WS") {
            args.push("-w".into());
            args.push(ws);
        }
        let rows = 36;
        let cols = 120;
        let term = TerminalHost::spawn(&exe, &cwd, &envs, &args, rows, cols, 0, 0)
            .expect("no pude lanzar la TUI dentro de la ventana");

        Self {
            term,
            font,
            // Se mide en el primer frame: egui no tiene fuentes antes de run().
            cell: Vec2::ZERO,
            last_size: (rows, cols),
            left_down: false,
            right_down: false,
            middle_down: false,
            last_cell: None,
            // El env sigue ganando sobre config.toml.
            ligatures: std::env::var("MYSIS_WINDOW_LIGATURES")
                .map(|v| v != "0")
                .unwrap_or(cfg.window.ligatures),
            base_font_size,
        }
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        // Estado de modificadores en orden de eventos (egui no lo adjunta a Text).
        let mut mods = ctx.input(|i| i.modifiers);
        for ev in events {
            match ev {
                Event::Text(t) => {
                    // Con Ctrl/Alt la tecla se codifica como secuencia, no como texto.
                    if !mods.ctrl && !mods.alt {
                        self.term.write(t.as_bytes());
                    }
                }
                Event::Paste(t) => {
                    self.term.write(b"\x1b[200~");
                    self.term.write(t.as_bytes());
                    self.term.write(b"\x1b[201~");
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    mods = modifiers;
                    if modifiers.ctrl {
                        match key {
                            Key::Plus | Key::Equals => {
                                self.zoom(1.0);
                                continue;
                            }
                            Key::Minus => {
                                self.zoom(-1.0);
                                continue;
                            }
                            Key::Num0 => {
                                self.zoom(0.0);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if let Some(bytes) = encode_key(key, modifiers) {
                        self.term.write(&bytes);
                    }
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    let (code, down) = match button {
                        PointerButton::Primary => (0, &mut self.left_down),
                        PointerButton::Secondary => (2, &mut self.right_down),
                        PointerButton::Middle => (1, &mut self.middle_down),
                        _ => (3, &mut self.middle_down),
                    };
                    *down = pressed;
                    if let Some((x, y)) = self.cell_at(pos) {
                        self.term.write(&mouse_seq(code, x, y, pressed));
                    }
                }
                Event::PointerMoved(pos) => {
                    let Some((x, y)) = self.cell_at(pos) else {
                        continue;
                    };
                    let drag = if self.left_down {
                        Some(0 + 32)
                    } else if self.middle_down {
                        Some(1 + 32)
                    } else if self.right_down {
                        Some(2 + 32)
                    } else {
                        None
                    };
                    if let Some(code) = drag {
                        if self.last_cell != Some((x, y)) {
                            self.term.write(&mouse_seq(code, x, y, true));
                        }
                    }
                    self.last_cell = Some((x, y));
                }
                Event::MouseWheel { delta, .. } => {
                    let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) else {
                        continue;
                    };
                    let Some((x, y)) = self.cell_at(pos) else {
                        continue;
                    };
                    if delta.y > 0.0 {
                        self.term.write(&mouse_seq(64, x, y, true));
                    } else if delta.y < 0.0 {
                        self.term.write(&mouse_seq(65, x, y, true));
                    } else if delta.x > 0.0 {
                        self.term.write(&mouse_seq(67, x, y, true));
                    } else if delta.x < 0.0 {
                        self.term.write(&mouse_seq(66, x, y, true));
                    }
                }
                _ => {}
            }
        }
    }

    /// `delta` en puntos; `0.0` vuelve al tamaño de config.
    fn zoom(&mut self, delta: f32) {
        let size = zoomed(self.font.size, delta, self.base_font_size);
        if (size - self.font.size).abs() > f32::EPSILON {
            self.font = FontId::monospace(size);
            // Se remedirá en el próximo frame y el PTY se re-resiza.
            self.cell = Vec2::ZERO;
        }
    }

    fn cell_at(&self, pos: Pos2) -> Option<(u16, u16)> {
        if pos.x < 0.0 || pos.y < 0.0 {
            return None;
        }
        let x = (pos.x / self.cell.x).floor() as u16 + 1;
        let y = (pos.y / self.cell.y).floor() as u16 + 1;
        Some((x, y))
    }

    fn paint(&self, painter: &egui::Painter, rect: Rect) {
        painter.rect_filled(rect, 0.0, Color32::BLACK);
        self.term.screen(|screen| {
            let (rows, cols) = screen.size();
            let cell = self.cell;
            for row in 0..rows {
                // Fondos por runs de estilo.
                let mut bg_run: Option<(u16, CellStyle)> = None;
                for col in 0..=cols {
                    let style = if col < cols {
                        screen.cell(row, col).map(CellStyle::from)
                    } else {
                        None
                    };
                    let same = match (&bg_run, style) {
                        (Some((_, s)), Some(st)) => *s == st,
                        (None, None) => true,
                        _ => false,
                    };
                    if !same {
                        if let Some((start, st)) = bg_run.take() {
                            if st.bg != Color32::BLACK {
                                let x = start as f32 * cell.x;
                                let y = row as f32 * cell.y;
                                let w = (col - start) as f32 * cell.x;
                                painter.rect_filled(
                                    Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, cell.y)),
                                    0.0,
                                    st.bg,
                                );
                            }
                        }
                        if let Some(st) = style {
                            bg_run = Some((col, st));
                        }
                    }
                }

                if self.ligatures {
                    // Run completo: Fira Code aplica sus ligaduras.
                    let mut run: Option<(u16, CellStyle, String)> = None;
                    for col in 0..=cols {
                        let cell_data = if col < cols { screen.cell(row, col) } else { None };
                        let style = cell_data.map(CellStyle::from);
                        let same = match (&run, style) {
                            (Some((_, s, _)), Some(st)) => *s == st,
                            (None, None) => true,
                            _ => false,
                        };
                        if !same {
                            if let Some((start, st, text)) = run.take() {
                                paint_text(painter, &self.font, cell, row, start, &text, st);
                            }
                            if let Some(st) = style {
                                run = Some((col, st, String::new()));
                            }
                        }
                        if let Some((_, _, text)) = &mut run {
                            if let Some(c) = cell_data {
                                text.push_str(&c.contents());
                            }
                        }
                    }
                } else {
                    // Glifo por celda: una celda por carácter, sin ligaduras.
                    for col in 0..cols {
                        let Some(cell_data) = screen.cell(row, col) else {
                            continue;
                        };
                        let text = cell_data.contents();
                        if text.is_empty() || text == " " {
                            continue;
                        }
                        let style = CellStyle::from(cell_data);
                        paint_text(painter, &self.font, cell, row, col, &text, style);
                    }
                }
            }

            // Cursor.
            if !screen.hide_cursor() {
                let (crow, ccol) = screen.cursor_position();
                let x = rect.left() + ccol as f32 * cell.x;
                let y = rect.top() + crow as f32 * cell.y;
                let cursor =
                    Rect::from_min_size(Pos2::new(x, y), Vec2::new(cell.x, cell.y));
                painter.rect_stroke(
                    cursor,
                    0.0,
                    egui::Stroke::new(1.0_f32, Color32::from_rgb(220, 220, 220)),
                    egui::StrokeKind::Inside,
                );
            }
        });
    }
}

fn paint_text(
    painter: &egui::Painter,
    font: &FontId,
    cell: Vec2,
    row: u16,
    col: u16,
    text: &str,
    style: CellStyle,
) {
    let pos = Pos2::new(col as f32 * cell.x, row as f32 * cell.y);
    painter.text(pos, Align2::LEFT_TOP, text, font.clone(), style.fg);
    if style.underline {
        let width = text.chars().count() as f32 * cell.x;
        painter.line_segment(
            [
                Pos2::new(pos.x, pos.y + cell.y - 1.0),
                Pos2::new(pos.x + width, pos.y + cell.y - 1.0),
            ],
            egui::Stroke::new(1.0_f32, style.fg),
        );
    }
}

impl eframe::App for WindowApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_input(ctx);
        if let Some(text) = self.term.take_clipboard() {
            ctx.copy_text(text);
        }
        if self.cell.x <= 1.0 {
            let font = self.font.clone();
            let (w, h) = ctx.fonts(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
            self.cell = Vec2::new(w.max(1.0), h.max(1.0));
        }
        let avail = ctx.available_rect();
        let rows = ((avail.height() / self.cell.y).floor() as u16).max(8);
        let cols = ((avail.width() / self.cell.x).floor() as u16).max(20);
        // Tamaño real en píxeles: celdas × métrica de celda × densidad.
        let ppp = ctx.pixels_per_point();
        let pixel_w = (cols as f32 * self.cell.x * ppp).min(u16::MAX as f32) as u16;
        let pixel_h = (rows as f32 * self.cell.y * ppp).min(u16::MAX as f32) as u16;
        if (rows, cols) != self.last_size {
            self.term.resize(rows, cols, pixel_w, pixel_h);
            self.last_size = (rows, cols);
        } else {
            self.term.resize(rows, cols, pixel_w, pixel_h);
        }

        if self.term.exited() {
            // `:q!` cerró la TUI: la ventana se cierra con ella.
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::BLACK))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let painter = ui.painter();
                self.paint(painter, rect);
            });

        // Sigue leyendo la salida del PTY aunque no haya input.
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CellStyle {
    fg: Color32,
    bg: Color32,
    bold: bool,
    underline: bool,
}

impl From<&Cell> for CellStyle {
    fn from(cell: &Cell) -> Self {
        let mut fg = vt_color(cell.fgcolor(), Color32::from_rgb(200, 200, 200));
        let mut bg = vt_color(cell.bgcolor(), Color32::from_rgb(16, 16, 20));
        if cell.inverse() {
            std::mem::swap(&mut fg, &mut bg);
        }
        if cell.bold() && fg != bg {
            fg = brighten(fg);
        }
        Self {
            fg,
            bg,
            bold: cell.bold(),
            underline: cell.underline(),
        }
    }
}



fn brighten(c: Color32) -> Color32 {
    Color32::from_rgb(
        c.r().saturating_add(40),
        c.g().saturating_add(40),
        c.b().saturating_add(40),
    )
}

fn vt_color(c: VtColor, default: Color32) -> Color32 {
    match c {
        VtColor::Default => default,
        VtColor::Idx(i) => ansi(i),
        VtColor::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

fn ansi(i: u8) -> Color32 {
    const PALETTE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 49, 49),
        (13, 188, 121),
        (229, 229, 16),
        (36, 114, 200),
        (188, 63, 188),
        (17, 168, 205),
        (229, 229, 229),
        (102, 102, 102),
        (241, 76, 76),
        (35, 209, 139),
        (245, 245, 67),
        (59, 142, 234),
        (214, 112, 214),
        (41, 184, 219),
        (255, 255, 255),
    ];
    if i < 16 {
        let (r, g, b) = PALETTE[i as usize];
        return Color32::from_rgb(r, g, b);
    }
    if i < 232 {
        let n = i - 16;
        let steps = [0u8, 95, 135, 175, 215, 255];
        let r = steps[(n / 36) as usize];
        let g = steps[((n % 36) / 6) as usize];
        let b = steps[(n % 6) as usize];
        return Color32::from_rgb(r, g, b);
    }
    let v = 8 + (i - 232) * 10;
    Color32::from_rgb(v, v, v)
}

/// Nuevo tamaño de fuente con clamp; `delta == 0` vuelve a `base`.
fn zoomed(current: f32, delta: f32, base: f32) -> f32 {
    if delta == 0.0 {
        base.clamp(6.0, 48.0)
    } else {
        (current + delta).clamp(6.0, 48.0)
    }
}

fn mouse_seq(button: u8, x: u16, y: u16, press: bool) -> Vec<u8> {
    format!(
        "\x1b[<{button};{x};{y}{}",
        if press { 'M' } else { 'm' }
    )
    .into_bytes()
}

/// Codifica una tecla especial (o con Ctrl/Alt) como secuencia de terminal.
fn encode_key(key: Key, mods: Modifiers) -> Option<Vec<u8>> {
    if matches!(key, Key::Enter | Key::Tab | Key::Backspace | Key::Escape)
        && !mods.ctrl
        && !mods.alt
        && !mods.shift
    {
        let b = match key {
            Key::Enter => b'\r',
            Key::Tab => b'\t',
            Key::Backspace => 0x7f,
            _ => 0x1b,
        };
        return Some(vec![b]);
    }
    if let Some(letter) = key_letter(key) {
        if mods.ctrl {
            return Some(vec![ctrl_byte(letter)]);
        }
        if mods.alt {
            let mut out = vec![0x1b];
            out.extend_from_slice(letter.to_string().as_bytes());
            return Some(out);
        }
        // El texto normal llega por Event::Text.
        return None;
    }
    let param = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    let has_mods = mods.ctrl || mods.alt || mods.shift;
    let mut out = Vec::new();
    match key {
        Key::Enter => out.extend_from_slice(b"\r"),
        Key::Tab if mods.shift => out.extend_from_slice(b"\x1b[Z"),
        Key::Tab => out.extend_from_slice(b"\t"),
        Key::Backspace => out.extend_from_slice(&[0x7f]),
        Key::Escape => out.extend_from_slice(&[0x1b]),
        Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight => {
            let c = match key {
                Key::ArrowUp => 'A',
                Key::ArrowDown => 'B',
                Key::ArrowRight => 'C',
                _ => 'D',
            };
            if has_mods {
                out.extend_from_slice(format!("\x1b[1;{param}{c}").as_bytes());
            } else {
                out.extend_from_slice(format!("\x1b[{c}").as_bytes());
            }
        }
        Key::Home | Key::End | Key::Insert | Key::Delete | Key::PageUp | Key::PageDown => {
            let n = match key {
                Key::Home => 1,
                Key::Insert => 2,
                Key::Delete => 3,
                Key::PageUp => 5,
                Key::PageDown => 6,
                _ => 8,
            };
            if has_mods && n != 1 && n != 8 {
                out.extend_from_slice(format!("\x1b[{n};{param}~").as_bytes());
            } else if has_mods {
                let c = if n == 1 { 'H' } else { 'F' };
                out.extend_from_slice(format!("\x1b[1;{param}{c}").as_bytes());
            } else if n == 1 {
                out.extend_from_slice(b"\x1b[H");
            } else if n == 8 {
                out.extend_from_slice(b"\x1b[F");
            } else {
                out.extend_from_slice(format!("\x1b[{n}~").as_bytes());
            }
        }
        Key::F1 | Key::F2 | Key::F3 | Key::F4 => {
            let c = match key {
                Key::F1 => 'P',
                Key::F2 => 'Q',
                Key::F3 => 'R',
                _ => 'S',
            };
            if has_mods {
                out.extend_from_slice(format!("\x1b[1;{param}{c}").as_bytes());
            } else {
                out.extend_from_slice(format!("\x1bO{c}").as_bytes());
            }
        }
        Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 | Key::F11 | Key::F12 => {
            let n = match key {
                Key::F5 => 15,
                Key::F6 => 17,
                Key::F7 => 18,
                Key::F8 => 19,
                Key::F9 => 20,
                Key::F10 => 21,
                Key::F11 => 23,
                _ => 24,
            };
            if has_mods {
                out.extend_from_slice(format!("\x1b[{n};{param}~").as_bytes());
            } else {
                out.extend_from_slice(format!("\x1b[{n}~").as_bytes());
            }
        }
        _ => return None,
    }
    Some(out)
}

fn key_letter(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::A => "a", Key::B => "b", Key::C => "c", Key::D => "d", Key::E => "e",
        Key::F => "f", Key::G => "g", Key::H => "h", Key::I => "i", Key::J => "j",
        Key::K => "k", Key::L => "l", Key::M => "m", Key::N => "n", Key::O => "o",
        Key::P => "p", Key::Q => "q", Key::R => "r", Key::S => "s", Key::T => "t",
        Key::U => "u", Key::V => "v", Key::W => "w", Key::X => "x", Key::Y => "y",
        Key::Z => "z", Key::Space => " ",
        _ => return None,
    })
}

fn ctrl_byte(c: &str) -> u8 {
    let ch = c.chars().next().unwrap_or(' ');
    match ch {
        'a'..='z' => ch as u8 - b'a' + 1,
        'A'..='Z' => ch as u8 - b'A' + 1,
        '@' | ' ' => 0,
        '[' => 0x1b,
        '\\' => 0x1c,
        ']' => 0x1d,
        '^' => 0x1e,
        '_' => 0x1f,
        _ => ch as u8,
    }
}

#[allow(dead_code)]
fn screen_text(screen: &Screen) -> String {
    screen.contents()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_clamps_and_resets() {
        assert_eq!(zoomed(15.0, 1.0, 15.0), 16.0);
        assert_eq!(zoomed(6.0, -1.0, 15.0), 6.0);
        assert_eq!(zoomed(48.0, 1.0, 15.0), 48.0);
        assert_eq!(zoomed(20.0, 0.0, 15.0), 15.0);
    }
}
