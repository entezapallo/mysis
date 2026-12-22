//! Serialización del layout de la sesión a `session.toml` (escritura atómica).

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SavedLayout {
    Leaf {
        pane: u32,
    },
    Split {
        dir: String,
        ratio: u16,
        first: Box<SavedLayout>,
        second: Box<SavedLayout>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedView {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedPane {
    pub id: u32,
    pub active: usize,
    pub views: Vec<SavedView>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedWorkspace {
    pub id: u32,
    pub name: String,
    pub focused_pane: u32,
    pub layout: SavedLayout,
    pub panes: Vec<SavedPane>,
}

/// Cursor y scroll de un editor, persistidos por path.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedCursor {
    pub path: String,
    pub x: u32,
    pub y: u32,
    pub scroll: usize,
}

/// Breakpoints de un archivo (líneas 1-based).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedBreakpoint {
    pub path: String,
    pub lines: Vec<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionFile {
    pub version: u32,
    pub cwd: String,
    /// Nombre de la sesión (`:session name`).
    #[serde(default)]
    pub name: Option<String>,
    /// Historial de la consola (persistido entre sesiones).
    #[serde(default)]
    pub history: Vec<String>,
    /// Cursor/scroll de cada editor.
    #[serde(default)]
    pub cursors: Vec<SavedCursor>,
    /// Breakpoints por archivo.
    #[serde(default)]
    pub breakpoints: Vec<SavedBreakpoint>,
    pub active_workspace: u32,
    pub next_workspace: u32,
    pub workspaces: Vec<SavedWorkspace>,
}

impl SessionFile {
    pub fn path(session_dir: &Path) -> PathBuf {
        session_dir.join("session.toml")
    }

    pub fn load(session_dir: &Path) -> Option<Self> {
        let text = fs::read_to_string(Self::path(session_dir)).ok()?;
        toml::from_str(&text).ok()
    }

    pub fn save(&self, session_dir: &Path) -> Result<()> {
        fs::create_dir_all(session_dir)?;
        let text = toml::to_string_pretty(self).context("serializar session.toml")?;
        write_atomic(&Self::path(session_dir), text.as_bytes())
    }
}

/// temp + fsync + rename en el mismo directorio.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    {
        let mut f = fs::File::create(&tmp).with_context(|| format!("crear {}", tmp.display()))?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path).with_context(|| format!("rename a {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SessionFile {
        SessionFile {
            version: 1,
            cwd: "/tmp/proyecto".into(),
            name: Some("proyecto".into()),
            history: vec!["1 + 1".into()],
            breakpoints: vec![SavedBreakpoint {
                path: "/tmp/proyecto/script.R".into(),
                lines: vec![3, 10],
            }],
            cursors: vec![SavedCursor {
                path: "/tmp/proyecto/script.R".into(),
                x: 2,
                y: 5,
                scroll: 1,
            }],
            active_workspace: 1,
            next_workspace: 2,
            workspaces: vec![SavedWorkspace {
                id: 1,
                name: "main".into(),
                focused_pane: 1,
                layout: SavedLayout::Split {
                    dir: "vertical".into(),
                    ratio: 62,
                    first: Box::new(SavedLayout::Leaf { pane: 1 }),
                    second: Box::new(SavedLayout::Split {
                        dir: "horizontal".into(),
                        ratio: 55,
                        first: Box::new(SavedLayout::Leaf { pane: 2 }),
                        second: Box::new(SavedLayout::Leaf { pane: 3 }),
                    }),
                },
                panes: vec![SavedPane {
                    id: 1,
                    active: 0,
                    views: vec![
                        SavedView {
                            kind: "editor".into(),
                            path: Some("script.R".into()),
                            cwd: None,
                        },
                        SavedView {
                            kind: "files".into(),
                            path: None,
                            cwd: None,
                        },
                    ],
                }],
            }],
        }
    }

    #[test]
    fn roundtrip_toml() {
        let dir = std::env::temp_dir().join(format!("mysis-session-file-{}", std::process::id()));
        let sf = sample();
        sf.save(&dir).unwrap();
        let back = SessionFile::load(&dir).unwrap();
        assert_eq!(sf, back);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn missing_file_is_none() {
        assert!(SessionFile::load(Path::new("/nonexistent/mysis")).is_none());
    }
}
