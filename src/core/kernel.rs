//! Kernel Ark por Jupyter/ZMQ.
//!
//! Un hilo dedicado corre un runtime tokio; el server (hilos std) le manda
//! comandos por un canal y recibe eventos por otro. Ark se lanza como
//! subproceso con un connection file propio de la sesión.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::mpsc,
    time::Duration,
};

use anyhow::{anyhow, Context, Result};
use jupyter_protocol::{
    CommId, CommOpen, ConnectionInfo, ExecuteRequest, InputReply, InterruptRequest,
    JupyterMessage, JupyterMessageContent, KernelInfoRequest, ShutdownRequest, Transport,
};
use jupyter_zmq_client::{
    create_client_control_connection, create_client_iopub_connection,
    create_client_shell_connection_with_identity, create_client_stdin_connection_with_identity,
    peek_ports_with_listeners, peer_identity_for_session,
};
use tokio::sync::mpsc as tokio_mpsc;
use uuid::Uuid;

/// Comandos que el server manda al hilo del kernel.
#[derive(Debug)]
pub enum KernelCmd {
    Execute {
        id: String,
        code: String,
        silent: bool,
        store_history: bool,
        allow_stdin: bool,
    },
    /// Abre un comm del kernel (p. ej. `lsp` para arrancar el LSP de Ark).
    CommOpen {
        comm_id: String,
        target_name: String,
        data: serde_json::Map<String, serde_json::Value>,
    },
    Interrupt,
    InputReply(String),
    Shutdown,
}

/// Eventos que el hilo del kernel manda al server.
#[derive(Debug)]
pub enum KernelEvent {
    Ready { version: String },
    IoPub(JupyterMessage),
    Shell(JupyterMessage),
    Stdin(JupyterMessage),
    /// Un server comm de Ark (LSP o DAP) escuchó y avisó el puerto TCP.
    /// `comm_id` es el que mandó Mysis en `CommOpen` (`mysis-lsp-*` / `mysis-dap-*`).
    ServerStarted { comm_id: String, port: u16 },
    Died { status: Option<i32>, log: String },
    Error(String),
}

/// Handle clonable para mandar comandos al kernel.
#[derive(Clone, Debug)]
pub struct KernelHandle {
    tx: tokio_mpsc::UnboundedSender<KernelCmd>,
}

impl KernelHandle {
    pub fn send(&self, cmd: KernelCmd) -> bool {
        self.tx.send(cmd).is_ok()
    }

    pub fn execute(&self, id: impl Into<String>, code: impl Into<String>, silent: bool, store_history: bool, allow_stdin: bool) -> bool {
        self.send(KernelCmd::Execute {
            id: id.into(),
            code: code.into(),
            silent,
            store_history,
            allow_stdin,
        })
    }

    /// Pide al kernel que abra un comm. Para LSP: target `lsp` y
    /// `data = {"client_address": "127.0.0.1"}`.
    pub fn comm_open(
        &self,
        comm_id: impl Into<String>,
        target_name: impl Into<String>,
        data: serde_json::Map<String, serde_json::Value>,
    ) -> bool {
        self.send(KernelCmd::CommOpen {
            comm_id: comm_id.into(),
            target_name: target_name.into(),
            data,
        })
    }

    pub fn interrupt(&self) -> bool {
        self.send(KernelCmd::Interrupt)
    }

    pub fn input_reply(&self, value: impl Into<String>) -> bool {
        self.send(KernelCmd::InputReply(value.into()))
    }

    pub fn shutdown(&self) {
        let _ = self.send(KernelCmd::Shutdown);
    }
}

/// Ruta de Ark fijada al compilar: `MYSIS_ARK=/ruta/ark cargo build`.
const ARK_BUILTIN: Option<&str> = option_env!("MYSIS_ARK");

/// Resuelve el binario de Ark. Precedencia: `$MYSIS_ARK` en runtime, `ark`
/// de `config.toml`, la ruta embebida al compilar, `./ark` del cwd, `ark`
/// junto al binario de mysis, `vendor/ark` y `PATH`.
pub fn ark_binary(cwd: &Path) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("MYSIS_ARK") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(p) = &crate::core::config::Config::get().ark {
        if p.is_file() {
            return Some(p.clone());
        }
    }
    if let Some(p) = ARK_BUILTIN {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let local = cwd.join("ark");
    if local.is_file() {
        return Some(local);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join("ark"), dir.join("../ark")] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Some(root) = std::env::var_os("MYSIS_ROOT") {
        let p = PathBuf::from(root).join("ark");
        if p.is_file() {
            return Some(p);
        }
    }
    let vendor = PathBuf::from("vendor/ark");
    if vendor.is_file() {
        return Some(vendor);
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join("ark");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Lanza Ark y devuelve el handle. Los eventos llegan por `events`.
/// El hilo vive hasta que se cierra el canal de comandos o el kernel muere.
pub fn spawn_kernel(
    cwd: &Path,
    session_dir: &Path,
    events: mpsc::Sender<KernelEvent>,
) -> Result<KernelHandle> {
    let ark = ark_binary(cwd).ok_or_else(|| {
        anyhow!("ark no encontrado. Instalá Ark, configurá 'ark' en config.toml o seteá MYSIS_ARK=/ruta/ark")
    })?;
    let (tx, rx) = tokio_mpsc::unbounded_channel();
    let cwd = cwd.to_path_buf();
    let session_dir = session_dir.to_path_buf();
    std::thread::Builder::new()
        .name("ark-kernel".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = events.send(KernelEvent::Error(format!("runtime tokio: {e}")));
                    return;
                }
            };
            rt.block_on(async move {
                if let Err(e) = kernel_main(ark, cwd, session_dir.clone(), rx, events.clone()).await {
                    let _ = events.send(KernelEvent::Error(e.to_string()));
                    let _ = events.send(KernelEvent::Died {
                        status: None,
                        log: log_path(&session_dir).display().to_string(),
                    });
                }
            });
        })
        .context("spawn hilo del kernel")?;
    Ok(KernelHandle { tx })
}

fn log_path(session_dir: &Path) -> PathBuf {
    session_dir.join("logs").join("ark.log")
}

async fn kernel_main(
    ark: PathBuf,
    cwd: PathBuf,
    session_dir: PathBuf,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<KernelCmd>,
    events: mpsc::Sender<KernelEvent>,
) -> Result<()> {
    std::fs::create_dir_all(session_dir.join("logs")).ok();
    let log = log_path(&session_dir);

    let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1));
    let (ports, listeners) = peek_ports_with_listeners(ip, 5).await?;
    let info = ConnectionInfo {
        transport: Transport::TCP,
        ip: ip.to_string(),
        stdin_port: ports[0],
        control_port: ports[1],
        hb_port: ports[2],
        shell_port: ports[3],
        iopub_port: ports[4],
        signature_scheme: "hmac-sha256".to_string(),
        key: Uuid::new_v4().simple().to_string(),
        kernel_name: Some("ark".to_string()),
    };
    let connection_file = session_dir.join("kernel.json");
    std::fs::write(&connection_file, serde_json::to_string(&info)?)?;

    let mut child = {
        let mut cmd = tokio::process::Command::new(&ark);
        cmd.arg("--connection_file")
            .arg(&connection_file)
            .arg("--session-mode")
            .arg("console")
            .arg("--log")
            .arg(&log)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // Ark muere con el server aunque el server sea SIGKILL.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        cmd.spawn()
            .with_context(|| format!("spawn {}", ark.display()))?
    };
    drop(listeners);

    let session_id = Uuid::new_v4().to_string();
    let identity = peer_identity_for_session(&session_id)?;
    let mut shell =
        create_client_shell_connection_with_identity(&info, &session_id, identity.clone()).await?;
    let stdin =
        create_client_stdin_connection_with_identity(&info, &session_id, identity).await?;
    let mut iopub = create_client_iopub_connection(&info, "", &session_id).await?;
    let control = create_client_control_connection(&info, &session_id).await?;

    // Esperar el primer kernel_info antes de declarar Ready.
    shell
        .send(JupyterMessage::new(KernelInfoRequest {}, None))
        .await
        .context("kernel_info_request")?;
    let version = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let msg = shell.read().await?;
            if let JupyterMessageContent::KernelInfoReply(info) = msg.content {
                return Ok::<String, anyhow::Error>(info.implementation_version);
            }
        }
    })
    .await
    .map_err(|_| anyhow!("Ark no respondió kernel_info en 15s; ver {}", log.display()))??;

    let (mut shell_tx, mut shell_rx) = shell.split();
    let (mut stdin_tx, mut stdin_rx) = stdin.split();
    let (mut control_tx, mut control_rx) = control.split();

    let _ = events.send(KernelEvent::Ready { version });

    // Readers: cada socket → eventos.
    {
        let events = events.clone();
        tokio::spawn(async move {
            loop {
                match iopub.read().await {
                    Ok(m) => {
                        if let JupyterMessageContent::CommMsg(comm) = &m.content {
                            // Ark usa `{"msg_type":"server_started","content":{...}}`
                            // o `{"method":"server_started","params":{...}}` según versión.
                            let data = &comm.data;
                            let kind = data
                                .get("msg_type")
                                .or_else(|| data.get("method"))
                                .and_then(|v| v.as_str());
                            if kind == Some("server_started") {
                                let port = data
                                    .get("content")
                                    .or_else(|| data.get("params"))
                                    .and_then(|c| c.get("port"))
                                    .and_then(|p| p.as_u64());
                                if let Some(port) = port {
                                    let _ = events.send(KernelEvent::ServerStarted {
                                        comm_id: comm.comm_id.0.clone(),
                                        port: port as u16,
                                    });
                                }
                            }
                        }
                        if events.send(KernelEvent::IoPub(m)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = events.send(KernelEvent::Error(format!("iopub: {e}")));
                        break;
                    }
                }
            }
        });
    }
    {
        let events = events.clone();
        tokio::spawn(async move {
            loop {
                match shell_rx.read().await {
                    Ok(m) => {
                        if events.send(KernelEvent::Shell(m)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = events.send(KernelEvent::Error(format!("shell: {e}")));
                        break;
                    }
                }
            }
        });
    }
    {
        let events = events.clone();
        tokio::spawn(async move {
            loop {
                match stdin_rx.read().await {
                    Ok(m) => {
                        if events.send(KernelEvent::Stdin(m)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }
    tokio::spawn(async move { while control_rx.read().await.is_ok() {} });

    let mut tick = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            maybe = cmd_rx.recv() => {
                match maybe {
                    None => break,
                    Some(KernelCmd::Execute { id, code, silent, store_history, allow_stdin }) => {
                        let content = ExecuteRequest {
                            code,
                            silent,
                            store_history,
                            user_expressions: None,
                            allow_stdin,
                            stop_on_error: true,
                        };
                        let mut msg = JupyterMessage::new(content, None);
                        msg.header.msg_id = id;
                        if let Err(e) = shell_tx.send(msg).await {
                            let _ = events.send(KernelEvent::Error(format!("execute: {e}")));
                            break;
                        }
                    }
                    Some(KernelCmd::CommOpen { comm_id, target_name, data }) => {
                        let content = CommOpen {
                            comm_id: CommId(comm_id),
                            target_name,
                            data,
                            target_module: None,
                        };
                        if let Err(e) = shell_tx.send(JupyterMessage::new(content, None)).await {
                            let _ = events.send(KernelEvent::Error(format!("comm_open: {e}")));
                            break;
                        }
                    }
                    Some(KernelCmd::Interrupt) => {
                        let _ = control_tx
                            .send(JupyterMessage::new(InterruptRequest {}, None))
                            .await;
                    }
                    Some(KernelCmd::InputReply(value)) => {
                        let reply = InputReply { value, ..Default::default() };
                        let _ = stdin_tx.send(JupyterMessage::new(reply, None)).await;
                    }
                    Some(KernelCmd::Shutdown) => {
                        let _ = control_tx
                            .send(JupyterMessage::new(ShutdownRequest { restart: false }, None))
                            .await;
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        break;
                    }
                }
            }
            _ = tick.tick() => {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let _ = events.send(KernelEvent::Died {
                            status: status.code(),
                            log: log.display().to_string(),
                        });
                        break;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let _ = events.send(KernelEvent::Error(format!("wait: {e}")));
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}
