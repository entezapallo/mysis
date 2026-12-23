//! Modo `--window`: Mysis abre su propia ventana (eframe/egui) con un emulador
//! de terminal embebido y corre la TUI dentro de un PTY. Una ventana por
//! proceso; los workspaces se gestionan dentro con la consola `:`.

mod app;
mod term;

pub use term::TerminalHost;

use std::{
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

use anyhow::{Context, Result};

pub fn run_window(dir: Option<PathBuf>) -> Result<()> {
    // Por defecto se desprende para no ocupar la terminal donde se lanzó.
    // `MYSIS_WINDOW_FOREGROUND=1` lo deja en primer plano (debug).
    let foreground = std::env::var_os("MYSIS_WINDOW_CHILD").is_some()
        || std::env::var_os("MYSIS_WINDOW_FOREGROUND").is_some();
    if !foreground {
        let exe = std::env::current_exe().context("current_exe")?;
        // stderr a un log: si la ventana no abre, el motivo no se pierde.
        let log_dir = crate::core::paths::state_dir().join("logs");
        std::fs::create_dir_all(&log_dir).ok();
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("window.log"))
            .ok();
        let mut cmd = Command::new(exe);
        cmd.arg("--window");
        if let Some(dir) = &dir {
            cmd.arg(dir);
        }
        cmd.env("MYSIS_WINDOW_CHILD", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(match log {
                Some(file) => Stdio::from(file),
                None => Stdio::null(),
            });
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        cmd.spawn().context("abrir la ventana en segundo plano")?;
        return Ok(());
    }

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
