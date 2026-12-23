//! Cliente fino: dueño del TTY. Decodifica teclas, envía requests y escribe los
//! frames (parches de celdas) que manda el server.

use std::{
    io::{Stdout, Write},
    os::unix::{
        net::UnixStream,
        process::CommandExt,
    },
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use ratatui::{
    Terminal,
    buffer::Buffer,
    crossterm::{
        event::{
            self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste,
            EnableMouseCapture, Event, KeyEventKind, KeyModifiers, MouseButton as CtMouseButton,
            MouseEventKind,
        },
        execute,
    },
    layout::{Position, Rect},
};

use crate::{
    core::paths::SessionPaths,
    engine::frame::apply_patch,
    server::{
        daemon::socket_path,
        protocol::{
            InputEvent, KeyCode, Mods, MouseAction, MouseButton, Request, Response, read_msg,
            write_msg,
        },
    },
};

struct ScreenState {
    buffer: Buffer,
    cursor: Option<(u16, u16)>,
    dirty: bool,
    quit: bool,
    error: Option<String>,
    /// Petición pendiente del server de activar/desactivar el ratón.
    mouse: Option<bool>,
    /// Captura de ratón activa (`:mouse on`).
    mouse_on: bool,
    /// `:ws new` en modo ventana: abrir otra ventana para ese workspace.
    open_window: Option<u32>,
    /// `:newproject` en modo ventana: abrir ventana en ese directorio.
    open_window_dir: Option<String>,
    /// Texto a copiar al portapapeles (OSC 52).
    clipboard: Option<String>,
}

pub fn run_client(workspace: Option<String>, file: Option<String>) -> Result<()> {
    let cwd = std::env::current_dir().context("cwd")?;
    let mut stream = connect_or_spawn(&cwd)?;

    let (width, height) = ratatui::crossterm::terminal::size()?;
    write_msg(
        &mut stream,
        &Request::Hello {
            proto_version: crate::server::protocol::PROTO_VERSION,
            width,
            height,
            term: std::env::var("TERM").unwrap_or_else(|_| "unknown".into()),
            caps: crate::server::protocol::Caps {
                images: std::env::var_os("MYSIS_IMAGES").is_some(),
                cell_px: cell_px(width, height),
                protocol: String::new(),
            },
        },
    )?;
    let welcome: Response = read_msg(&mut stream).context("esperando Welcome")?;
    let (workspaces, active) = match welcome {
        Response::Welcome {
            workspaces,
            active_workspace,
            session,
            ..
        } => {
            eprintln!("mysis: sesión {session}");
            (workspaces, active_workspace)
        }
        Response::Error(e) => {
            if e.contains("protocolo incompatible") {
                bail!(
                    "server: {e}\n  hay un servidor de otra versión; probá `mysis kill --force` en ese directorio"
                )
            }
            bail!("server: {e}")
        }
        other => bail!("respuesta inesperada: {other:?}"),
    };

    let mut active = active;
    if let Some(sel) = workspace {
        let found = workspaces
            .iter()
            .find(|w| w.name == sel || w.id.to_string() == sel)
            .map(|w| w.id);
        match found {
            Some(id) => {
                active = id;
                write_msg(&mut stream, &Request::SelectWorkspace { ws: id })?;
            }
            None => {
                let names = workspaces
                    .iter()
                    .map(|w| format!("{}:{}", w.id, w.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                bail!("workspace '{sel}' no existe; disponibles: {names}");
            }
        }
    }
    let _ = active;

    if let Some(file) = file {
        write_msg(&mut stream, &Request::OpenFile { path: file })?;
    }
    // En modo ventana el server debe saberlo para `:ws new`.
    if std::env::var_os("MYSIS_WINDOW").is_some() {
        write_msg(&mut stream, &Request::SetWindow { enabled: true })?;
    }

    // `mouse.enabled` en config.toml equivale a arrancar con `:mouse on`.
    let mouse_start = crate::core::config::Config::get().mouse.enabled;
    let shared = Arc::new(Mutex::new(ScreenState {
        buffer: Buffer::empty(Rect::new(0, 0, width, height)),
        cursor: None,
        dirty: true,
        quit: false,
        error: None,
        mouse: if mouse_start { Some(true) } else { None },
        mouse_on: mouse_start,
        open_window: None,
        open_window_dir: None,
        clipboard: None,
    }));

    let mut reader = stream.try_clone()?;
    let reader_shared = Arc::clone(&shared);
    thread::spawn(move || {
        loop {
            let msg: Result<Response> = read_msg(&mut reader);
            let mut st = reader_shared.lock().unwrap();
            match msg {
                Ok(Response::Patch(p)) => {
                    apply_patch(&mut st.buffer, &p);
                    st.cursor = p.cursor;
                    st.dirty = true;
                }
                Ok(Response::SetMouse(on)) => {
                    st.mouse = Some(on);
                    st.mouse_on = on;
                }
                Ok(Response::OpenWindow(ws)) => {
                    st.open_window = Some(ws);
                }
                Ok(Response::OpenWindowAt(dir)) => {
                    st.open_window_dir = Some(dir);
                }
                Ok(Response::Clipboard(text)) => {
                    st.clipboard = Some(text);
                }
                Ok(Response::Bye) => {
                    st.quit = true;
                    break;
                }
                Ok(Response::Error(e)) => {
                    st.error = Some(e);
                    st.quit = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => {
                    st.quit = true;
                    break;
                }
            }
        }
    });

    let mut terminal = ratatui::init();
    execute!(std::io::stdout(), EnableBracketedPaste).ok();
    let result = run_loop(&mut terminal, &mut stream, &shared);
    execute!(std::io::stdout(), DisableBracketedPaste, DisableMouseCapture).ok();
    ratatui::restore();

    if let Some(err) = shared.lock().unwrap().error.take() {
        eprintln!("mysis: {err}");
    }
    let _ = write_msg(&mut stream, &Request::Detach);
    result
}

/// Tamaño real de una celda en píxeles (TIOCGWINSZ); fallback 8x16.
fn cell_px(cols: u16, rows: u16) -> (u16, u16) {
    if cols == 0 || rows == 0 {
        return (8, 16);
    }
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) };
    if rc == 0 && ws.ws_xpixel > 0 && ws.ws_ypixel > 0 {
        (
            (ws.ws_xpixel / cols).max(1),
            (ws.ws_ypixel / rows).max(1),
        )
    } else {
        (8, 16)
    }
}

fn run_loop(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<Stdout>>,
    stream: &mut UnixStream,
    shared: &Arc<Mutex<ScreenState>>,
) -> Result<()> {
    loop {
        let (dirty, quit) = {
            let st = shared.lock().unwrap();
            (st.dirty, st.quit)
        };
        if quit {
            return Ok(());
        }
        if dirty {
            {
                let mut st = shared.lock().unwrap();
                st.dirty = false;
                terminal.draw(|f| {
                    // Tras un resize el patch del nuevo tamaño puede no haber
                    // llegado aún: el buffer debe medir lo mismo que el frame.
                    let area = f.area();
                    if st.buffer.area != area {
                        st.buffer.resize(area);
                    }
                    *f.buffer_mut() = st.buffer.clone();
                    if let Some((x, y)) = st.cursor {
                        f.set_cursor_position(Position::new(x, y));
                    }
                })?;
            }
        }

        let open_window = shared.lock().unwrap().open_window.take();
        if let Some(ws) = open_window {
            if let Ok(exe) = std::env::current_exe() {
                let _ = Command::new(exe)
                    .arg("--window")
                    .env("MYSIS_START_WS", ws.to_string())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
        let open_window_dir = shared.lock().unwrap().open_window_dir.take();
        if let Some(dir) = open_window_dir {
            if let Ok(exe) = std::env::current_exe() {
                let _ = Command::new(exe)
                    .arg("--window")
                    .arg(dir)
                    .env_remove("MYSIS_START_WS")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }

        let clipboard = shared.lock().unwrap().clipboard.take();
        if let Some(text) = clipboard {
            // OSC 52: lo maneja el terminal (o nuestro host de --window).
            use base64::Engine as _;
            let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
            let mut out = std::io::stdout();
            let _ = write!(out, "\x1b]52;c;{encoded}\x07");
            let _ = out.flush();
        }

        let mouse = shared.lock().unwrap().mouse.take();
        match mouse {
            Some(true) => {
                execute!(std::io::stdout(), EnableMouseCapture).ok();
            }
            Some(false) => {
                execute!(std::io::stdout(), DisableMouseCapture).ok();
            }
            None => {}
        }

        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(k) if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                    let ev = decode_key(k);
                    write_msg(stream, &Request::Input(ev))?;
                }
                Event::Paste(text) => {
                    write_msg(stream, &Request::Input(InputEvent::Paste(text)))?;
                }
                Event::Resize(w, h) => {
                    write_msg(stream, &Request::Resize { width: w, height: h })?;
                    shared.lock().unwrap().buffer = Buffer::empty(Rect::new(0, 0, w, h));
                }
                Event::FocusGained => {
                    write_msg(stream, &Request::Input(InputEvent::Focus(true)))?;
                }
                Event::FocusLost => {
                    write_msg(stream, &Request::Input(InputEvent::Focus(false)))?;
                }
                Event::Mouse(m) if shared.lock().unwrap().mouse_on => {
                    let button = |b: CtMouseButton| match b {
                        CtMouseButton::Left => MouseButton::Left,
                        CtMouseButton::Right => MouseButton::Right,
                        CtMouseButton::Middle => MouseButton::Middle,
                    };
                    let action = match m.kind {
                        MouseEventKind::Down(b) => MouseAction::Down(button(b)),
                        MouseEventKind::Up(b) => MouseAction::Up(button(b)),
                        MouseEventKind::Drag(b) => MouseAction::Drag(button(b)),
                        MouseEventKind::Moved => MouseAction::Moved,
                        MouseEventKind::ScrollUp => MouseAction::ScrollUp,
                        MouseEventKind::ScrollDown => MouseAction::ScrollDown,
                        MouseEventKind::ScrollLeft => MouseAction::ScrollLeft,
                        MouseEventKind::ScrollRight => MouseAction::ScrollRight,
                    };
                    let mods = Mods {
                        ctrl: m.modifiers.contains(KeyModifiers::CONTROL),
                        alt: m.modifiers.contains(KeyModifiers::ALT),
                        shift: m.modifiers.contains(KeyModifiers::SHIFT),
                    };
                    write_msg(
                        stream,
                        &Request::Input(InputEvent::Mouse {
                            action,
                            row: m.row,
                            col: m.column,
                            mods,
                        }),
                    )?;
                }
                _ => {}
            }
        }
    }
}

fn decode_key(k: ratatui::crossterm::event::KeyEvent) -> InputEvent {
    use ratatui::crossterm::event::{KeyCode as K, KeyModifiers};
    let mods = Mods {
        ctrl: k.modifiers.contains(KeyModifiers::CONTROL),
        alt: k.modifiers.contains(KeyModifiers::ALT),
        shift: k.modifiers.contains(KeyModifiers::SHIFT),
    };
    let code = match k.code {
        K::Char(c) => KeyCode::Char(c),
        K::Enter => KeyCode::Enter,
        K::Esc => KeyCode::Esc,
        K::Tab => KeyCode::Tab,
        K::BackTab => KeyCode::BackTab,
        K::Backspace => KeyCode::Backspace,
        K::Delete => KeyCode::Delete,
        K::Insert => KeyCode::Insert,
        K::Up => KeyCode::Up,
        K::Down => KeyCode::Down,
        K::Left => KeyCode::Left,
        K::Right => KeyCode::Right,
        K::Home => KeyCode::Home,
        K::End => KeyCode::End,
        K::PageUp => KeyCode::PageUp,
        K::PageDown => KeyCode::PageDown,
        K::F(n) => KeyCode::F(n),
        _ => KeyCode::Esc,
    };
    InputEvent::Key { code, mods }
}

/// Conecta al server de la sesión; si no existe, lo spawnea (setsid) y espera
/// el socket. Un solo binario, una sola app.
pub fn connect_or_spawn(cwd: &Path) -> Result<UnixStream> {
    let paths = SessionPaths::for_cwd(cwd);
    paths.ensure()?;
    if let Ok(stream) = UnixStream::connect(&paths.socket) {
        return Ok(stream);
    }
    let exe = std::env::current_exe().context("current_exe")?;
    let mut cmd = Command::new(exe);
    cmd.arg("--server")
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn().context("spawn server")?;
    for _ in 0..100 {
        if let Ok(stream) = UnixStream::connect(&paths.socket) {
            return Ok(stream);
        }
        thread::sleep(Duration::from_millis(50));
    }
    bail!(
        "no pude conectar al server en {}",
        socket_path(cwd).display()
    )
}
