//! Daemon del server: dueño del socket Unix y del estado de la sesión.
//! Un proceso por sesión (pwd), auto-spawneado por el primer cliente.
//!
//! La sesión vive en el hilo principal: `rat-text` no es `Send`. Cada conexión
//! tiene un hilo lector que solo parsea requests y las manda por canal; el hilo
//! principal aplica el estado, renderiza y escribe los frames en los sockets.

use std::{
    io::ErrorKind,
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};

use crate::{
    core::paths::SessionPaths,
    server::{
        protocol::{PROTO_VERSION, Request, Response, read_msg, write_msg},
        session::{Action, Session},
    },
};

struct Conn {
    writer: UnixStream,
    req_rx: mpsc::Receiver<Result<Request, String>>,
    id: Option<u64>,
    closed: bool,
}

enum Outcome {
    Continue,
    Close,
    Shutdown,
}

pub fn run_server() -> Result<()> {
    let cwd = std::env::current_dir().context("cwd")?;
    let paths = SessionPaths::for_cwd(&cwd);
    paths.ensure()?;
    let sock = paths.socket.clone();

    if sock.exists() {
        if UnixStream::connect(&sock).is_ok() {
            bail!("ya hay una sesión viva en {}", sock.display());
        }
        std::fs::remove_file(&sock).ok();
    }

    let listener =
        UnixListener::bind(&sock).with_context(|| format!("bind {}", sock.display()))?;
    listener.set_nonblocking(true)?;

    let mut session = Session::new(cwd);
    let result = event_loop(&listener, &mut session);
    session.shutdown_resources();
    std::fs::remove_file(&sock).ok();
    result
}

fn event_loop(listener: &UnixListener, session: &mut Session) -> Result<()> {
    let mut conns: Vec<Conn> = Vec::new();
    loop {
        match listener.accept() {
            Ok((stream, _addr)) => {
                stream.set_nonblocking(false)?;
                if let Err(e) = check_peer(&stream) {
                    eprintln!("mysis: conexión rechazada: {e}");
                    continue;
                }
                let mut reader = stream.try_clone()?;
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    loop {
                        match read_msg::<_, Request>(&mut reader) {
                            Ok(req) => {
                                if tx.send(Ok(req)).is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Err(e.to_string()));
                                break;
                            }
                        }
                    }
                });
                conns.push(Conn {
                    writer: stream,
                    req_rx: rx,
                    id: None,
                    closed: false,
                });
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => return Err(e).context("accept"),
        }

        let mut changed = false;
        for conn in conns.iter_mut() {
            if conn.closed {
                continue;
            }
            loop {
                match conn.req_rx.try_recv() {
                    Ok(Ok(req)) => {
                        match handle_request(session, conn.id, req, &mut conn.writer) {
                            Ok((outcome, new_id)) => {
                                if let Some(new_id) = new_id {
                                    conn.id = Some(new_id);
                                }
                                changed = true;
                                match outcome {
                                    Outcome::Continue => {}
                                    Outcome::Close => {
                                        let _ = write_msg(&mut conn.writer, &Response::Bye);
                                        conn.closed = true;
                                        break;
                                    }
                                    Outcome::Shutdown => {
                                        let _ = write_msg(&mut conn.writer, &Response::Bye);
                                        conn.closed = true;
                                        break;
                                    }
                                }
                            }
                            Err(e) => {
                                eprintln!("mysis: error de conexión: {e}");
                                conn.closed = true;
                                break;
                            }
                        }
                    }
                    Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                        conn.closed = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
        }

        changed |= session.pump();

        if changed {
            for conn in conns.iter_mut() {
                if conn.closed {
                    continue;
                }
                if let Some(id) = conn.id {
                    if let Some(patch) = session.render_for(id) {
                        let _ = write_msg(&mut conn.writer, &Response::Patch(patch));
                    }
                    for msg in session.take_outbox(id) {
                        let _ = write_msg(&mut conn.writer, &msg);
                    }
                }
            }
        }

        for conn in conns.iter().filter(|c| c.closed) {
            if let Some(id) = conn.id {
                session.remove_client(id);
            }
        }
        conns.retain(|c| !c.closed);

        if session.shutdown {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn handle_request(
    session: &mut Session,
    id: Option<u64>,
    req: Request,
    writer: &mut UnixStream,
) -> Result<(Outcome, Option<u64>)> {
    if let Request::Hello {
        proto_version,
        width,
        height,
        term,
        caps,
    } = req
    {
        if id.is_some() {
            write_msg(writer, &Response::Error("Hello duplicado".into()))?;
            return Ok((Outcome::Continue, None));
        }
        if proto_version != PROTO_VERSION {
            write_msg(
                writer,
                &Response::Error(format!(
                    "protocolo incompatible: cliente {proto_version}, server {PROTO_VERSION}"
                )),
            )?;
            return Ok((Outcome::Close, None));
        }
        let (new_id, _notify) = session.add_client(width, height, term, caps);
        let welcome = session.welcome(new_id);
        write_msg(writer, &welcome)?;
        return Ok((Outcome::Continue, Some(new_id)));
    }

    let Some(id) = id else {
        write_msg(writer, &Response::Error("esperaba Hello".into()))?;
        return Ok((Outcome::Close, None));
    };

    match req {
        Request::Input(ev) => {
            let action = session.handle_input(id, ev);
            match action {
                Action::None => {}
                Action::Detach => return Ok((Outcome::Close, None)),
                Action::Shutdown => return Ok((Outcome::Shutdown, None)),
            }
        }
        Request::Resize { width, height } => {
            session.handle_input(
                id,
                crate::server::protocol::InputEvent::Resize { width, height },
            );
        }
        Request::SelectWorkspace { ws } => {
            if !session.select_workspace(id, ws) {
                let names = session.workspace_names();
                write_msg(
                    writer,
                    &Response::Error(format!(
                        "workspace {ws} no existe; disponibles: {names}"
                    )),
                )?;
            }
        }
        Request::EnsureWorkspace { name, preset } => {
            let (ws, created) = session.ensure_workspace(name, preset);
            session.select_workspace(id, ws.id);
            write_msg(
                writer,
                &Response::WorkspaceSelected {
                    workspace: ws,
                    created,
                },
            )?;
        }
        Request::Run { code } => session.run_code(code),
        Request::Compute { expr, context } => session.compute(id, expr, context),
        Request::PlotSelected {
            obj_name,
            width,
            height,
        } => session.plot_selected(id, obj_name, width, height),
        Request::Interrupt => session.interrupt(),
        Request::RestartKernel => session.restart_kernel(),
        Request::OpenFile { path } => session.open_file(id, PathBuf::from(path)),
        Request::SaveFile => session.save_file(id),
        Request::OpenTerminal => session.open_terminal_focused(id),
        Request::QueryEnv => session.request_env(),
        Request::SetWindow { enabled } => session.set_window(id, enabled),
        Request::List => {
            let info = session.session_info(Some(id));
            write_msg(writer, &Response::SessionInfo(info))?;
        }
        Request::Detach => return Ok((Outcome::Close, None)),
        Request::Kill { force } => {
            if !force && session.client_count() > 1 {
                write_msg(
                    writer,
                    &Response::Error("hay clientes adjuntos; usá --force".into()),
                )?;
            } else {
                session.shutdown_resources();
                session.shutdown = true;
                return Ok((Outcome::Shutdown, None));
            }
        }
        Request::Hello { .. } => {
            write_msg(writer, &Response::Error("Hello duplicado".into()))?;
        }
    }
    Ok((Outcome::Continue, None))
}

fn check_peer(stream: &UnixStream) -> Result<()> {
    use std::os::fd::AsRawFd;
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let ret = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if ret != 0 {
        bail!("getsockopt(SO_PEERCRED) falló");
    }
    let uid = unsafe { libc::geteuid() };
    if cred.uid != uid {
        bail!("cliente de otro usuario (uid {})", cred.uid);
    }
    Ok(())
}

/// Ruta del socket ya creada (para mensajes de error del cliente).
pub fn socket_path(cwd: &Path) -> std::path::PathBuf {
    SessionPaths::for_cwd(cwd).socket
}
