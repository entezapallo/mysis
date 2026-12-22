//! Host del terminal embebido para el modo `--window`: un PTY real donde corre
//! la TUI de Mysis y un parser `vt100` que el frontend gráfico dibuja.

use std::{
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex},
    thread,
};

use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tui_term::vt100::{Parser, Screen};

pub struct TerminalHost {
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    parser: Arc<Mutex<Parser>>,
    rows: u16,
    cols: u16,
    pixel_width: u16,
    pixel_height: u16,
}

impl TerminalHost {
    /// Lanza `exe` dentro de un PTY nuevo y empieza a parsear su salida.
    pub fn spawn(
        exe: &Path,
        cwd: &Path,
        envs: &[(String, String)],
        args: &[String],
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<Self> {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width,
                pixel_height,
            })
            .context("openpty")?;
        let mut cmd = CommandBuilder::new(exe);
        for arg in args {
            cmd.arg(arg);
        }
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let child = pair.slave.spawn_command(cmd).context("spawn TUI")?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().context("pty reader")?;
        let writer = pair.master.take_writer().context("pty writer")?;
        let parser = Arc::new(Mutex::new(Parser::new(rows, cols, 0)));
        let shared = Arc::clone(&parser);
        thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                shared.lock().unwrap().process(&buf[..n]);
            }
        });

        Ok(Self {
            child,
            master: pair.master,
            writer,
            parser,
            rows,
            cols,
            pixel_width,
            pixel_height,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) {
        let _ = self.writer.write_all(bytes);
        let _ = self.writer.flush();
    }

    pub fn resize(&mut self, rows: u16, cols: u16, pixel_width: u16, pixel_height: u16) {
        if (rows, cols) == (self.rows, self.cols)
            && (pixel_width, pixel_height) == (self.pixel_width, self.pixel_height)
        {
            return;
        }
        self.rows = rows;
        self.cols = cols;
        self.pixel_width = pixel_width;
        self.pixel_height = pixel_height;
        self.parser.lock().unwrap().screen_mut().set_size(rows, cols);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width,
            pixel_height,
        });
    }

    /// ¿Terminó el proceso TUI que corre dentro del PTY?
    pub fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Acceso de solo lectura a la pantalla actual.
    pub fn screen<T>(&self, f: impl FnOnce(&Screen) -> T) -> T {
        let parser = self.parser.lock().unwrap();
        f(parser.screen())
    }
}

impl Drop for TerminalHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}
