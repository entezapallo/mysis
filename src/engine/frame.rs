//! Conversión entre celdas ratatui y el wire, diff de frames y aplicación de
//! parches en el cliente.

use ratatui::{
    buffer::Buffer,
    style::{Color as TColor, Modifier as TModifier, Style as TStyle},
};

use crate::server::protocol::{CellPatch, Color, FramePatch, Run, Style};

pub fn color_to_wire(color: TColor) -> Color {
    match color {
        TColor::Reset => Color::Reset,
        TColor::Black => Color::Black,
        TColor::Red => Color::Red,
        TColor::Green => Color::Green,
        TColor::Yellow => Color::Yellow,
        TColor::Blue => Color::Blue,
        TColor::Magenta => Color::Magenta,
        TColor::Cyan => Color::Cyan,
        TColor::Gray => Color::Gray,
        TColor::DarkGray => Color::DarkGray,
        TColor::LightRed => Color::LightRed,
        TColor::LightGreen => Color::LightGreen,
        TColor::LightYellow => Color::LightYellow,
        TColor::LightBlue => Color::LightBlue,
        TColor::LightMagenta => Color::LightMagenta,
        TColor::LightCyan => Color::LightCyan,
        TColor::White => Color::White,
        TColor::Indexed(i) => Color::Indexed(i),
        TColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

pub fn color_from_wire(color: Color) -> TColor {
    match color {
        Color::Reset => TColor::Reset,
        Color::Black => TColor::Black,
        Color::Red => TColor::Red,
        Color::Green => TColor::Green,
        Color::Yellow => TColor::Yellow,
        Color::Blue => TColor::Blue,
        Color::Magenta => TColor::Magenta,
        Color::Cyan => TColor::Cyan,
        Color::Gray => TColor::Gray,
        Color::DarkGray => TColor::DarkGray,
        Color::LightRed => TColor::LightRed,
        Color::LightGreen => TColor::LightGreen,
        Color::LightYellow => TColor::LightYellow,
        Color::LightBlue => TColor::LightBlue,
        Color::LightMagenta => TColor::LightMagenta,
        Color::LightCyan => TColor::LightCyan,
        Color::White => TColor::White,
        Color::Indexed(i) => TColor::Indexed(i),
        Color::Rgb(r, g, b) => TColor::Rgb(r, g, b),
    }
}

pub fn modifier_to_wire(m: TModifier) -> (bool, bool, bool, bool, bool) {
    (
        m.contains(TModifier::BOLD),
        m.contains(TModifier::ITALIC),
        m.contains(TModifier::UNDERLINED),
        m.contains(TModifier::REVERSED),
        m.contains(TModifier::DIM),
    )
}

pub fn modifier_from_wire(style: Style) -> TModifier {
    let mut m = TModifier::empty();
    if style.bold {
        m |= TModifier::BOLD;
    }
    if style.italic {
        m |= TModifier::ITALIC;
    }
    if style.underline {
        m |= TModifier::UNDERLINED;
    }
    if style.reversed {
        m |= TModifier::REVERSED;
    }
    if style.dim {
        m |= TModifier::DIM;
    }
    m
}

pub fn style_from_wire(style: Style) -> TStyle {
    TStyle::default()
        .fg(color_from_wire(style.fg))
        .bg(color_from_wire(style.bg))
        .add_modifier(modifier_from_wire(style))
}

pub fn cell_to_patch(cell: &ratatui::buffer::Cell) -> CellPatch {
    let (bold, italic, underline, reversed, dim) = modifier_to_wire(cell.modifier);
    CellPatch {
        symbol: cell.symbol().to_string(),
        style: Style {
            fg: color_to_wire(cell.fg),
            bg: color_to_wire(cell.bg),
            bold,
            italic,
            underline,
            reversed,
            dim,
        },
    }
}

pub fn full_runs(buf: &Buffer) -> Vec<Run> {
    let area = buf.area;
    (0..area.height)
        .map(|y| Run {
            x: 0,
            y,
            cells: (0..area.width).map(|x| cell_to_patch(&buf[(x, y)])).collect(),
        })
        .collect()
}

pub fn diff_buffers(old: &Buffer, new: &Buffer) -> Vec<Run> {
    if old.area != new.area {
        return full_runs(new);
    }
    let area = new.area;
    let mut runs = Vec::new();
    for y in 0..area.height {
        let mut x = 0;
        while x < area.width {
            if old[(x, y)] == new[(x, y)] {
                x += 1;
                continue;
            }
            let start = x;
            let mut cells = Vec::new();
            while x < area.width && old[(x, y)] != new[(x, y)] {
                cells.push(cell_to_patch(&new[(x, y)]));
                x += 1;
            }
            runs.push(Run { x: start, y, cells });
        }
    }
    runs
}

pub fn apply_patch(buf: &mut Buffer, patch: &FramePatch) {
    let area = ratatui::layout::Rect::new(0, 0, patch.width, patch.height);
    if buf.area != area {
        *buf = Buffer::empty(area);
    }
    for run in &patch.runs {
        for (i, cell) in run.cells.iter().enumerate() {
            let x = run.x + i as u16;
            if x < patch.width && run.y < patch.height {
                let mut cell_out = ratatui::buffer::Cell::default();
                cell_out
                    .set_symbol(cell.symbol.as_str())
                    .set_style(style_from_wire(cell.style));
                buf[(x, run.y)] = cell_out;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    #[test]
    fn diff_empty_for_equal_buffers() {
        let a = Buffer::empty(Rect::new(0, 0, 10, 3));
        let b = a.clone();
        assert!(diff_buffers(&a, &b).is_empty());
    }

    #[test]
    fn diff_groups_consecutive_cells() {
        let old = Buffer::empty(Rect::new(0, 0, 10, 3));
        let mut new = old.clone();
        new[(2, 1)].set_symbol("a");
        new[(3, 1)].set_symbol("b");
        new[(7, 1)].set_symbol("c");
        let runs = diff_buffers(&old, &new);
        assert_eq!(runs.len(), 2);
        assert_eq!((runs[0].x, runs[0].y, runs[0].cells.len()), (2, 1, 2));
        assert_eq!((runs[1].x, runs[1].y, runs[1].cells.len()), (7, 1, 1));
    }

    #[test]
    fn diff_resize_falls_back_to_full() {
        let old = Buffer::empty(Rect::new(0, 0, 5, 2));
        let new = Buffer::empty(Rect::new(0, 0, 6, 2));
        let runs = diff_buffers(&old, &new);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].cells.len(), 6);
    }

    #[test]
    fn apply_patch_roundtrip() {
        let old = Buffer::empty(Rect::new(0, 0, 8, 2));
        let mut new = old.clone();
        new[(1, 0)].set_symbol("ñ").set_style(TStyle::default().red().bold());
        new[(2, 1)].set_symbol("x");
        let patch = FramePatch {
            width: 8,
            height: 2,
            full: false,
            runs: diff_buffers(&old, &new),
            cursor: None,
        };
        let mut client = old.clone();
        apply_patch(&mut client, &patch);
        assert_eq!(client, new);
    }

    #[test]
    fn style_roundtrip() {
        let s = Style {
            fg: Color::Rgb(10, 20, 30),
            bg: Color::Indexed(4),
            bold: true,
            italic: true,
            underline: false,
            reversed: true,
            dim: false,
        };
        let back = style_from_wire(s);
        assert_eq!(back.fg, Some(TColor::Rgb(10, 20, 30)));
        assert_eq!(back.bg, Some(TColor::Indexed(4)));
        assert!(back.add_modifier.contains(TModifier::BOLD));
        assert!(back.add_modifier.contains(TModifier::REVERSED));
        assert!(!back.add_modifier.contains(TModifier::UNDERLINED));
    }
}
