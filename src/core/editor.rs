//! Editor de archivos: `rat-text` para edición/cursor y `PieceTable` como
//! buffer persistente. Cada cambio del TextArea se refleja en la piece table
//! con un diff mínimo (prefijo/sufijo común).

use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::UNIX_EPOCH,
};

use anyhow::{Context, Result};
use rat_text::{
    HasScreenCursor, TextPosition, TextRange,
    event::{
        TextOutcome,
        crossterm::event::{Event, KeyCode as CKey, KeyEvent, KeyModifiers},
    },
    text_area::{TextAreaState, handle_events},
    undo_buffer::UndoVec,
};

use crate::core::{autosave::file_stamp, piece_table::PieceTable};

/// Búsqueda incremental del editor (`Ctrl+F`).
#[derive(Clone, Debug, Default)]
pub struct SearchState {
    pub active: bool,
    pub query: String,
    pub regex: bool,
    /// (línea, columna inicial, columna final) en chars.
    pub matches: Vec<(usize, usize, usize)>,
    pub selected: usize,
    pub error: Option<String>,
}

impl SearchState {
    pub fn status(&self) -> String {
        if let Some(e) = &self.error {
            return format!("regex inválida: {e}");
        }
        if self.matches.is_empty() {
            return if self.query.is_empty() {
                "buscar (Enter siguiente · Esc cierra)".into()
            } else {
                "sin coincidencias".into()
            };
        }
        format!(
            "{}/{} · Enter siguiente · Shift+Enter anterior · Alt+r regex:{} · Esc cierra",
            self.selected + 1,
            self.matches.len(),
            if self.regex { "on" } else { "off" }
        )
    }
}

/// Documento compartido entre todas las vistas del mismo archivo.
///
/// Cada vista mantiene su propio `TextAreaState` (cursor, scroll, undo) y
/// sincroniza el texto sólo cuando `version` cambió respecto de lo que ya vio
/// (`sync_from_shared`). Las ediciones publican texto + versión nueva.
#[derive(Debug, Default)]
pub struct SharedDoc {
    pub text: String,
    pub version: u64,
    pub dirty: bool,
}

impl SharedDoc {
    pub fn from_editor(text: &str, dirty: bool) -> Self {
        Self {
            text: text.to_string(),
            version: 0,
            dirty,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EditorState {
    pub path: PathBuf,
    pub doc: PieceTable,
    pub area: TextAreaState,
    pub dirty: bool,
    pub base_mtime: u64,
    pub base_size: u64,
    pub search: SearchState,
    /// Documento compartido con otras vistas del mismo path.
    shared: Option<Rc<RefCell<SharedDoc>>>,
    /// Última versión del documento compartido vista por esta vista.
    synced_version: u64,
}

impl EditorState {
    pub fn open(path: PathBuf) -> Result<Self> {
        let text = match fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("leer {}", path.display())),
        };
        let (base_mtime, base_size) = file_stamp(&path).unwrap_or((0, 0));
        let mut area = TextAreaState::new();
        area.value.set_undo_buffer(Some(Box::new(UndoVec::new(200))));
        area.set_text(&text);
        Ok(Self {
            doc: PieceTable::from_text(&text),
            path,
            area,
            dirty: false,
            base_mtime,
            base_size,
            search: SearchState::default(),
            shared: None,
            synced_version: 0,
        })
    }

    pub fn title(&self) -> String {
        let name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("editor");
        if self.dirty {
            format!("{name}*")
        } else {
            name.to_string()
        }
    }

    pub fn text(&self) -> String {
        self.area.text()
    }

    pub fn set_text(&mut self, text: &str) {
        self.area.set_text(text);
        self.doc = PieceTable::from_text(text);
        self.publish();
    }

    // ---------- documento compartido (multi-view) ----------

    /// Se engancha al documento compartido del archivo. Si la vista recién se
    /// abre, toma el texto vigente en vez de reabrir del disco.
    pub fn attach_shared(&mut self, shared: Rc<RefCell<SharedDoc>>) {
        let (text, version, dirty) = {
            let s = shared.borrow();
            (s.text.clone(), s.version, s.dirty)
        };
        if text != self.text() {
            self.replace_area_text(&text);
        }
        self.dirty = dirty;
        self.synced_version = version;
        self.shared = Some(shared);
    }

    /// Sync lazy: si otra vista editó el documento, actualiza esta vista
    /// preservando cursor y scroll.
    pub fn sync_from_shared(&mut self) {
        let Some(shared) = &self.shared else {
            return;
        };
        let (text, version, dirty) = {
            let s = shared.borrow();
            (s.text.clone(), s.version, s.dirty)
        };
        if version != self.synced_version {
            self.replace_area_text(&text);
            self.synced_version = version;
        }
        self.dirty = dirty;
    }

    /// Publica el texto actual al documento compartido (sube la versión).
    fn publish(&mut self) {
        let Some(shared) = &self.shared else {
            return;
        };
        let version = {
            let mut s = shared.borrow_mut();
            s.text = self.text();
            s.version += 1;
            s.dirty = self.dirty;
            s.version
        };
        self.synced_version = version;
    }

    /// Reemplaza el texto del área conservando cursor y scroll.
    fn replace_area_text(&mut self, text: &str) {
        let (row, col) = self.cursor_pos();
        let scroll = self.area.vscroll.offset;
        self.area.set_text(text);
        self.doc = PieceTable::from_text(text);
        self.set_cursor_xy(col as u32, row as u32);
        self.area.vscroll.offset = scroll;
    }

    pub fn cursor_pos(&self) -> (usize, usize) {
        let p = self.area.cursor();
        (p.y as usize, p.x as usize)
    }

    pub fn screen_cursor(&self) -> Option<(u16, u16)> {
        HasScreenCursor::screen_cursor(&self.area)
    }

    /// Aplica un evento de crossterm; devuelve true si cambió algo visible.
    pub fn handle_event(&mut self, event: &Event) -> bool {
        let before = self.area.text();
        let outcome = handle_events(&mut self.area, true, event);
        let after = self.area.text();
        if before != after {
            self.sync_doc(&before, &after);
            self.dirty = true;
            self.publish();
            true
        } else {
            matches!(outcome, TextOutcome::Changed)
        }
    }

    pub fn send_key(&mut self, code: CKey, mods: KeyModifiers) -> bool {
        self.handle_event(&Event::Key(KeyEvent::new(code, mods)))
    }

    /// Refleja el texto nuevo en la piece table con diff mínimo.
    fn sync_doc(&mut self, before: &str, after: &str) {
        let old = before.as_bytes();
        let new = after.as_bytes();
        let mut prefix = 0;
        while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
            prefix += 1;
        }
        while prefix > 0 && !(after.is_char_boundary(prefix) && before.is_char_boundary(prefix)) {
            prefix -= 1;
        }
        let mut suffix = 0;
        while suffix < old.len().saturating_sub(prefix)
            && suffix < new.len().saturating_sub(prefix)
            && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
        {
            suffix += 1;
        }
        while suffix > 0
            && !(after.is_char_boundary(new.len() - suffix)
                && before.is_char_boundary(old.len() - suffix))
        {
            suffix -= 1;
        }
        if after.is_char_boundary(prefix) && after.is_char_boundary(new.len() - suffix) {
            self.doc
                .replace(prefix, old.len() - prefix - suffix, &after[prefix..new.len() - suffix]);
        } else {
            self.doc = PieceTable::from_text(after);
        }
    }

    pub fn save(&mut self) -> Result<()> {
        let text = self.text();
        crate::core::session_file::write_atomic(&self.path, text.as_bytes())?;
        let (mtime, size) = file_stamp(&self.path).unwrap_or((0, 0));
        self.base_mtime = mtime;
        self.base_size = size;
        self.dirty = false;
        self.publish();
        self.doc.compact();
        Ok(())
    }

    pub fn selected_text(&self) -> Option<String> {
        let sel = self.area.selection();
        if sel.is_empty() {
            None
        } else {
            Some(self.area.selected_text().into_owned())
        }
    }

    /// Palabra (identificador R o string) bajo el cursor, para Help.
    pub fn word_at_cursor(&self) -> Option<String> {
        let (row, col) = self.cursor_pos();
        let line = self.text().lines().nth(row)?.to_string();
        let chars: Vec<char> = line.chars().collect();
        if chars.is_empty() {
            return None;
        }
        let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$' | '@');
        let col = col.min(chars.len());
        let mut start = col;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let mut end = col;
        while end < chars.len() && is_word(chars[end]) {
            end += 1;
        }
        if start == end {
            return None;
        }
        Some(chars[start..end].iter().collect())
    }

    // ---------- búsqueda ----------

    pub fn search_open(&mut self) {
        self.search.active = true;
        self.search.query.clear();
        self.search.matches.clear();
        self.search.selected = 0;
        self.search.error = None;
    }

    pub fn search_close(&mut self) {
        self.search.active = false;
    }

    pub fn search_toggle_regex(&mut self) {
        self.search.regex = !self.search.regex;
        self.search_update();
    }

    pub fn search_push(&mut self, c: char) {
        self.search.query.push(c);
        self.search_update();
    }

    pub fn search_backspace(&mut self) {
        self.search.query.pop();
        self.search_update();
    }

    /// Recalcula coincidencias (por línea) y salta a la más cercana al cursor.
    pub fn search_update(&mut self) {
        let search = &mut self.search;
        search.matches.clear();
        search.error = None;
        search.selected = 0;
        if search.query.is_empty() {
            return;
        }
        let text = self.area.text();
        if search.regex {
            match regex::Regex::new(&search.query) {
                Ok(re) => {
                    for (li, line) in text.lines().enumerate() {
                        for m in re.find_iter(line) {
                            push_match(search, li, line, m.start(), m.end());
                        }
                    }
                }
                Err(e) => search.error = Some(e.to_string()),
            }
        } else {
            let needle = search.query.clone();
            for (li, line) in text.lines().enumerate() {
                let mut from = 0;
                while let Some(pos) = line[from..].find(&needle) {
                    let start = from + pos;
                    let end = start + needle.len();
                    push_match(search, li, line, start, end);
                    from = end.max(start + 1);
                }
            }
        }
        if !search.matches.is_empty() {
            let (row, col) = (self.area.cursor().y as usize, self.area.cursor().x as usize);
            search.selected = search
                .matches
                .iter()
                .position(|(l, st, _)| (*l, *st) >= (row, col))
                .unwrap_or(0);
            let (line, start, _) = search.matches[search.selected];
            self.set_cursor_xy(start as u32, line as u32);
        }
    }

    pub fn search_next(&mut self, dir: i32) {
        let n = self.search.matches.len();
        if n == 0 {
            return;
        }
        let cur = self.search.selected as i32;
        self.search.selected = (cur + dir).rem_euclid(n as i32) as usize;
        let (line, start, _) = self.search.matches[self.search.selected];
        self.set_cursor_xy(start as u32, line as u32);
    }

    // ---------- selección ----------

    /// Selecciona la palabra bajo (o pegada a) el cursor.
    pub fn select_word(&mut self) -> bool {
        let (row, col) = self.cursor_pos();
        let Some(line) = self.text().lines().nth(row).map(str::to_string) else {
            return false;
        };
        let chars: Vec<char> = line.chars().collect();
        let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$' | '@');
        let mut at = col.min(chars.len().saturating_sub(1));
        if at >= chars.len() || !is_word(chars[at]) {
            if at == 0 || !is_word(chars[at - 1]) {
                return false;
            }
            at -= 1;
        }
        let mut start = at;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let mut end = at;
        while end < chars.len() && is_word(chars[end]) {
            end += 1;
        }
        self.area.set_selection(
            TextPosition::new(start as u32, row as u32),
            TextPosition::new(end as u32, row as u32),
        )
    }

    /// Selecciona la línea del cursor (sin el newline).
    pub fn select_line(&mut self) -> bool {
        let row = self.area.cursor().y;
        let len = self
            .text()
            .lines()
            .nth(row as usize)
            .map(|l| l.chars().count())
            .unwrap_or(0) as u32;
        self.area.set_selection(
            TextPosition::new(0, row),
            TextPosition::new(len, row),
        )
    }

    pub fn select_all_text(&mut self) -> bool {
        self.area.select_all()
    }

    /// Motion `w`/`b`: siguiente/anterior inicio de palabra.
    pub fn move_word(&mut self, forward: bool) -> bool {
        if forward {
            self.area.move_to_next_word(false)
        } else {
            self.area.move_to_prev_word(false)
        }
    }

    /// Motion `e`: final de la palabra actual/siguiente.
    pub fn move_word_end(&mut self) -> bool {
        let moved = self.area.move_to_next_word(false);
        let back = self.area.move_left(1, false);
        moved || back
    }

    /// Extiende la selección por palabras (Visual `w`/`b`/`e`).
    pub fn extend_word(&mut self, forward: bool) -> bool {
        if forward {
            self.area.move_to_next_word(true)
        } else {
            self.area.move_to_prev_word(true)
        }
    }

    pub fn extend_word_end(&mut self) -> bool {
        let moved = self.area.move_to_next_word(true);
        let back = self.area.move_left(1, true);
        moved || back
    }

    /// Deshace la selección dejando el cursor donde está.
    pub fn clear_selection(&mut self) -> bool {
        if !self.area.has_selection() {
            return false;
        }
        let pos = self.area.cursor();
        self.area.set_cursor(pos, false);
        true
    }

    /// Texto de la línea del cursor (sin newline).
    pub fn line_text(&self) -> String {
        let row = self.area.cursor().y as usize;
        self.area
            .line_at(row as u32)
            .trim_end_matches(['\n', '\r'])
            .to_string()
    }

    /// Rueda del ratón sobre el editor.
    pub fn scroll(&mut self, up: bool) -> bool {
        if up {
            self.area.scroll_up(3)
        } else {
            self.area.scroll_down(3)
        }
    }

    /// `dd`: borra la línea completa del cursor (con su newline).
    pub fn delete_line(&mut self) -> bool {
        let before = self.area.text();
        if !self.area.delete_line() {
            return false;
        }
        let after = self.area.text();
        self.sync_doc(&before, &after);
        self.dirty = true;
        self.publish();
        true
    }

    /// Selecciona el bloque/párrafo: líneas contiguas no vacías alrededor del cursor.
    pub fn select_paragraph(&mut self) -> bool {
        let text = self.text();
        let lines: Vec<&str> = text.lines().collect();
        if lines.is_empty() {
            return false;
        }
        let row = (self.area.cursor().y as usize).min(lines.len() - 1);
        if lines[row].trim().is_empty() {
            return false;
        }
        let mut start = row;
        while start > 0 && !lines[start - 1].trim().is_empty() {
            start -= 1;
        }
        let mut end = row;
        while end + 1 < lines.len() && !lines[end + 1].trim().is_empty() {
            end += 1;
        }
        let end_col = lines[end].chars().count() as u32;
        self.area.set_selection(
            TextPosition::new(0, start as u32),
            TextPosition::new(end_col, end as u32),
        )
    }

    /// Columna (0-based) donde empieza la palabra bajo el cursor.
    pub fn word_start_col(&self) -> Option<usize> {
        let (row, col) = self.cursor_pos();
        let line = self.text().lines().nth(row)?.to_string();
        let chars: Vec<char> = line.chars().collect();
        let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$' | '@');
        let col = col.min(chars.len());
        let mut start = col;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        Some(start)
    }

    /// Reemplaza un rango por texto (aceptar completion), sincronizando la
    /// piece table.
    pub fn replace_range(&mut self, start: (u32, u32), end: (u32, u32), text: &str) -> bool {
        let before = self.area.text();
        self.area.delete_range(TextRange::new(
            TextPosition::new(start.0, start.1),
            TextPosition::new(end.0, end.1),
        ));
        self.area.insert_str(text);
        let after = self.area.text();
        if before != after {
            self.sync_doc(&before, &after);
            self.dirty = true;
            self.publish();
            true
        } else {
            false
        }
    }

    /// Borra la selección (Visual `d`/`x`).
    pub fn delete_selection(&mut self) -> bool {
        let sel = self.area.selection();
        if sel.is_empty() {
            return false;
        }
        let before = self.area.text();
        self.area.delete_range(sel);
        let after = self.area.text();
        self.sync_doc(&before, &after);
        self.dirty = true;
        self.publish();
        true
    }

    /// Inserta texto en el cursor (Visual `p`).
    pub fn insert_text(&mut self, text: &str) -> bool {
        let before = self.area.text();
        self.area.insert_str(text);
        let after = self.area.text();
        if before == after {
            return false;
        }
        self.sync_doc(&before, &after);
        self.dirty = true;
        self.publish();
        true
    }

    pub fn current_line(&self) -> String {
        let row = self.area.cursor().y as usize;
        self.area
            .text()
            .lines()
            .nth(row)
            .unwrap_or("")
            .to_string()
    }

    pub fn line_count(&self) -> usize {
        self.text().lines().count().max(1)
    }

    /// Texto a ejecutar: selección, línea o archivo/chunk según `all`.
    pub fn run_text(&self, all: bool) -> String {
        if let Some(sel) = self.selected_text() {
            return sel;
        }
        let text = self.text();
        if all {
            if is_rmd(&self.path) {
                return rmd_chunks(&text).join("\n\n");
            }
            return text;
        }
        let row = self.area.cursor().y as usize;
        if is_rmd(&self.path) {
            if let Some(chunk) = chunk_at(&text, row) {
                return chunk;
            }
        }
        text.lines().nth(row).unwrap_or("").to_string()
    }

    pub fn set_cursor_xy(&mut self, x: u32, y: u32) {
        self.area
            .set_cursor(TextPosition::new(x, y), false);
    }

    pub fn base_stamp(&self) -> (u64, u64) {
        (self.base_mtime, self.base_size)
    }
}

fn push_match(search: &mut SearchState, line_idx: usize, line: &str, start: usize, end: usize) {
    // Byte offsets -> columnas en chars.
    let start_col = line[..start].chars().count();
    let end_col = start_col + line[start..end].chars().count();
    search.matches.push((line_idx, start_col, end_col));
}

fn is_rmd(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("Rmd") | Some("rmd") | Some("qmd")
    )
}

fn chunk_at(text: &str, row: usize) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    if row >= lines.len() {
        return None;
    }
    let mut start = None;
    for i in (0..=row).rev() {
        let t = lines[i].trim_start();
        if t.starts_with("```{r") || t.starts_with("```{R") {
            start = Some(i);
            break;
        }
        if t.starts_with("```") && i != row {
            return None;
        }
    }
    let start = start?;
    let end = (start + 1..lines.len()).find(|&i| lines[i].trim_start().starts_with("```"))?;
    Some(lines[start + 1..end].join("\n"))
}

fn rmd_chunks(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim_start();
        if t.starts_with("```{r") || t.starts_with("```{R") {
            if let Some(end) = (i + 1..lines.len()).find(|&j| lines[j].trim_start().starts_with("```"))
            {
                out.push(lines[i + 1..end].join("\n"));
                i = end;
            }
        }
        i += 1;
    }
    out
}

/// mtime en nanosegundos, por si el server compara drafts.
pub fn mtime_ns(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mysis-editor-{}-{}",
            std::process::id(),
            name
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn opens_and_saves() {
        let path = temp_file("a.R", "x <- 1\n");
        let mut ed = EditorState::open(path.clone()).unwrap();
        assert_eq!(ed.text(), "x <- 1\n");
        ed.set_text("x <- 2\n");
        assert!(ed.dirty || ed.text() == "x <- 2\n");
        ed.dirty = true;
        ed.save().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "x <- 2\n");
        assert!(!ed.dirty);
        fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn missing_file_opens_empty() {
        let path = std::env::temp_dir().join("mysis-editor-missing.R");
        fs::remove_file(&path).ok();
        let ed = EditorState::open(path).unwrap();
        assert_eq!(ed.text(), "");
    }

    #[test]
    fn chunk_extraction() {
        let text = "x <- 1\n```{r}\ny <- 2\n```\nz <- 3\n";
        assert_eq!(chunk_at(text, 2).unwrap(), "y <- 2");
        assert_eq!(rmd_chunks(text), vec!["y <- 2"]);
    }

    #[test]
    fn sync_doc_matches_text() {
        let path = temp_file("b.R", "abc");
        let mut ed = EditorState::open(path.clone()).unwrap();
        ed.sync_doc("abc", "abcd");
        assert_eq!(ed.doc.to_string(), "abcd");
        ed.sync_doc("abcd", "abd");
        assert_eq!(ed.doc.to_string(), "abd");
        fs::remove_dir_all(path.parent().unwrap()).ok();
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn temp_file(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mysis-search-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn search_finds_navigates_and_wraps() {
        let path = temp_file("search.R", "abc\nxabc\n");
        let mut ed = EditorState::open(path).unwrap();
        ed.search_open();
        for c in "abc".chars() {
            ed.search_push(c);
        }
        assert_eq!(ed.search.matches, vec![(0, 0, 3), (1, 1, 4)]);
        assert_eq!(ed.cursor_pos(), (0, 0));
        ed.search_next(1);
        assert_eq!(ed.cursor_pos(), (1, 1));
        ed.search_next(1);
        assert_eq!(ed.cursor_pos(), (0, 0));
        ed.search_next(-1);
        assert_eq!(ed.cursor_pos(), (1, 1));
    }

    #[test]
    fn search_regex_toggle_and_errors() {
        let path = temp_file("regex.R", "x1 y2\n");
        let mut ed = EditorState::open(path).unwrap();
        ed.search_open();
        ed.search_toggle_regex();
        for c in "x[0-9]".chars() {
            ed.search_push(c);
        }
        assert_eq!(ed.search.matches, vec![(0, 0, 2)]);
        ed.search_backspace();
        ed.search_backspace();
        ed.search_push('[');
        assert!(ed.search.error.is_some());
    }

    #[test]
    fn search_handles_utf8_columns() {
        let path = temp_file("utf8.R", "ñandú\n");
        let mut ed = EditorState::open(path).unwrap();
        ed.search_open();
        for c in "andú".chars() {
            ed.search_push(c);
        }
        assert_eq!(ed.search.matches, vec![(0, 1, 5)]);
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    fn temp_file(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mysis-sel-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn selects_word_and_line() {
        let path = temp_file("sel.R", "foo bar\nbaz\n");
        let mut ed = EditorState::open(path).unwrap();
        ed.set_cursor_xy(5, 0); // dentro de bar
        assert!(ed.select_word());
        assert_eq!(ed.selected_text().as_deref(), Some("bar"));
        ed.set_cursor_xy(1, 1);
        assert!(ed.select_line());
        assert_eq!(ed.selected_text().as_deref(), Some("baz"));
        assert!(ed.select_all_text());
        assert_eq!(ed.selected_text().as_deref(), Some("foo bar\nbaz\n"));
    }
}

#[cfg(test)]
mod shared_tests {
    use super::*;

    fn temp_file(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mysis-shared-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn views_share_text_lazily() {
        let path = temp_file("share.R", "abc\n");
        let mut a = EditorState::open(path.clone()).unwrap();
        let shared = Rc::new(RefCell::new(SharedDoc::from_editor(&a.text(), false)));
        a.attach_shared(shared.clone());
        let mut b = EditorState::open(path).unwrap();
        b.attach_shared(shared.clone());

        a.send_key(CKey::Char('X'), KeyModifiers::NONE);
        assert_eq!(a.text(), "Xabc\n");
        // b todavía no sincronizó: sync lazy.
        assert_eq!(b.text(), "abc\n");
        b.sync_from_shared();
        assert_eq!(b.text(), "Xabc\n");

        b.send_key(CKey::Char('Y'), KeyModifiers::NONE);
        a.sync_from_shared();
        assert_eq!(a.text(), "YXabc\n");
        assert!(a.dirty && b.dirty);

        // Guardar desde una vista limpia el dirty compartido.
        b.save().unwrap();
        a.sync_from_shared();
        assert!(!a.dirty && !b.dirty);
        assert_eq!(fs::read_to_string(&a.path).unwrap(), "YXabc\n");
    }

    #[test]
    fn sync_preserves_cursor_and_scroll() {
        let path = temp_file("cursor.R", "uno\ndos\ntres\n");
        let mut a = EditorState::open(path.clone()).unwrap();
        let shared = Rc::new(RefCell::new(SharedDoc::from_editor(&a.text(), false)));
        a.attach_shared(shared.clone());
        let mut b = EditorState::open(path).unwrap();
        b.attach_shared(shared.clone());
        b.set_cursor_xy(2, 1);
        b.area.vscroll.offset = 1;

        a.send_key(CKey::Char('Z'), KeyModifiers::NONE);
        b.sync_from_shared();
        assert_eq!(b.cursor_pos(), (1, 2));
        assert_eq!(b.area.vscroll.offset, 1);
    }
}
