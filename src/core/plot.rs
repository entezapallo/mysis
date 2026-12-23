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
    /// Última resolución real pedida a R (px).
    pub target: Option<(u32, u32)>,
    /// Resolución nueva esperando el debounce: (desde, tamaño).
    pending_target: Option<(std::time::Instant, (u32, u32))>,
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

    /// Agrega un PNG con título propio (p. ej. el objeto de `PlotSelected`).
    pub fn add_png_titled(&mut self, png: Vec<u8>, title: String) {
        self.add_png(png);
        if let Some(item) = self.items.last_mut() {
            item.title = title;
        }
    }

    pub fn add_svg(&mut self, svg: String) {        self.next_id += 1;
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

    /// Registra la resolución real del pane; si cambió, arma el debounce.
    pub fn set_target(&mut self, target: (u32, u32)) {
        if target.0 == 0 || target.1 == 0 || self.target == Some(target) {
            return;
        }
        self.target = Some(target);
        self.pending_target = Some((std::time::Instant::now(), target));
    }

    /// Si el target lleva `delay` estable, devuelve (plot presente, tamaño).
    pub fn take_rerender(
        &mut self,
        now: std::time::Instant,
        delay: std::time::Duration,
    ) -> Option<(u64, (u32, u32))> {
        let (since, target) = self.pending_target?;
        if now.duration_since(since) < delay {
            return None;
        }
        self.pending_target = None;
        self.active_id().map(|id| (id, target))
    }

    /// Reemplaza el PNG de un plot (re-render a otra resolución).
    pub fn replace_png(&mut self, id: u64, png: Vec<u8>) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.png = png;
            self.cache = None;
        }
    }

    /// Id del plot presente.
    pub fn active_id(&self) -> Option<u64> {
        self.items.get(self.active).map(|i| i.id)
    }

    /// Selecciona por correlativo de sesión.
    pub fn goto_id(&mut self, id: u64) -> bool {
        match self.items.iter().position(|i| i.id == id) {
            Some(idx) => {
                self.active = idx;
                true
            }
            None => false,
        }
    }

    /// Exporta un plot (por id, o el presente) a `target`. Si no hay
    /// extensión usa `.png` (o `.svg` si el plot sólo tiene SVG).
    pub fn export_to(
        &self,
        id: Option<u64>,
        target: &Path,
    ) -> std::io::Result<Option<std::path::PathBuf>> {
        let item = match id {
            Some(id) => self.items.iter().find(|i| i.id == id),
            None => self.items.get(self.active),
        };
        let Some(item) = item else {
            return Ok(None);
        };
        let mut path = target.to_path_buf();
        if path.extension().is_none() {
            let ext = if !item.png.is_empty() { "png" } else { "svg" };
            path.set_extension(ext);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if !item.png.is_empty() {
            std::fs::write(&path, &item.png)?;
            return Ok(Some(path));
        }
        if let Some(svg) = &item.svg {
            std::fs::write(&path, svg)?;
            return Ok(Some(path));
        }
        Ok(None)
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
    let resized = img.resize_exact(w, h, FilterType::Lanczos3);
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
    fn target_debounces_and_replaces_png() {
        use std::time::{Duration, Instant};
        let mut store = PlotStore::new();
        store.add_png(b"PNG1".to_vec());
        let id = store.active_id().unwrap();
        let t0 = Instant::now();
        store.set_target((100, 50));
        assert!(store.take_rerender(t0, Duration::from_millis(250)).is_none());
        let got = store.take_rerender(t0 + Duration::from_millis(300), Duration::from_millis(250));
        assert_eq!(got, Some((id, (100, 50))));
        // Sin target nuevo no vuelve a pedir.
        assert!(
            store
                .take_rerender(t0 + Duration::from_millis(400), Duration::from_millis(250))
                .is_none()
        );
        store.replace_png(id, b"PNG2".to_vec());
        assert_eq!(store.items[0].png, b"PNG2");
    }

    #[test]
    fn goto_and_export_by_id() {
        let dir = std::env::temp_dir().join(format!("mysis-plot-export-{}", std::process::id()));
        let mut png = Vec::new();
        {
            let mut img = RgbImage::new(2, 2);
            img.put_pixel(0, 0, Rgb([1, 2, 3]));
            img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        }
        let mut store = PlotStore::new();
        store.add_png(png.clone());
        store.add_png(png);
        assert_eq!(store.active_id(), Some(2));
        assert!(store.goto_id(1));
        assert_eq!(store.active_id(), Some(1));
        assert!(!store.goto_id(99));
        let target = dir.join("mi-plot");
        let out = store.export_to(Some(1), &target).unwrap().unwrap();
        assert_eq!(out, dir.join("mi-plot.png"));
        assert!(out.exists());
        std::fs::remove_dir_all(dir).ok();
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
