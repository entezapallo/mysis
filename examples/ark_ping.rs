//! Ping mínimo a Ark: lanza el kernel real y ejecuta un snippet.
//! Uso: `MYSIS_ARK=/ruta/ark cargo run --example ark_ping -- '1+1'`

use std::{sync::mpsc, time::Duration};

use jupyter_protocol::{JupyterMessageContent, MediaType};
use mysis::core::kernel::{KernelEvent, spawn_kernel};

fn main() -> anyhow::Result<()> {
    let code = std::env::args().nth(1).unwrap_or_else(|| "1+1".into());

    let cwd = std::env::current_dir()?;
    let dir = std::env::temp_dir().join(format!("mysis-ark-ping-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;

    let (tx, rx) = mpsc::channel();
    let handle = spawn_kernel(&cwd, &dir, tx)?;
    handle.execute("ping-1", code, false, false, false);

    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    let mut grace: Option<std::time::Instant> = None;
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(KernelEvent::Ready { version }) => eprintln!("ark listo: {version}"),
            Ok(KernelEvent::IoPub(m)) | Ok(KernelEvent::Shell(m)) => match m.content {
                JupyterMessageContent::StreamContent(s) => print!("{}", s.text),
                JupyterMessageContent::ExecuteResult(r) => {
                    for media in &r.data.content {
                        if let MediaType::Plain(t) = media {
                            println!("{t}");
                        }
                    }
                }
                JupyterMessageContent::DisplayData(d) => {
                    for media in &d.data.content {
                        let detail = match media {
                            MediaType::Png(t) => format!("prefix {:?}", &t[..t.len().min(32)]),
                            _ => String::new(),
                        };
                        eprintln!("display_data: {} ({} bytes) {}", media.mime_type(), format!("{media:?}").len(), detail);
                    }
                }
                JupyterMessageContent::ErrorOutput(e) => {
                    eprintln!("{}: {}\n{}", e.ename, e.evalue, e.traceback.join("\n"));
                }
                JupyterMessageContent::ExecuteReply(_) => {
                    println!("--- execute_reply ---");
                    grace = Some(std::time::Instant::now() + Duration::from_secs(1));
                }
                _ => {}
            },
            Ok(KernelEvent::Error(e)) => eprintln!("error: {e}"),
            Ok(KernelEvent::Died { status, log }) => {
                anyhow::bail!("Ark murió (status {status:?}); log: {log}");
            }
            _ => {}
        }
        if let Some(g) = grace {
            if std::time::Instant::now() >= g {
                handle.shutdown();
                return Ok(());
            }
        }
    }
    handle.shutdown();
    anyhow::bail!("no llegó la respuesta de Ark")
}
