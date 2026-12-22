//! Modo `--window`: Mysis abre su propia ventana (eframe/egui) con un emulador
//! de terminal embebido y corre la TUI dentro de un PTY. Una ventana por
//! proceso; los workspaces se gestionan dentro con la consola `:`.

mod app;
mod term;

pub use term::TerminalHost;

use std::path::PathBuf;

use anyhow::{Context, Result};

pub fn run_window(dir: Option<PathBuf>) -> Result<()> {
    // Sin DIR se usa "." (el directorio desde donde se lanzó).
    let dir = dir.unwrap_or_else(|| PathBuf::from("."));
    std::env::set_current_dir(&dir)
        .with_context(|| format!("no pude entrar a {}", dir.display()))?;
    let cfg = crate::core::config::Config::get();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([cfg.window.width, cfg.window.height])
            .with_min_inner_size([480.0, 320.0])
            .with_title("Mysis"),
        ..Default::default()
    };
    eframe::run_native(
        "Mysis",
        options,
        Box::new(|cc| Ok(Box::new(app::WindowApp::new(cc)))),
    )
    .map_err(|e| anyhow::anyhow!("ventana: {e}"))
}
