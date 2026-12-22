//! E2E de la Terminal embebida (PTY real + vt100 + tui-term).

mod common;

use std::time::Duration;

use common::*;
use mysis::server::protocol::{InputEvent, KeyCode, Request};

#[test]
fn terminal_echoes_and_resizes() {
    let env = TestEnv::new("pty");
    let mut c = env.connect();

    send(&mut c, Request::OpenTerminal);
    send(&mut c, Request::Input(key(KeyCode::Char('i'))));
    send(
        &mut c,
        Request::Input(InputEvent::Paste("echo HOLA\n".into())),
    );
    assert!(
        read_until_patch_with(&mut c, "HOLA", Duration::from_secs(20)),
        "la terminal no mostró HOLA"
    );

    send(
        &mut c,
        Request::Resize {
            width: 90,
            height: 26,
        },
    );
    send(
        &mut c,
        Request::Input(InputEvent::Paste("echo BYE\n".into())),
    );
    assert!(
        read_until_patch_with(&mut c, "BYE", Duration::from_secs(20)),
        "la terminal no siguió funcionando tras resize"
    );
}
