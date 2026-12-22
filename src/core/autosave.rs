//! Drafts de autosave: un JSON por archivo editado, escrito atómicamente.
//! Al abrir se restaura solo si el archivo base no cambió desde el draft.

use std::{
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::core::session_file::write_atomic;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Draft {
    pub path: String,
    pub base_mtime_ns: u64,
    pub base_size: u64,
    pub text: String,
}

/// Metadatos del archivo base: (mtime_ns, size). `None` si no existe.
pub fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    Some((mtime, meta.len()))
}

pub fn draft_path(dir: &Path, path: &Path) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(path.as_os_str().as_encoded_bytes());
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    dir.join(format!("{}.json", &hex[..16]))
}

pub fn write_draft(dir: &Path, draft: &Draft) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let text = serde_json::to_vec(draft)?;
    write_atomic(&draft_path(dir, Path::new(&draft.path)), &text).map_err(std::io::Error::other)
}

pub fn read_draft(dir: &Path, path: &Path) -> Option<Draft> {
    let text = fs::read(draft_path(dir, path)).ok()?;
    serde_json::from_slice(&text).ok()
}

/// Todos los drafts del directorio (para el graveyard).
pub fn list_drafts(dir: &Path) -> Vec<Draft> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))
        .filter_map(|e| fs::read(e.path()).ok())
        .filter_map(|b| serde_json::from_slice(&b).ok())
        .collect()
}

pub fn delete_draft(dir: &Path, path: &Path) {
    fs::remove_file(draft_path(dir, path)).ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_roundtrip_and_delete() {
        let dir = std::env::temp_dir().join(format!("mysis-drafts-{}", std::process::id()));
        let path = Path::new("/tmp/proyecto/script.R");
        let draft = Draft {
            path: path.display().to_string(),
            base_mtime_ns: 123,
            base_size: 45,
            text: "x <- 1\n".into(),
        };
        write_draft(&dir, &draft).unwrap();
        assert_eq!(read_draft(&dir, path).unwrap(), draft);
        delete_draft(&dir, path);
        assert!(read_draft(&dir, path).is_none());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn lists_all_drafts() {
        let dir = std::env::temp_dir().join(format!("mysis-drafts-list-{}", std::process::id()));
        for (p, t) in [("/tmp/a.R", "a"), ("/tmp/b.R", "b")] {
            write_draft(
                &dir,
                &Draft {
                    path: p.into(),
                    base_mtime_ns: 0,
                    base_size: 0,
                    text: t.into(),
                },
            )
            .unwrap();
        }
        let mut paths: Vec<String> = list_drafts(&dir).into_iter().map(|d| d.path).collect();
        paths.sort();
        assert_eq!(paths, vec!["/tmp/a.R", "/tmp/b.R"]);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn stamp_of_existing_file() {
        let path = std::env::temp_dir().join(format!("mysis-stamp-{}", std::process::id()));
        fs::write(&path, "abc").unwrap();
        let (_, size) = file_stamp(&path).unwrap();
        assert_eq!(size, 3);
        fs::remove_file(&path).ok();
    }
}
