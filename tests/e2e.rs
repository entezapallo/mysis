//! E2E del esqueleto P0: server real por Unix socket, dos clientes finos.
//! `MYSIS_IT=1` no es necesario: no depende de Ark/R, solo del binario.

use std::{
    io::Write,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

use mysis::{
    core::paths::session_hash,
    server::protocol::{
        FramePatch, InputEvent, KeyCode, Mods, PROTO_VERSION, Request, Response, read_msg,
        write_msg,
    },
};

struct TestEnv {
    dir: PathBuf,
    state: PathBuf,
    server: Option<Child>,
}

impl TestEnv {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!(
            "mysis-e2e-{}-{nanos}-{name}",
            std::process::id(),
        ));
        let dir = base.join("proj");
        let state = base.join("state");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let mut env = Self {
            dir,
            state,
            server: None,
        };
        env.start_server();
        env
    }

    fn socket(&self) -> PathBuf {
        let cwd = self.dir.canonicalize().unwrap();
        self.state
            .join("run")
            .join(format!("{}.sock", session_hash(&cwd)))
    }

    fn start_server(&mut self) {
        let child = Command::new(env!("CARGO_BIN_EXE_mysis"))
            .arg("--server")
            .current_dir(&self.dir)
            .env("MYSIS_STATE_DIR", &self.state)
            .spawn()
            .expect("spawn server");
        self.server = Some(child);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if UnixStream::connect(self.socket()).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("server no levantó el socket en {:?}", self.socket());
    }

    fn connect(&self) -> UnixStream {
        let mut stream = UnixStream::connect(self.socket()).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write_msg(
            &mut stream,
            &Request::Hello {
                proto_version: PROTO_VERSION,
                width: 100,
                height: 30,
                term: "e2e".into(),
                caps: Default::default(),
            },
        )
        .unwrap();
        match read_msg::<_, Response>(&mut stream).unwrap() {
            Response::Welcome { .. } => stream,
            other => panic!("esperaba Welcome, llegó {other:?}"),
        }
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

fn key(code: KeyCode) -> InputEvent {
    InputEvent::Key {
        code,
        mods: Mods::default(),
    }
}

fn alt(code: KeyCode) -> InputEvent {
    InputEvent::Key {
        code,
        mods: Mods {
            alt: true,
            ..Default::default()
        },
    }
}

fn cmd(stream: &mut UnixStream, text: &str) {
    write_msg(stream, &Request::Input(key(KeyCode::Char(':')))).unwrap();
    for ch in text.chars() {
        write_msg(stream, &Request::Input(key(KeyCode::Char(ch)))).unwrap();
    }
    write_msg(stream, &Request::Input(key(KeyCode::Enter))).unwrap();
}

fn ctrl(code: KeyCode) -> InputEvent {
    InputEvent::Key {
        code,
        mods: Mods {
            ctrl: true,
            ..Default::default()
        },
    }
}

fn read_until_patch_with(stream: &mut UnixStream, needle: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let msg: Response = match read_msg(stream) {
            Ok(msg) => msg,
            Err(_) => return false,
        };
        if let Response::Patch(patch) = msg {
            if patch_has(&patch, needle) {
                return true;
            }
        }
    }
    false
}

fn patch_has(patch: &FramePatch, needle: &str) -> bool {
    patch.runs.iter().any(|run| {
        let text: String = run.cells.iter().map(|c| c.symbol.as_str()).collect();
        text.contains(needle)
    })
}

#[test]
fn two_clients_share_buffer() {
    let env = TestEnv::new("share");
    let mut a = env.connect();
    let mut b = env.connect();

    // A entra a Interact y escribe una marca única.
    write_msg(&mut a, &Request::Input(key(KeyCode::Char('i')))).unwrap();
    write_msg(&mut a, &Request::Input(key(KeyCode::Char('Z')))).unwrap();

    assert!(
        read_until_patch_with(&mut a, "Z"),
        "el cliente A debe ver su propia edición"
    );
    assert!(
        read_until_patch_with(&mut b, "Z"),
        "el cliente B debe ver la edición de A"
    );

    write_msg(&mut a, &Request::Detach).unwrap();
    let _: Response = read_msg(&mut a).unwrap();
    write_msg(&mut b, &Request::Detach).unwrap();
    let _: Response = read_msg(&mut b).unwrap();
}

#[test]
fn workspaces_are_separate_per_client() {
    let env = TestEnv::new("ws");
    let mut a = env.connect();
    let mut b = env.connect();

    // A crea un workspace nuevo con `:ws new` y B se queda en main.
    cmd(&mut a, "ws new");

    // El server avisa el cambio de taskbar a ambos clientes.
    assert!(read_until_patch_with(&mut b, "ws2"));

    write_msg(&mut a, &Request::Detach).unwrap();
    let _: Response = read_msg(&mut a).unwrap();
    write_msg(&mut b, &Request::Detach).unwrap();
    let _: Response = read_msg(&mut b).unwrap();
}

#[test]
fn ls_lists_live_session() {
    let env = TestEnv::new("ls");
    let out = Command::new(env!("CARGO_BIN_EXE_mysis"))
        .arg("ls")
        .env("MYSIS_STATE_DIR", &env.state)
        .output()
        .expect("ls");
    assert!(out.status.success(), "ls falló: {out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let cwd = env.dir.canonicalize().unwrap().display().to_string();
    assert!(
        stdout.contains(cwd.trim_end_matches('/')),
        "ls no muestra la sesión: {stdout}"
    );

    let out_json = Command::new(env!("CARGO_BIN_EXE_mysis"))
        .args(["ls", "--json"])
        .env("MYSIS_STATE_DIR", &env.state)
        .output()
        .expect("ls --json");
    let json = String::from_utf8_lossy(&out_json.stdout);
    assert!(json.trim_start().starts_with('['), "json inválido: {json}");
    assert!(json.contains("\"clients\""), "json sin clients: {json}");
}

#[test]
fn ls_after_detach_shows_detached() {
    let env = TestEnv::new("detached");
    let mut a = env.connect();
    write_msg(&mut a, &Request::Detach).unwrap();
    let _: Response = read_msg(&mut a).unwrap();
    drop(a);
    thread::sleep(Duration::from_millis(150));

    let out = Command::new(env!("CARGO_BIN_EXE_mysis"))
        .arg("ls")
        .env("MYSIS_STATE_DIR", &env.state)
        .output()
        .expect("ls");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .find(|l| l.contains("mysis-e2e"))
        .unwrap_or_else(|| panic!("sin sesión en ls: {stdout}"));
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let state = tokens.iter().position(|t| *t == "detached");
    assert!(state.is_some(), "estado no detached: {line}");
    assert_eq!(tokens[state.unwrap() + 1], "0", "clientes: {line}");
}

#[test]
fn kill_stops_session() {
    let env = TestEnv::new("kill");
    let out = Command::new(env!("CARGO_BIN_EXE_mysis"))
        .args(["kill", "--force"])
        .current_dir(&env.dir)
        .env("MYSIS_STATE_DIR", &env.state)
        .output()
        .expect("kill");
    assert!(out.status.success(), "kill falló: {out:?}");
    // El socket debe desaparecer (o al menos rechazar conexiones).
    thread::sleep(Duration::from_millis(200));
    assert!(UnixStream::connect(env.socket()).is_err());
}

#[test]
fn launch_without_terminal_fails_clearly() {
    let env = TestEnv::new("launch");
    let out = Command::new(env!("CARGO_BIN_EXE_mysis"))
        .arg("launch")
        .current_dir(&env.dir)
        .env("MYSIS_STATE_DIR", &env.state)
        .env_remove("TERMINAL")
        .env_remove("MYSIS_TERMINAL")
        .env("PATH", "/nonexistent")
        .output()
        .expect("launch");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("mysis attach"), "stderr: {stderr}");
}

#[test]
fn bracketed_paste_goes_to_buffer() {
    let env = TestEnv::new("paste");
    let mut a = env.connect();
    write_msg(&mut a, &Request::Input(key(KeyCode::Char('i')))).unwrap();
    write_msg(
        &mut a,
        &Request::Input(InputEvent::Paste("PASTE-ñ\n".into())),
    )
    .unwrap();
    assert!(read_until_patch_with(&mut a, "PASTE"));
    let _ = std::io::stdout().flush();
    write_msg(&mut a, &Request::Detach).unwrap();
    let _: Response = read_msg(&mut a).unwrap();
}

#[test]
fn editor_search_finds_and_navigates() {
    let env = TestEnv::new("search");
    let file = env.dir.join("s.R");
    std::fs::write(&file, "alfa\nbeta\nalfa\n").unwrap();
    let mut a = env.connect();
    write_msg(
        &mut a,
        &Request::OpenFile {
            path: file.display().to_string(),
        },
    )
    .unwrap();
    assert!(read_until_patch_with(&mut a, "alfa"));
    write_msg(&mut a, &Request::Input(ctrl(KeyCode::Char('f')))).unwrap();
    for ch in "alfa".chars() {
        write_msg(&mut a, &Request::Input(key(KeyCode::Char(ch)))).unwrap();
    }
    assert!(
        read_until_patch_with(&mut a, "1/2"),
        "no apareció el contador de búsqueda"
    );
    // Al agregar una letra sin coincidencias se actualiza en vivo.
    write_msg(&mut a, &Request::Input(key(KeyCode::Char('z')))).unwrap();
    assert!(read_until_patch_with(&mut a, "sin coincidencias"));
    write_msg(&mut a, &Request::Input(key(KeyCode::Esc))).unwrap();
    write_msg(&mut a, &Request::Detach).unwrap();
    let _: Response = read_msg(&mut a).unwrap();
}

#[test]
fn viewer_renders_markdown_from_editor() {
    let env = TestEnv::new("viewer");
    let file = env.dir.join("doc.Rmd");
    std::fs::write(
        &file,
        "# Título\n\nTexto `r 1 + 1`.\n\n```{r}\n1 + 1\n```\n",
    )
    .unwrap();
    let mut a = env.connect();
    write_msg(
        &mut a,
        &Request::OpenFile {
            path: file.display().to_string(),
        },
    )
    .unwrap();
    assert!(read_until_patch_with(&mut a, "Título"));
    write_msg(&mut a, &Request::Input(alt(KeyCode::Char('v')))).unwrap();
    assert!(
        read_until_patch_with(&mut a, "chunk 1/1"),
        "el Viewer no mostró el chunk"
    );
    write_msg(&mut a, &Request::Detach).unwrap();
    let _: Response = read_msg(&mut a).unwrap();
}
