//! Navegador de archivos del directorio de la sesión.

use std::path::PathBuf;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub is_dir: bool,
}

pub struct FilesState {
    pub cwd: PathBuf,
    pub entries: Vec<FileEntry>,
    pub selected: usize,
    pub show_hidden: bool,
}

impl FilesState {
    pub fn new(cwd: PathBuf) -> Self {
        let mut s = Self {
            cwd,
            entries: Vec::new(),
            selected: 0,
            show_hidden: false,
        };
        s.reload();
        s
    }

    pub fn display_dir(&self) -> String {
        self.cwd.display().to_string()
    }

    pub fn reload(&mut self) {
        let mut entries = Vec::new();
        if let Ok(read) = std::fs::read_dir(&self.cwd) {
            for e in read.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !self.show_hidden && name.starts_with('.') {
                    continue;
                }
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                entries.push(FileEntry { name, is_dir });
            }
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        self.entries = entries;
        if self.selected >= self.entries.len() {
            self.selected = self.entries.len().saturating_sub(1);
        }
    }

    pub fn select(&mut self, delta: i32) {
        if self.entries.is_empty() {
            return;
        }
        let n = self.entries.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    pub fn selected_entry(&self) -> Option<&FileEntry> {
        self.entries.get(self.selected)
    }

    pub fn selected_path(&self) -> Option<PathBuf> {
        self.selected_entry().map(|e| self.cwd.join(&e.name))
    }

    /// Entra a un directorio o devuelve el archivo seleccionado.
    pub fn enter(&mut self) -> Option<PathBuf> {
        let entry = self.selected_entry()?.clone();
        if entry.is_dir {
            self.cwd = self.cwd.join(&entry.name);
            self.selected = 0;
            self.reload();
            None
        } else {
            Some(self.cwd.join(entry.name))
        }
    }

    pub fn up(&mut self) -> bool {
        match self.cwd.parent() {
            Some(parent) => {
                self.cwd = parent.to_path_buf();
                self.selected = 0;
                self.reload();
                true
            }
            None => false,
        }
    }

    pub fn render(&self, f: &mut Frame, area: Rect) {
        let mut lines = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let style = if i == self.selected {
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else if e.is_dir {
                Style::default().fg(Color::LightBlue)
            } else {
                Style::default()
            };
            let suffix = if e.is_dir { "/" } else { "" };
            lines.push(Line::from(Span::styled(
                format!(" {}{suffix}", e.name),
                style,
            )));
        }
        if lines.is_empty() {
            lines.push(Line::from(" (vacío)"));
        }
        f.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_dirs_first_and_navigates() {
        let dir = std::env::temp_dir().join(format!("mysis-files-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.R"), "1").unwrap();
        std::fs::write(dir.join(".hidden"), "1").unwrap();
        let mut fs = FilesState::new(dir.clone());
        assert_eq!(fs.entries[0].name, "sub");
        assert!(fs.entries[0].is_dir);
        assert!(fs.entries.iter().all(|e| e.name != ".hidden"));
        fs.show_hidden = true;
        fs.reload();
        assert!(fs.entries.iter().any(|e| e.name == ".hidden"));
        // Entrar a sub y volver.
        fs.selected = 0;
        assert!(fs.enter().is_none());
        assert!(fs.cwd.ends_with("sub"));
        assert!(fs.up());
        assert_eq!(fs.cwd, dir);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn enter_on_file_returns_path() {
        let dir = std::env::temp_dir().join(format!("mysis-files2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.R"), "1").unwrap();
        let mut fs = FilesState::new(dir.clone());
        fs.selected = 0;
        assert_eq!(fs.enter(), Some(dir.join("b.R")));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn up_from_root_is_false() {
        let mut fs = FilesState::new(std::path::Path::new("/").to_path_buf());
        assert!(!fs.up());
    }
}
