//! Comandos de usuario (alias) y layouts con nombre, persistidos en
//! `$MYSIS_STATE_DIR/commands.toml`.

use std::{collections::BTreeMap, fs, path::PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::core::{
    paths::state_dir,
    session_file::{SavedWorkspace, write_atomic},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CommandsFile {
    /// `nombre = "comando con args"`.
    pub aliases: BTreeMap<String, String>,
    /// Layouts guardados con `:layout save <nombre>`.
    pub layouts: BTreeMap<String, SavedWorkspace>,
}

impl CommandsFile {
    pub fn path() -> PathBuf {
        state_dir().join("commands.toml")
    }

    pub fn load(path: &PathBuf) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &PathBuf) -> Result<()> {
        let text = toml::to_string_pretty(self).context("serializar commands.toml")?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        write_atomic(path, text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_aliases_and_layouts() {
        let mut f = CommandsFile::default();
        f.aliases.insert("dbg".into(), "debug".into());
        f.aliases.insert("rr".into(), "w".into());
        let saved = SavedWorkspace {
            id: 1,
            name: "main".into(),
            focused_pane: 1,
            layout: crate::core::session_file::SavedLayout::Leaf { pane: 1 },
            panes: Vec::new(),
        };
        f.layouts.insert("solo".into(), saved);
        let text = toml::to_string_pretty(&f).unwrap();
        let back: CommandsFile = toml::from_str(&text).unwrap();
        assert_eq!(back, f);
    }
}
