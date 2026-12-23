//! CLI de control del cliente. No hay modo headless de ejecución: `attach`
//! requiere TTY; `launch` abre una ventana nueva del emulador; `ls`/`kill` hablan
//! con sesiones vivas por el socket.

use std::{
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command as ProcessCommand, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail};

use crate::{
    client,
    core::paths::{SessionPaths, state_dir},
    server::protocol::{
        PROTO_VERSION, Request, Response, SessionInfo, read_msg, write_msg,
    },
};

pub const HELP: &str = "\
mysis — clon TUI de RStudio clásico

Uso:
  mysis [DIR]                      Atajo de attach (DIR por defecto: cwd)
  mysis attach [DIR] [-w WS] [--file FILE]
                                   Adjunta esta terminal a la sesión de DIR
  mysis launch [DIR] [-w WS] [--preset P] [--title T] [--terminal CMD] [--file FILE]
                                   Asegura la sesión y abre una ventana nueva
  mysis --window [DIR]             Abre la TUI en su propia ventana (emulador embebido)
  mysis ls [--json]                Lista sesiones vivas
  mysis kill [DIR] [--force]        Apaga la sesión (--force con clientes)
  mysis help                       Esta ayuda
  mysis --version                  Versión

Dentro de la TUI:
  :                                Consola de comandos (:w :q :sp :vsp :only :ws ...)
  Alt+flechas                      Mover el foco entre paneles
  Alt+Supr y luego flecha          Vista anterior/siguiente (←/→) o primera/última (↑/↓)
  Alt+e f o h p v g d j b t H      Environment / Files / Plots / History / Packages /
                                    Viewer / Graveyard / Diagnostics / Jobs / Debug /
                                    Terminal / Help
  F1                               Ayuda del símbolo bajo el cursor
  ?tema (en consola)               Abrir Help para el tema
  i / Esc                          Entrar a edición / volver a Normal
  w / b / e                        Siguiente / anterior / fin de palabra
  I / A / o / O                    Insertar al inicio / final / abajo / arriba
  v / V / Ctrl+A                   Visual: carácter / línea / todo
  d / y / c + d|y|c, iw, ip         Borrar / copiar / cambiar línea u objeto
  p / x / u / Ctrl+R               Pegar / borrar / deshacer / rehacer
  / / n / N                        Buscar / siguiente / anterior
  Ctrl+F                           Buscar (Alt+r regex, Enter siguiente)
  K / F2                           Hover / completion LSP
  gd / gg                          Ir a definición / inicio del archivo
  F9                               Breakpoint en la línea del cursor
  Ctrl+Enter / F5                  Correr línea o selección
  Ctrl+Shift+Enter / F6            Correr archivo o chunk
  Ctrl+S                           Guardar
  :mouse on|off                    Activar/desactivar el ratón (apagado por defecto)
";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Attach {
        dir: Option<PathBuf>,
        workspace: Option<String>,
        file: Option<String>,
    },
    Launch {
        dir: Option<PathBuf>,
        workspace: Option<String>,
        preset: Option<String>,
        title: Option<String>,
        terminal: Option<String>,
        file: Option<String>,
    },
    Ls {
        json: bool,
    },
    Kill {
        dir: Option<PathBuf>,
        force: bool,
    },
    Server,
    Window {
        dir: Option<PathBuf>,
    },
    Help,
    Version,
}

pub fn parse(args: &[String]) -> Result<Command> {
    if args.is_empty() {
        return Ok(Command::Attach {
            dir: None,
            workspace: None,
            file: None,
        });
    }
    match args[0].as_str() {
        "--server" => Ok(Command::Server),
        "--window" => Ok(Command::Window {
            dir: args.get(1).map(PathBuf::from),
        }),
        "attach" => parse_attach(&args[1..]),
        "launch" => parse_launch(&args[1..]),
        "ls" => Ok(Command::Ls {
            json: args[1..].iter().any(|a| a == "--json"),
        }),
        "kill" => parse_kill(&args[1..]),
        "help" | "-h" | "--help" => Ok(Command::Help),
        "--version" | "-V" => Ok(Command::Version),
        first if first.starts_with('-') => parse_attach(args),
        dir => Ok(Command::Attach {
            dir: Some(PathBuf::from(dir)),
            workspace: parse_workspace(&args[1..])?,
            file: parse_file_flag(&args[1..])?,
        }),
    }
}

fn parse_attach(args: &[String]) -> Result<Command> {
    let mut dir = None;
    let mut workspace = None;
    let mut file = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-w" | "--workspace" => {
                workspace = Some(next_value(args, &mut i, "-w")?);
            }
            "-f" | "--file" => {
                file = Some(next_value(args, &mut i, "--file")?);
            }
            other if other.starts_with('-') => bail!("opción desconocida: {other}"),
            other => dir = Some(PathBuf::from(other)),
        }
        i += 1;
    }
    Ok(Command::Attach {
        dir,
        workspace,
        file,
    })
}

fn parse_file_flag(args: &[String]) -> Result<Option<String>> {
    let mut file = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--file" || args[i] == "-f" {
            file = Some(next_value(args, &mut i, "--file")?);
        }
        i += 1;
    }
    Ok(file)
}

fn parse_launch(args: &[String]) -> Result<Command> {
    let mut dir = None;
    let mut workspace = None;
    let mut preset = None;
    let mut title = None;
    let mut terminal = None;
    let mut file = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-w" | "--workspace" => workspace = Some(next_value(args, &mut i, "-w")?),
            "--preset" => preset = Some(next_value(args, &mut i, "--preset")?),
            "--title" => title = Some(next_value(args, &mut i, "--title")?),
            "--terminal" => terminal = Some(next_value(args, &mut i, "--terminal")?),
            "-f" | "--file" => file = Some(next_value(args, &mut i, "--file")?),
            other if other.starts_with('-') => bail!("opción desconocida: {other}"),
            other => dir = Some(PathBuf::from(other)),
        }
        i += 1;
    }
    Ok(Command::Launch {
        dir,
        workspace,
        preset,
        title,
        terminal,
        file,
    })
}

fn parse_kill(args: &[String]) -> Result<Command> {
    let mut dir = None;
    let mut force = false;
    for arg in args {
        match arg.as_str() {
            "--force" | "-f" => force = true,
            other if other.starts_with('-') => bail!("opción desconocida: {other}"),
            other => dir = Some(PathBuf::from(other)),
        }
    }
    Ok(Command::Kill { dir, force })
}

fn parse_workspace(args: &[String]) -> Result<Option<String>> {
    match parse_attach(args)? {
        Command::Attach { workspace, .. } => Ok(workspace),
        _ => Ok(None),
    }
}

fn next_value(args: &[String], i: &mut usize, flag: &str) -> Result<String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .with_context(|| format!("falta valor para {flag}"))
}

pub fn run_ls(json: bool) -> Result<()> {
    let run = state_dir().join("run");
    let mut sessions: Vec<SessionInfo> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&run) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("sock") {
                continue;
            }
            if let Ok(info) = query_session(&path) {
                sessions.push(info);
            }
        }
    }
    sessions.sort_by(|a, b| a.cwd.cmp(&b.cwd));

    if json {
        println!("[");
        for (i, s) in sessions.iter().enumerate() {
            let ws: Vec<String> = s
                .workspaces
                .iter()
                .map(|w| format!("{{\"id\":{},\"name\":{}}}", w.id, json_str(&w.name)))
                .collect();
            println!(
                "  {{\"cwd\":{},\"name\":{},\"clients\":{},\"attached\":{},\"kernel\":{},\"busy\":{},\"plots\":{},\"env_rows\":{},\"diagnostics\":{},\"workspaces\":[{}]}}{}",
                json_str(&s.cwd),
                s.name.as_deref().map(json_str).unwrap_or_else(|| "null".into()),
                s.clients,
                s.clients > 0,
                json_str(&s.kernel),
                s.busy,
                s.plots,
                s.env_rows,
                s.diagnostics,
                ws.join(","),
                if i + 1 < sessions.len() { "," } else { "" }
            );
        }
        println!("]");
        return Ok(());
    }

    println!(
        "{:<20} {:<44} {:<10} {:>7}  {}",
        "NAME", "CWD", "STATE", "CLIENTS", "WORKSPACES"
    );
    for s in &sessions {
        let state = if s.clients > 0 { "attached" } else { "detached" };
        let name = s.name.as_deref().unwrap_or("-");
        let ws = s
            .workspaces
            .iter()
            .map(|w| format!("{}:{}", w.id, w.name))
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "{:<20} {:<44} {:<10} {:>7}  {:<12} {}",
            name, s.cwd, state, s.clients, s.kernel, ws
        );
    }
    Ok(())
}

fn query_session(sock: &Path) -> Result<SessionInfo> {
    let mut stream = UnixStream::connect(sock)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    write_msg(
        &mut stream,
        &Request::Hello {
            proto_version: PROTO_VERSION,
            width: 0,
            height: 0,
            term: "cli".into(),
            caps: Default::default(),
        },
    )?;
    write_msg(&mut stream, &Request::List)?;
    loop {
        match read_msg::<_, Response>(&mut stream)? {
            Response::SessionInfo(info) => return Ok(info),
            Response::Error(e) => bail!("{e}"),
            _ => {}
        }
    }
}

pub fn run_kill(dir: Option<PathBuf>, force: bool) -> Result<()> {
    let cwd = match dir {
        Some(d) => d.canonicalize().with_context(|| format!("no existe {}", d.display()))?,
        None => std::env::current_dir()?,
    };
    let sock = SessionPaths::for_cwd(&cwd).socket;
    let mut stream = UnixStream::connect(&sock)
        .with_context(|| format!("no hay sesión viva para {}", cwd.display()))?;
    write_msg(
        &mut stream,
        &Request::Hello {
            proto_version: PROTO_VERSION,
            width: 0,
            height: 0,
            term: "cli".into(),
            caps: Default::default(),
        },
    )?;
    write_msg(&mut stream, &Request::Kill { force })?;
    loop {
        match read_msg::<_, Response>(&mut stream)? {
            Response::Bye => {
                println!("sesión terminada: {}", cwd.display());
                return Ok(());
            }
            Response::Error(e) => {
                // Un server de otra versión no entiende este protocolo. Con
                // --force lo terminamos por su PID (SO_PEERCRED del socket).
                if force {
                    if let Some(pid) = peer_pid(&stream) {
                        unsafe {
                            libc::kill(pid, libc::SIGTERM);
                        }
                        println!(
                            "servidor incompatible (pid {pid}) terminado: {}",
                            cwd.display()
                        );
                        return Ok(());
                    }
                }
                bail!("{e}");
            }
            _ => {}
        }
    }
}

/// PID del proceso del otro extremo de un socket Unix (Linux).
#[cfg(target_os = "linux")]
fn peer_pid(stream: &UnixStream) -> Option<i32> {
    use std::os::fd::AsRawFd;
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    (rc == 0).then_some(cred.pid)
}

#[cfg(not(target_os = "linux"))]
fn peer_pid(_stream: &UnixStream) -> Option<i32> {
    None
}

pub fn run_launch(
    dir: Option<PathBuf>,
    workspace: Option<String>,
    preset: Option<String>,
    title: Option<String>,
    terminal: Option<String>,
    file: Option<String>,
) -> Result<()> {
    let cwd = match dir {
        Some(d) => d.canonicalize().with_context(|| format!("no existe {}", d.display()))?,
        None => std::env::current_dir()?,
    };
    let ws_name = ensure_workspace(&cwd, workspace.as_deref(), preset.as_deref())?;
    let title = title.unwrap_or_else(|| format!("mysis: {} / {ws_name}", cwd.display()));

    let exe = std::env::current_exe().context("current_exe")?;
    let mut attach_args = vec![
        exe.display().to_string(),
        "attach".into(),
        "-w".into(),
        ws_name.clone(),
    ];
    if let Some(file) = &file {
        attach_args.push("--file".into());
        attach_args.push(file.clone());
    }

    let override_cmd = terminal
        .or_else(|| std::env::var("MYSIS_TERMINAL").ok())
        .or_else(|| std::env::var("TERMINAL").ok());

    let (program, mut args) = match override_cmd {
        Some(cmd) => {
            let mut parts = cmd.split_whitespace();
            let program = parts
                .next()
                .context("--terminal vacío")?
                .to_string();
            (program, parts.map(str::to_string).collect())
        }
        None => match detect_terminal(&title) {
            Some(found) => found,
            None => bail!(
                "no encontré emulador de terminal. Abrí una terminal y corré:\n  mysis attach -w {ws_name}"
            ),
        },
    };
    args.append(&mut attach_args);

    ProcessCommand::new(program)
        .args(args)
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("spawn terminal")?;
    println!("ventana abierta: workspace {ws_name} ({})", cwd.display());
    Ok(())
}

fn ensure_workspace(cwd: &Path, ws: Option<&str>, preset: Option<&str>) -> Result<String> {
    let mut stream = client::connect_or_spawn(cwd)?;
    write_msg(
        &mut stream,
        &Request::Hello {
            proto_version: PROTO_VERSION,
            width: 80,
            height: 24,
            term: "launch".into(),
            caps: Default::default(),
        },
    )?;
    write_msg(
        &mut stream,
        &Request::EnsureWorkspace {
            name: ws.map(str::to_string),
            preset: preset.map(str::to_string),
        },
    )?;
    loop {
        match read_msg::<_, Response>(&mut stream)? {
            Response::WorkspaceSelected { workspace, .. } => return Ok(workspace.name),
            Response::Error(e) => bail!("{e}"),
            _ => {}
        }
    }
}

fn detect_terminal(title: &str) -> Option<(String, Vec<String>)> {
    let candidates: [(&str, Vec<String>); 5] = [
        ("kitty", vec!["--title".into(), title.into(), "-e".into()]),
        ("ghostty", vec!["-e".into()]),
        ("wezterm", vec!["start".into(), "--".into()]),
        ("foot", vec!["--".into()]),
        ("alacritty", vec!["-t".into(), title.into(), "-e".into()]),
    ];
    candidates
        .into_iter()
        .find(|(name, _)| which(name).is_some())
        .map(|(name, args)| (name.to_string(), args))
}

fn which(cmd: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(cmd))
        .find(|p| p.is_file())
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn peer_pid_is_the_process_at_the_other_end() {
        let (a, _b) = UnixStream::pair().unwrap();
        // Ambos extremos viven en este mismo proceso.
        assert_eq!(peer_pid(&a), Some(std::process::id() as i32));
    }
}
