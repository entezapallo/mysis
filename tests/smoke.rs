//! Smoke de punta a punta del TUI real en una PTY propia (sin tmux):
//! lanza el binario `mysis`, escribe secuencias de teclas crudas y verifica
//! la pantalla renderizada con `vt100`.
//!
//! No depende de Ark/R: cubre el cliente, el server, la consola `:`, el mapa
//! Alt y la Terminal embebida. La integración con Ark vive en `tests/ark.rs`.

use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use tui_term::vt100::Parser;

const COLS: u16 = 120;
const ROWS: u16 = 36;
const TIMEOUT: Duration = Duration::from_secs(20);

struct Tui {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    screen: Arc<Mutex<Parser>>,
    dir: PathBuf,
    state: PathBuf,
}

impl Tui {
    fn spawn(name: &str) -> Tui {
        let base = std::env::temp_dir().join(format!(
            "mysis-smoke-{name}-{}",
            std::process::id()
        ));
        let dir = base.join("work");
        let state = base.join("state");
        std::fs::create_dir_all(&dir).unwrap();

        let pair = native_pty_system()
            .openpty(PtySize {
                rows: ROWS,
                cols: COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_mysis"));
        cmd.cwd(&dir);
        cmd.env("MYSIS_STATE_DIR", &state);
        cmd.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let screen = Arc::new(Mutex::new(Parser::new(ROWS, COLS, 0)));
        let parser = Arc::clone(&screen);
        thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                parser.lock().unwrap().process(&buf[..n]);
            }
        });

        let tui = Tui {
            child,
            master: pair.master,
            writer,
            screen,
            dir,
            state,
        };
        assert!(
            tui.wait_for("mysis", TIMEOUT),
            "el TUI no arrancó:\n{}",
            tui.contents()
        );
        tui
    }

    fn send(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).unwrap();
        self.writer.flush().unwrap();
    }

    fn text(&mut self, text: &str) {
        self.send(text.as_bytes());
    }

    fn enter(&mut self) {
        self.send(b"\r");
    }

    /// Abre la consola `:` y ejecuta `command`.
    fn command(&mut self, command: &str) {
        self.send(b":");
        self.text(command);
        self.enter();
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        self.screen.lock().unwrap().screen_mut().set_size(rows, cols);
    }

    fn contents(&self) -> String {
        self.screen.lock().unwrap().screen().contents()
    }

    fn wait_for(&self, needle: &str, timeout: Duration) -> bool {
        self.wait_until(timeout, |s| s.contains(needle))
    }

    fn wait_until(&self, timeout: Duration, f: impl Fn(&str) -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if f(&self.contents()) {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }

    fn wait_gone(&self, needle: &str, timeout: Duration) -> bool {
        self.wait_until(timeout, |s| !s.contains(needle))
    }

    fn exited(&mut self, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if self.child.try_wait().unwrap().is_some() {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.master.resize(PtySize {
            rows: ROWS,
            cols: COLS,
            pixel_width: 0,
            pixel_height: 0,
        });
        let _ = std::process::Command::new(env!("CARGO_BIN_EXE_mysis"))
            .arg("kill")
            .arg(&self.dir)
            .arg("--force")
            .env("MYSIS_STATE_DIR", &self.state)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if let Some(base) = self.dir.parent() {
            std::fs::remove_dir_all(base).ok();
        }
    }
}

#[test]
fn cmdline_workspaces_and_views() {
    let mut t = Tui::spawn("cmdline");

    t.command("ws new");
    assert!(
        t.wait_for("2:ws2", TIMEOUT),
        "no se creó el workspace:\n{}",
        t.contents()
    );

    // Alt+H abre la vista Help.
    t.send(b"\x1bH");
    assert!(
        t.wait_for("F1 sobre un símbolo", TIMEOUT),
        "Alt+H no abrió Help:\n{}",
        t.contents()
    );

    // La consola `:` también abre vistas por nombre.
    t.command("jobs");
    assert!(
        t.wait_for("sin jobs", TIMEOUT),
        ":jobs no abrió la vista:\n{}",
        t.contents()
    );

    // Cerrar el workspace extra vuelve a main.
    t.command("ws close");
    assert!(
        t.wait_gone("2:ws2", TIMEOUT),
        "el workspace 2 no se cerró:\n{}",
        t.contents()
    );

    t.command("detach");
    assert!(t.exited(TIMEOUT), "el cliente no salió con :detach");
}

#[test]
fn alt_tab_chord_shows_hint() {
    let mut t = Tui::spawn("chord");

    // Alt+Supr arma el chord y deja el hint en la barra de estado.
    t.send(b"\x1b[3;3~");
    assert!(
        t.wait_for("tab:", TIMEOUT),
        "Alt+Supr no armó el chord:\n{}",
        t.contents()
    );
    // La flecha consume el chord y el hint desaparece.
    t.send(b"\x1b[1;3C");
    assert!(
        t.wait_gone("tab:", TIMEOUT),
        "el chord no se consumió:\n{}",
        t.contents()
    );

    t.command("detach");
}

#[test]
fn mouse_click_moves_editor_cursor() {
    let mut t = Tui::spawn("mouse");

    // Sin `:mouse on` el cliente no captura el ratón; después sí.
    t.command("mouse on");
    assert!(
        t.wait_for("mouse: on", TIMEOUT),
        "no se activó el ratón:\n{}",
        t.contents()
    );

    // Texto de varias líneas para que el click tenga a dónde ir.
    t.send(b"i");
    t.text("uno");
    t.enter();
    t.text("dos");
    t.enter();
    t.text("tres");
    t.send(b"\x1b");
    assert!(t.wait_for("scratch.R 3:", TIMEOUT), "texto:\n{}", t.contents());

    // Click izquierdo (SGR) en la primera línea del editor.
    t.send(b"\x1b[<0;10;3M");
    t.send(b"\x1b[<0;10;3m");
    assert!(
        t.wait_for("scratch.R 1:", TIMEOUT),
        "el click no movió el cursor:\n{}",
        t.contents()
    );

    // Con `:mouse off` el cliente deja de capturar: el click ya no mueve nada.
    t.command("mouse off");
    thread::sleep(Duration::from_millis(300));
    t.send(b"\x1b[<0;10;8M");
    t.send(b"\x1b[<0;10;8m");
    thread::sleep(Duration::from_millis(500));
    assert!(
        t.contents().contains("scratch.R 1:"),
        "el click movió el cursor con el ratón apagado:\n{}",
        t.contents()
    );

    t.command("detach");
}

#[test]
fn survives_resize() {
    let mut t = Tui::spawn("resize");
    t.send(b"i");
    t.text("uno");
    t.resize(100, 30);
    t.text("dos");
    assert!(
        t.wait_for("dos", TIMEOUT),
        "la TUI no siguió tras el resize:\n{}",
        t.contents()
    );
    assert!(
        !t.contents().contains("panicked"),
        "panic tras el resize:\n{}",
        t.contents()
    );
}

#[test]
fn help_cheatsheet_by_cmdline() {
    let mut t = Tui::spawn("keys");
    t.command("keys");
    assert!(
        t.wait_for("Atajos", TIMEOUT),
        ":keys no mostró el cheatsheet:\n{}",
        t.contents()
    );
    t.command("detach");
}

#[test]
fn embedded_terminal_echoes() {
    let mut t = Tui::spawn("term");

    // Alt+t abre una Terminal nueva en el pane enfocado.
    t.send(b"\x1bt");
    thread::sleep(Duration::from_millis(500));
    // Entrar en modo interactivo antes de escribir en el shell.
    t.text("i");
    t.text("echo HOLA");
    t.enter();
    assert!(
        t.wait_for("HOLA", TIMEOUT),
        "la terminal no mostró HOLA:\n{}",
        t.contents()
    );

    // Alt+izquierda saca el foco de la terminal interactiva; luego detach.
    t.send(b"\x1b[1;3D");
    t.command("detach");
    assert!(
        t.exited(TIMEOUT),
        "el cliente no salió tras :detach:\n{}",
        t.contents()
    );
}
