//! Tema de colores en `theme.toml`.
//!
//! Se busca en el mismo orden que `config.toml` (ver `core::config`), con
//! `$MYSIS_THEME` como override explícito. Colores: `#rrggbb` o nombres ANSI
//! (`default`, `black`, `red`, `lightgreen`, `darkgray`, ...).

use std::{fs, path::PathBuf, sync::OnceLock};

use ratatui::style::Color;
use serde::{Deserialize, Deserializer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeColor(pub Color);

impl<'de> Deserialize<'de> for ThemeColor {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        parse_color(&text).map(ThemeColor).map_err(serde::de::Error::custom)
    }
}

/// Acepta `#rrggbb` o un nombre ANSI.
pub fn parse_color(text: &str) -> Result<Color, String> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        if hex.len() != 6 {
            return Err(format!("color hex inválido: {text}"));
        }
        let channel = |i: usize| {
            u8::from_str_radix(&hex[i..i + 2], 16)
                .map_err(|_| format!("color hex inválido: {text}"))
        };
        return Ok(Color::Rgb(channel(0)?, channel(2)?, channel(4)?));
    }
    Ok(match text.to_ascii_lowercase().as_str() {
        "default" | "reset" => Color::Reset,
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" => Color::Magenta,
        "cyan" => Color::Cyan,
        "gray" | "grey" => Color::Gray,
        "darkgray" | "darkgrey" => Color::DarkGray,
        "lightred" => Color::LightRed,
        "lightgreen" => Color::LightGreen,
        "lightyellow" => Color::LightYellow,
        "lightblue" => Color::LightBlue,
        "lightmagenta" => Color::LightMagenta,
        "lightcyan" => Color::LightCyan,
        "white" => Color::White,
        other => return Err(format!("color desconocida: {other}")),
    })
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Theme {
    pub fg: ThemeColor,
    pub bg: ThemeColor,
    pub accent: ThemeColor,
    pub border: ThemeColor,
    pub border_focused: ThemeColor,
    pub muted: ThemeColor,
    pub mode_normal: ThemeColor,
    pub mode_interact: ThemeColor,
    pub mode_visual: ThemeColor,
    pub taskbar_active: ThemeColor,
    pub error: ThemeColor,
    pub warning: ThemeColor,
    pub success: ThemeColor,
    pub info: ThemeColor,
    pub prompt: ThemeColor,
    pub editor_cursor: ThemeColor,
    pub editor_selection: ThemeColor,
    /// Coloreo de código R.
    pub string: ThemeColor,
    pub number: ThemeColor,
    pub constant: ThemeColor,
    pub keyword: ThemeColor,
    pub comment: ThemeColor,
    pub date: ThemeColor,
    pub na: ThemeColor,
}

impl Default for Theme {
    fn default() -> Self {
        let c = |name: &str| ThemeColor(parse_color(name).unwrap());
        Self {
            fg: c("default"),
            bg: c("default"),
            accent: c("yellow"),
            border: c("darkgray"),
            border_focused: c("yellow"),
            muted: c("darkgray"),
            mode_normal: c("blue"),
            mode_interact: c("green"),
            mode_visual: c("magenta"),
            taskbar_active: c("darkgray"),
            error: c("lightred"),
            warning: c("yellow"),
            success: c("lightgreen"),
            info: c("lightcyan"),
            prompt: c("lightgreen"),
            editor_cursor: c("reset"),
            editor_selection: c("darkgray"),
            string: c("lightgreen"),
            number: c("lightcyan"),
            constant: c("lightmagenta"),
            keyword: c("yellow"),
            comment: c("darkgray"),
            date: c("lightmagenta"),
            na: c("darkgray"),
        }
    }
}

impl Theme {
    pub fn candidates() -> Vec<PathBuf> {
        crate::core::config::config_candidates("theme.toml", "MYSIS_THEME")
    }

    pub fn load() -> Self {
        for path in Self::candidates() {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            match toml::from_str(&text) {
                Ok(theme) => return theme,
                Err(e) => eprintln!("mysis: theme {}: {e}", path.display()),
            }
        }
        Self::default()
    }

    pub fn get() -> &'static Theme {
        static THEME: OnceLock<Theme> = OnceLock::new();
        THEME.get_or_init(Theme::load)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_names() {
        assert_eq!(parse_color("#ff8800").unwrap(), Color::Rgb(255, 136, 0));
        assert_eq!(parse_color("LightGreen").unwrap(), Color::LightGreen);
        assert_eq!(parse_color("default").unwrap(), Color::Reset);
        assert!(parse_color("#zz0000").is_err());
        assert!(parse_color("nope").is_err());
    }

    #[test]
    fn partial_theme_keeps_defaults() {
        let t: Theme = toml::from_str("border_focused = \"#00aaff\"\nmuted = \"cyan\"\n").unwrap();
        assert_eq!(t.border_focused.0, Color::Rgb(0, 170, 255));
        assert_eq!(t.muted.0, Color::Cyan);
        // No mencionados: defaults.
        assert_eq!(t.border.0, Color::DarkGray);
        assert_eq!(t.prompt.0, Color::LightGreen);
    }
}
