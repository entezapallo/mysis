//! Harness compartido por los tests de integración.
#![allow(dead_code)]

use std::{
    io::ErrorKind,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

use mysis::{
    core::paths::session_hash,
    server::protocol::{
        Caps, FramePatch, InputEvent, KeyCode, Mods, PROTO_VERSION, Request, Response,
        SessionInfo, read_msg, write_msg,
    },
};

pub struct TestEnv {
    pub dir: PathBuf,
    pub state: PathBuf,
    server: Option<Child>,
}

impl TestEnv {
    pub fn new(name: &str) -> Self {
        Self::with_env(name, &[])
    }

    pub fn with_env(name: &str, envs: &[(&str, String)]) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!(
            "mysis-it-{}-{nanos}-{name}",
            std::process::id(),
        ));
        let dir = base.join("proj");
        let state = base.join("state");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&state).unwrap();

        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mysis"));
        cmd.arg("--server")
            .current_dir(&dir)
            .env("MYSIS_STATE_DIR", &state);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let server = cmd.spawn().expect("spawn server");

        let env = Self {
            dir,
            state,
            server: Some(server),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if UnixStream::connect(env.socket()).is_ok() {
                return env;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("server no levantó el socket en {:?}", env.socket());
    }

    pub fn socket(&self) -> PathBuf {
        let cwd = self.dir.canonicalize().unwrap();
        self.state
            .join("run")
            .join(format!("{}.sock", session_hash(&cwd)))
    }

    pub fn connect(&self) -> UnixStream {
        let mut stream = UnixStream::connect(self.socket()).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        write_msg(
            &mut stream,
            &Request::Hello {
                proto_version: PROTO_VERSION,
                width: 100,
                height: 30,
                term: "it".into(),
                caps: Caps::default(),
            },
        )
        .unwrap();
        match read_msg::<_, Response>(&mut stream).unwrap() {
            Response::Welcome { .. } => stream,
            other => panic!("esperaba Welcome, llegó {other:?}"),
        }
    }

    /// Consulta `List` en una conexión efímera.
    pub fn query_list(&self) -> anyhow::Result<SessionInfo> {
        let mut stream = UnixStream::connect(self.socket())?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        write_msg(
            &mut stream,
            &Request::Hello {
                proto_version: PROTO_VERSION,
                width: 0,
                height: 0,
                term: "test".into(),
                caps: Caps::default(),
            },
        )?;
        write_msg(&mut stream, &Request::List)?;
        loop {
            match read_msg::<_, Response>(&mut stream)? {
                Response::SessionInfo(info) => return Ok(info),
                Response::Error(e) => anyhow::bail!("{e}"),
                _ => {}
            }
        }
    }

    pub fn wait_for(
        &self,
        timeout: Duration,
        pred: impl Fn(&SessionInfo) -> bool,
    ) -> Option<SessionInfo> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Ok(info) = self.query_list() {
                if pred(&info) {
                    return Some(info);
                }
            }
            thread::sleep(Duration::from_millis(200));
        }
        None
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        if let Some(mut child) = self.server.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(self.dir.parent().unwrap_or(Path::new("/tmp")));
    }
}

pub fn send(stream: &mut UnixStream, req: Request) {
    write_msg(stream, &req).unwrap();
}

pub fn key(code: KeyCode) -> InputEvent {
    InputEvent::Key {
        code,
        mods: Mods::default(),
    }
}

pub fn ctrl(code: KeyCode) -> InputEvent {
    InputEvent::Key {
        code,
        mods: Mods {
            ctrl: true,
            ..Default::default()
        },
    }
}

pub fn alt(code: KeyCode) -> InputEvent {
    InputEvent::Key {
        code,
        mods: Mods {
            alt: true,
            ..Default::default()
        },
    }
}

/// Abre la consola `:` y ejecuta `text` (como el usuario).
pub fn cmd(stream: &mut UnixStream, text: &str) {
    write_msg(stream, &Request::Input(key(KeyCode::Char(':')))).unwrap();
    for ch in text.chars() {
        write_msg(stream, &Request::Input(key(KeyCode::Char(ch)))).unwrap();
    }
    write_msg(stream, &Request::Input(key(KeyCode::Enter))).unwrap();
}

pub fn patch_text(p: &FramePatch) -> String {
    // Varios runs por fila (por estilos): se concatenan sin separadores.
    let mut rows: Vec<String> = vec![String::new(); p.height as usize];
    for run in &p.runs {
        if let Some(row) = rows.get_mut(run.y as usize) {
            for cell in &run.cells {
                row.push_str(&cell.symbol);
            }
        }
    }
    rows.join("\n")
}

/// Lee mensajes hasta que `pred` acepte un Response que no sea Patch (o vencer
/// el deadline). Los patches intermedios se descartan.
pub fn read_until_response(
    stream: &mut UnixStream,
    timeout: Duration,
    mut pred: impl FnMut(&Response) -> bool,
) -> Option<Response> {
    let deadline = Instant::now() + timeout;
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    while Instant::now() < deadline {
        match read_msg::<_, Response>(stream) {
            Ok(Response::Patch(_)) => {}
            Ok(Response::Bye) => return None,
            Ok(msg) => {
                if pred(&msg) {
                    return Some(msg);
                }
            }
            Err(e) => {
                let timeout_err = e.chain().any(|c| {
                    c.downcast_ref::<std::io::Error>()
                        .map(|io| {
                            matches!(io.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                        })
                        .unwrap_or(false)
                });
                if !timeout_err {
                    return None;
                }
            }
        }
    }
    None
}

/// Lee patches hasta encontrar `needle` (o vencer el deadline).
pub fn read_until_patch_with(
    stream: &mut UnixStream,
    needle: &str,
    timeout: Duration,
) -> bool {
    read_until_patch(stream, timeout, |text| text.contains(needle)).is_some()
}

/// Lee patches hasta que `pred` acepte el texto de uno (o vencer el deadline).
pub fn read_until_patch(
    stream: &mut UnixStream,
    timeout: Duration,
    pred: impl Fn(&str) -> bool,
) -> Option<String> {
    let deadline = Instant::now() + timeout;
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();

    while Instant::now() < deadline {
        match read_msg::<_, Response>(stream) {
            Ok(Response::Patch(p)) => {
                let text = patch_text(&p);
                if pred(&text) {
                    return Some(text);
                }

            }
            Ok(Response::Bye) => return None,
            Ok(_) => {}
            Err(e) => {
                let timeout_err = e.chain().any(|c| {
                    c.downcast_ref::<std::io::Error>()
                        .map(|io| {
                            matches!(io.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                        })
                        .unwrap_or(false)
                });
                if !timeout_err {
                    return None;
                }
            }
        }
    }
    None
}
