//! E2E del editor: abrir archivo, editar, guardar y restaurar drafts.

mod common;

use std::time::{Duration, Instant};

use common::*;
use mysis::server::protocol::{KeyCode, Request, Response, read_msg};

#[test]
fn edit_and_save_file() {
    let env = TestEnv::new("editor");
    let path = env.dir.join("script.R");
    std::fs::write(&path, "x <- 1\n").unwrap();

    let mut c = env.connect();
    send(
        &mut c,
        Request::OpenFile {
            path: path.display().to_string(),
        },
    );
    send(&mut c, Request::Input(key(KeyCode::Char('i'))));
    send(&mut c, Request::Input(key(KeyCode::Char('Z'))));
    send(&mut c, Request::Input(ctrl(KeyCode::Char('s'))));

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if text.starts_with('Z') {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!(
        "el archivo no se guardó: {:?}",
        std::fs::read_to_string(&path)
    );
}

#[test]
fn unsaved_edit_survives_reattach() {
    let env = TestEnv::new("editor-draft");
    let path = env.dir.join("draft.R");
    std::fs::write(&path, "base\n").unwrap();

    let mut c = env.connect();
    send(
        &mut c,
        Request::OpenFile {
            path: path.display().to_string(),
        },
    );
    send(&mut c, Request::Input(key(KeyCode::Char('i'))));
    send(&mut c, Request::Input(key(KeyCode::Char('Z'))));
    send(&mut c, Request::Detach);
    let _: Response = read_msg(&mut c).unwrap();
    drop(c);
    std::thread::sleep(Duration::from_millis(300));

    let mut c2 = env.connect();
    send(
        &mut c2,
        Request::OpenFile {
            path: path.display().to_string(),
        },
    );
    assert!(
        read_until_patch_with(&mut c2, "Zbase", Duration::from_secs(10)),
        "el draft no se restauró al reattach"
    );
    // El archivo en disco no se tocó.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "base\n");
}
