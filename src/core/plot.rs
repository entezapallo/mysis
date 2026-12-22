//! Store de plots y render universal por halfblocks (`▀` con fg/bg).
//! PNG se decodifica con `image`; SVG se guarda como texto para exportar.

use std::path::Path;

use image::{DynamicImage, GenericImageView, imageops::FilterType};
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

#[derive(Clone, Debug)]
pub struct PlotItem {
    pub id: u64,
    pub png: Vec<u8>,
    pub svg: Option<String>,
    pub title: String,
}

#[derive(Debug, Default)]
pub struct PlotStore {
    pub items: Vec<PlotItem>,
    pub active: usize,
    pub zoom: bool,
    next_id: u64,
    cache: Option<(u64, u16, u16, Vec<Line<'static>>)>,
}

impl PlotStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn add_png(&mut self, png: Vec<u8>) {
        self.next_id += 1;
        let id = self.next_id;
        self.items.push(PlotItem {
            id,
            png,
            svg: None,
            title: format!("plot {id}"),
        });
        self.active = self.items.len() - 1;
        self.cache = None;
    }

    pub fn add_svg(&mut self, svg: String) {
        self.next_id += 1;
        let id = self.next_id;
        self.items.push(PlotItem {
            id,
            png: Vec::new(),
            svg: Some(svg),
            title: format!("plot {id}"),
        });
        self.active = self.items.len() - 1;
        self.cache = None;
    }

    pub fn next(&mut self) {
        if !self.items.is_empty() {
            self.active = (self.active + 1) % self.items.len();
            self.cache = None;
        }
    }

    pub fn prev(&mut self) {
        if !self.items.is_empty() {
            self.active = (self.active + self.items.len() - 1) % self.items.len();
            self.cache = None;
        }
    }

    pub fn delete_active(&mut self) {
        if self.items.is_empty() {
            return;
        }
        let i = self.active.min(self.items.len() - 1);
        self.items.remove(i);
        if self.active >= self.items.len() {
            self.active = self.items.len().saturating_sub(1);
        }
        self.cache = None;
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.active = 0;
        self.cache = None;
    }

    pub fn export_active(&self, dir: &Path) -> std::io::Result<Option<std::path::PathBuf>> {
        let Some(item) = self.items.get(self.active) else {
            return Ok(None);
        };
        std::fs::create_dir_all(dir)?;
        if !item.png.is_empty() {
            let path = dir.join(format!("plot-{}.png", item.id));
            std::fs::write(&path, &item.png)?;
            return Ok(Some(path));
        }
        if let Some(svg) = &item.svg {
            let path = dir.join(format!("plot-{}.svg", item.id));
            std::fs::write(&path, svg)?;
            return Ok(Some(path));
        }
        Ok(None)
    }

    /// Líneas listas para dibujar en `cols` x `rows`.
    pub fn render(&mut self, cols: u16, rows: u16) -> Vec<Line<'static>> {
        let Some(item) = self.items.get(self.active) else {
            return vec![
                Line::from("sin plots"),
                Line::from("corré plot(1:10) en la consola"),
            ];
        };
        let id = item.id;
        if item.png.is_empty() {
            return vec![
                Line::from(format!("{} · SVG", item.title)),
                Line::from("e exporta el SVG; falta rasterizador"),
            ];
        }
        if let Some((cid, cw, ch, lines)) = &self.cache {
            if *cid == id && *cw == cols && *ch == rows {
                return lines.clone();
            }
        }
        let lines = match image::load_from_memory(&item.png) {
            Ok(img) => render_halfblocks(&img, cols, rows),
            Err(e) => vec![Line::from(format!("plot inválido: {e}"))],
        };
        self.cache = Some((id, cols, rows, lines.clone()));
        lines
    }
}

/// Decodifica un PNG en base64, tolerando padding ausente o whitespace
/// (Ark manda base64 sin relleno).
pub fn decode_png(data: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let engines = [
        base64::engine::general_purpose::STANDARD,
        base64::engine::general_purpose::STANDARD_NO_PAD,
    ];
    for engine in engines {
        if let Ok(bytes) = engine.decode(data) {
            return Some(bytes);
        }
    }
    let clean: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(clean)
        .ok()
}

/// Convierte la imagen a celdas `▀`: fg = píxel superior, bg = inferior.
pub fn render_halfblocks(img: &DynamicImage, cols: u16, rows: u16) -> Vec<Line<'static>> {
    if cols == 0 || rows == 0 {
        return Vec::new();
    }
    let w = cols as u32;
    let h = rows as u32 * 2;
    let resized = img.resize_exact(w, h, FilterType::Triangle);
    let (rw, rh) = resized.dimensions();
    let mut lines = Vec::with_capacity(rows as usize);
    for y in 0..rh / 2 {
        let mut spans = Vec::with_capacity(rw as usize);
        for x in 0..rw {
            let top = resized.get_pixel(x, y * 2);
            let bottom = resized.get_pixel(x, y * 2 + 1);
            let fg = Color::Rgb(top[0], top[1], top[2]);
            let bg = Color::Rgb(bottom[0], bottom[1], bottom[2]);
            spans.push(Span::styled("▀", Style::default().fg(fg).bg(bg)));
        }
        lines.push(Line::from(spans));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn decode_png_without_padding() {
        let raw = b"\x89PNG ejemplo";
        let encoded = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD_NO_PAD.encode(raw)
        };
        // Sin padding puede no ser múltiplo de 4.
        let decoded = decode_png(&encoded).unwrap();
        assert_eq!(decoded, raw);
    }

    #[test]
    fn halfblocks_2x2_is_one_cell() {
        let mut img = RgbImage::new(1, 2);
        img.put_pixel(0, 0, Rgb([255, 0, 0]));
        img.put_pixel(0, 1, Rgb([0, 0, 255]));
        let lines = render_halfblocks(&DynamicImage::ImageRgb8(img), 1, 1);
        assert_eq!(lines.len(), 1);
        let span = &lines[0].spans[0];
        assert_eq!(span.content, "▀");
        assert_eq!(span.style.fg, Some(Color::Rgb(255, 0, 0)));
        assert_eq!(span.style.bg, Some(Color::Rgb(0, 0, 255)));
    }

    #[test]
    fn store_navigates_and_exports() {
        let dir = std::env::temp_dir().join(format!("mysis-plot-{}", std::process::id()));
        let png = {
            let img = RgbImage::from_pixel(2, 2, Rgb([1, 2, 3]));
            let mut out = std::io::Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(img)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let mut store = PlotStore::new();
        store.add_png(png.clone());
        store.add_png(png);
        assert_eq!(store.len(), 2);
        store.prev();
        assert_eq!(store.active, 0);
        let path = store.export_active(&dir).unwrap().unwrap();
        assert!(path.exists());
        store.delete_active();
        assert_eq!(store.len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }
}
