//! E2E del host de ventana sin GUI: corre la TUI real dentro del PTY del
//! emulador embebido y verifica la pantalla parseada.

use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

use mysis::window::TerminalHost;

fn state_env(state: &Path) -> Vec<(String, String)> {
    vec![(
        "MYSIS_STATE_DIR".to_string(),
        state.display().to_string(),
    )]
}

fn kill_session(dir: &Path, state: &Path) {
    let _ = std::process::Command::new(env!("CARGO_BIN_EXE_mysis"))
        .arg("kill")
        .arg(dir)
        .arg("--force")
        .env("MYSIS_STATE_DIR", state)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[test]
fn window_host_runs_the_tui() {
    let base = std::env::temp_dir().join(format!("mysis-window-{}", std::process::id()));
    let work = base.join("work");
    let state = base.join("state");
    std::fs::create_dir_all(&work).unwrap();

    let mut host = TerminalHost::spawn(
        Path::new(env!("CARGO_BIN_EXE_mysis")),
        &work,
        &state_env(&state),
        &[],
        36,
        120,
        0,
        0,
    )
    .unwrap();

    let start = Instant::now();
    loop {
        let text = host.screen(|s| s.contents());
        if text.contains("mysis") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "la TUI no arrancó en el host:\n{text}"
        );
        thread::sleep(Duration::from_millis(100));
    }

    // `:q!` desde la consola de comandos cierra el cliente (y la ventana).
    host.write(b":q!");
    host.write(b"\r");
    let start = Instant::now();
    loop {
        let text = host.screen(|s| s.contents());
        // Al salir se abandona la pantalla alternativa: desaparece la barra de estado.
        if host.exited() || !text.contains("kernel:") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "el cliente no salió con :q!:\n{text}"
        );
        thread::sleep(Duration::from_millis(100));
    }
    drop(host);
    kill_session(&work, &state);
    std::fs::remove_dir_all(&base).ok();
}
