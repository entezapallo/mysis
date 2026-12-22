//! Configuración de usuario en `config.toml`.
//!
//! Se busca en este orden (gana el primero que exista):
//! 1. `$MYSIS_CONFIG` (ruta explícita)
//! 2. `$XDG_CONFIG_HOME/mysis/config.toml` o `~/.config/mysis/config.toml`
//! 3. `$MYSIS_STATE_DIR/config.toml` o `~/.local/mysis/config.toml`
//!
//! Las variables de entorno concretas (`MYSIS_ARK`, `MYSIS_RSCRIPT`, `SHELL`)
//! siguen ganando sobre el archivo. Lo cargado se cachea en un `OnceLock`.

use std::{collections::BTreeMap, env, fs, path::PathBuf, sync::OnceLock};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Binario de Ark (kernel R).
    pub ark: Option<PathBuf>,
    /// Intérprete para jobs.
    pub rscript: Option<String>,
    /// Shell de la terminal embebida.
    pub shell: Option<String>,
    pub mouse: MouseConfig,
    pub window: WindowConfig,
    pub editor: EditorConfig,
    pub ui: UiConfig,
    /// Alias iniciales (los de `commands.toml` mandan).
    pub aliases: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// Muestra la barra de herramientas.
    pub toolbar: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self { toolbar: true }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MouseConfig {
    /// Captura de ratón al iniciar (equivalente a `:mouse on`).
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    pub font_size: f32,
    pub ligatures: bool,
    pub width: f32,
    pub height: f32,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            font_size: 15.0,
            ligatures: true,
            width: 1180.0,
            height: 760.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorConfig {
    /// Espacios que inserta Tab en la consola.
    pub tab_width: usize,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self { tab_width: 2 }
    }
}

/// Busca `file` en: `$<env_var>`, `$XDG_CONFIG_HOME/mysis/`, `~/.config/mysis/`
/// y `$MYSIS_STATE_DIR/`.
pub fn config_candidates(file: &str, env_var: &str) -> Vec<PathBuf> {
    if let Some(p) = env::var_os(env_var) {
        return vec![PathBuf::from(p)];
    }
    let mut out = Vec::new();
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME") {
        out.push(PathBuf::from(dir).join("mysis").join(file));
    } else if let Some(home) = env::var_os("HOME") {
        out.push(PathBuf::from(home).join(".config").join("mysis").join(file));
    }
    out.push(crate::core::paths::state_dir().join(file));
    out
}

impl Config {
    /// Rutas candidatas en orden de precedencia.
    pub fn candidates() -> Vec<PathBuf> {
        config_candidates("config.toml", "MYSIS_CONFIG")
    }

    /// Lee el primer archivo existente; si no hay o está roto, defaults.
    pub fn load() -> Self {
        for path in Self::candidates() {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            match toml::from_str(&text) {
                Ok(config) => return config,
                Err(e) => eprintln!("mysis: config {}: {e}", path.display()),
            }
        }
        Self::default()
    }

    /// Configuración global del proceso (se lee una sola vez).
    pub fn get() -> &'static Config {
        static CONFIG: OnceLock<Config> = OnceLock::new();
        CONFIG.get_or_init(Config::load)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_toml_is_all_defaults() {
        let c: Config = toml::from_str("").unwrap();
        assert_eq!(c.window.font_size, 15.0);
        assert!(c.window.ligatures);
        assert_eq!(c.editor.tab_width, 2);
        assert!(!c.mouse.enabled);
        assert!(c.ark.is_none());
    }

    #[test]
    fn partial_toml_merges_defaults() {
        let c: Config = toml::from_str(
            r#"
ark = "/opt/ark"
rscript = "Rscript-custom"

[mouse]
enabled = true

[window]
font_size = 18.0
ligatures = false
"#,
        )
        .unwrap();
        assert_eq!(c.ark.as_deref(), Some(std::path::Path::new("/opt/ark")));
        assert_eq!(c.rscript.as_deref(), Some("Rscript-custom"));
        assert!(c.mouse.enabled);
        assert_eq!(c.window.font_size, 18.0);
        assert!(!c.window.ligatures);
        // Campos no mencionados conservan su default.
        assert_eq!(c.window.width, 1180.0);
        assert_eq!(c.editor.tab_width, 2);
    }
}
