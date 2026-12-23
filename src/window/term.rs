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
    /// Texto recibido por OSC 52 desde la TUI.
    clipboard: Arc<Mutex<Option<String>>>,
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
        let clipboard: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let shared = Arc::clone(&parser);
        let clip = Arc::clone(&clipboard);
        thread::spawn(move || {
            let mut buf = [0u8; 8192];
            let mut carry: Vec<u8> = Vec::new();
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut copied = Vec::new();
                let clean = extract_osc52(&buf[..n], &mut carry, &mut copied);
                if !clean.is_empty() {
                    shared.lock().unwrap().process(&clean);
                }
                if let Some(text) = copied.last() {
                    *clip.lock().unwrap() = Some(text.clone());
                }
            }
        });

        Ok(Self {
            child,
            master: pair.master,
            writer,
            parser,
            clipboard,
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

    /// Texto copiado por la TUI (OSC 52), para el portapapeles del sistema.
    pub fn take_clipboard(&self) -> Option<String> {
        self.clipboard.lock().unwrap().take()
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

/// Separa las secuencias OSC 52 del stream y devuelve lo que debe ir al parser
/// de terminal. Mantiene en `carry` una secuencia incompleta entre lecturas.
fn extract_osc52(data: &[u8], carry: &mut Vec<u8>, out: &mut Vec<String>) -> Vec<u8> {
    let input: Vec<u8> = if carry.is_empty() {
        data.to_vec()
    } else {
        let mut v = std::mem::take(carry);
        v.extend_from_slice(data);
        v
    };
    let mut clean = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let rest = &input[i..];
        if rest.starts_with(b"\x1b]52;") {
            if let Some((payload_end, term_len)) = osc_terminator(&rest[5..]) {
                if let Some(text) = decode_osc52(&rest[5..5 + payload_end]) {
                    out.push(text);
                }
                i += 5 + payload_end + term_len;
                continue;
            }
            // Secuencia incompleta: esperar el próximo chunk.
            *carry = rest.to_vec();
            if carry.len() > 8 * 1024 * 1024 {
                carry.clear();
            }
            break;
        }
        clean.push(input[i]);
        i += 1;
    }
    clean
}

fn osc_terminator(data: &[u8]) -> Option<(usize, usize)> {
    for (i, b) in data.iter().enumerate() {
        if *b == 0x07 {
            return Some((i, 1));
        }
        if *b == 0x1b && data.get(i + 1) == Some(&b'\\') {
            return Some((i, 2));
        }
    }
    None
}

fn decode_osc52(payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(payload).ok()?;
    let (_, data) = text.split_once(';')?;
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .ok()?;
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_osc52_across_chunks() {
        let seq = b"\x1b]52;c;aG9sYQ==\x07";
        let mut carry = Vec::new();
        let mut out = Vec::new();
        let clean = extract_osc52(&seq[..8], &mut carry, &mut out);
        assert!(clean.is_empty());
        assert!(out.is_empty());
        let clean = extract_osc52(&seq[8..], &mut carry, &mut out);
        assert!(clean.is_empty());
        assert_eq!(out, vec!["hola".to_string()]);

        // Texto normal pasa intacto.
        let mut carry = Vec::new();
        let mut out = Vec::new();
        assert_eq!(
            extract_osc52(b"hola\x1b[31m", &mut carry, &mut out),
            b"hola\x1b[31m".to_vec()
        );
    }
}
