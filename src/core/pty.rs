//! PTY real para la Terminal de la sesión: shell del usuario (`dash` por
//! defecto), parser vt100 y reader thread que manda bytes al server.

use std::{
    io::{Read, Write},
    path::Path,
    sync::mpsc,
};

use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

pub use tui_term::vt100;

#[derive(Debug)]
pub enum PtyEvent {
    Data(Vec<u8>),
    Exit,
}

pub struct PtyHandle {
    pub parser: vt100::Parser,
    pub writer: Box<dyn Write + Send>,
    pub master: Box<dyn MasterPty + Send>,
    pub child: Box<dyn Child + Send + Sync>,
    pub exited: bool,
}

impl PtyHandle {
    pub fn spawn(
        cwd: &Path,
        rows: u16,
        cols: u16,
        tx: mpsc::Sender<PtyEvent>,
    ) -> Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows: rows.max(2),
            cols: cols.max(2),
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let shell = std::env::var("SHELL")
            .ok()
            .or_else(|| crate::core::config::Config::get().shell.clone())
            .unwrap_or_else(|| "dash".into());
        let mut cmd = CommandBuilder::new(&shell);
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(cmd).context("spawn shell")?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let parser = vt100::Parser::new(rows.max(2), cols.max(2), 5000);

        std::thread::Builder::new()
            .name("mysis-pty".into())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => {
                            let _ = tx.send(PtyEvent::Exit);
                            break;
                        }
                        Ok(n) => {
                            if tx.send(PtyEvent::Data(buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                    }
                }
            })?;

        Ok(Self {
            parser,
            writer,
            master: pair.master,
            child,
            exited: false,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        Ok(())
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.master
            .resize(PtySize {
                rows: rows.max(2),
                cols: cols.max(2),
                pixel_width: 0,
                pixel_height: 0,
            })
            .ok();
        self.parser.screen_mut().set_size(rows.max(2), cols.max(2));
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }
}
