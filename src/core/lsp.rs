//! Cliente LSP mínimo para el servidor de Ark.
//!
//! Ark abre un servidor LSP propio cuando el frontend abre el comm `lsp` con
//! `{"ip_address": ...}` (versiones viejas) o `{"client_address": ...}`. Ark
//! responde por iopub el puerto TCP (`server_started`) y desde ahí se habla
//! JSON-RPC con framing `Content-Length`.
//!
//! El `Session` es dueño del estado; este módulo solo escribe mensajes y
//! entrega eventos por canal (el lector corre en su propio hilo).

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

use anyhow::{Context, Result};
use serde_json::{Value, json};

#[derive(Debug)]
pub enum LspEvent {
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: i64,
        result: Value,
        error: Option<Value>,
    },
    /// Request del server al cliente (registerCapability, configuration…).
    ServerRequest {
        id: i64,
        method: String,
        params: Value,
    },
    Closed,
    Error(String),
}

/// Un diagnóstico de LSP (posiciones 0-based, UTF-16 como manda Ark).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub start: usize,
    pub end_line: usize,
    pub end: usize,
    /// 1 error, 2 warning, 3 info, 4 hint.
    pub severity: u8,
    pub message: String,
}

pub struct LspClient {
    writer: TcpStream,
    next_id: i64,
    pub rx: mpsc::Receiver<LspEvent>,
    /// URIs de documentos abiertos → versión.
    pub versions: HashMap<String, i32>,
}

impl LspClient {
    pub fn connect(port: u16) -> Result<Self> {
        let stream = TcpStream::connect(("127.0.0.1", port))
            .with_context(|| format!("conectar LSP en 127.0.0.1:{port}"))?;
        stream.set_nodelay(true).ok();
        let reader = stream.try_clone().context("clonar socket LSP")?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("lsp-reader".into())
            .spawn(move || read_loop(reader, tx))
            .context("spawn lector LSP")?;
        Ok(Self {
            writer: stream,
            next_id: 1,
            rx,
            versions: HashMap::new(),
        })
    }

    /// Manda `initialize`; devuelve el id para reconocer la respuesta.
    pub fn initialize(&mut self, root: &Path) -> Result<i64> {
        let root_uri = path_to_uri(root);
        let params = json!({
            "processId": null,
            "clientInfo": {"name": "mysis", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": root_uri,
            "rootPath": root.display().to_string(),
            "capabilities": {
                "textDocument": {
                    "synchronization": {"didSave": true},
                    "publishDiagnostics": {"relatedInformation": false},
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "completion": {"completionItem": {"snippetSupport": false}}
                },
                "workspace": {"workspaceFolders": true}
            },
            "workspaceFolders": [{"uri": path_to_uri(root), "name": "mysis"}]
        });
        self.request("initialize", params)
    }

    pub fn initialized(&mut self) -> Result<()> {
        self.notify("initialized", json!({}))
    }

    pub fn did_open(&mut self, path: &Path, text: &str) -> Result<()> {
        let uri = path_to_uri(path);
        // Varias vistas del mismo archivo: el documento se abre una sola vez.
        if self.versions.contains_key(&uri) {
            return Ok(());
        }
        let version = 1;
        self.versions.insert(uri.clone(), version);
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {
                "uri": uri,
                "languageId": language_id(path),
                "version": version,
                "text": text,
            }}),
        )
    }

    pub fn did_change(&mut self, path: &Path, text: &str) -> Result<()> {
        let uri = path_to_uri(path);
        let Some(version) = self.versions.get_mut(&uri) else {
            return self.did_open(path, text);
        };
        *version += 1;
        let version = *version;
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri, "version": version},
                "contentChanges": [{"text": text}],
            }),
        )
    }

    pub fn did_save(&mut self, path: &Path) -> Result<()> {
        self.notify(
            "textDocument/didSave",
            json!({"textDocument": {"uri": path_to_uri(path)}}),
        )
    }

    pub fn did_close(&mut self, path: &Path) -> Result<()> {
        let uri = path_to_uri(path);
        self.versions.remove(&uri);
        self.notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri}}),
        )
    }

    pub fn respond(&mut self, id: i64, result: Value) -> Result<()> {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    pub fn hover(&mut self, path: &Path, line: u32, col: u32) -> Result<i64> {
        self.request(
            "textDocument/hover",
            json!({
                "textDocument": {"uri": path_to_uri(path)},
                "position": {"line": line, "character": col},
            }),
        )
    }

    pub fn definition(&mut self, path: &Path, line: u32, col: u32) -> Result<i64> {
        self.request(
            "textDocument/definition",
            json!({
                "textDocument": {"uri": path_to_uri(path)},
                "position": {"line": line, "character": col},
            }),
        )
    }

    pub fn completion(&mut self, path: &Path, line: u32, col: u32) -> Result<i64> {
        self.request(
            "textDocument/completion",
            json!({
                "textDocument": {"uri": path_to_uri(path)},
                "position": {"line": line, "character": col},
                "context": {"triggerKind": 1},
            }),
        )
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<i64> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        Ok(id)
    }

    fn send(&mut self, msg: Value) -> Result<()> {
        let body = msg.to_string();
        write!(self.writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)
            .context("escribir mensaje LSP")
    }
}

fn read_loop(stream: TcpStream, tx: mpsc::Sender<LspEvent>) {
    let mut reader = BufReader::new(stream);
    loop {
        let msg = match read_message(&mut reader) {
            Ok(Some(msg)) => msg,
            Ok(None) => {
                let _ = tx.send(LspEvent::Closed);
                return;
            }
            Err(e) => {
                let _ = tx.send(LspEvent::Error(e.to_string()));
                return;
            }
        };
        let event = match (msg.get("id").and_then(Value::as_i64), msg.get("method")) {
            (Some(id), Some(method)) => LspEvent::ServerRequest {
                id,
                method: method.as_str().unwrap_or_default().to_string(),
                params: msg.get("params").cloned().unwrap_or(Value::Null),
            },
            (Some(id), None) => LspEvent::Response {
                id,
                result: msg.get("result").cloned().unwrap_or(Value::Null),
                error: msg.get("error").cloned(),
            },
            (None, Some(method)) => LspEvent::Notification {
                method: method.as_str().unwrap_or_default().to_string(),
                params: msg.get("params").cloned().unwrap_or(Value::Null),
            },
            _ => continue,
        };
        if tx.send(event).is_err() {
            return;
        }
    }
}

fn read_message(reader: &mut BufReader<TcpStream>) -> Result<Option<Value>> {
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            len = v.trim().parse().ok();
        }
    }
    let Some(len) = len else {
        anyhow::bail!("mensaje LSP sin Content-Length");
    };
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(Some(serde_json::from_slice(&buf)?))
}

pub fn language_id(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("Rmd") | Some("rmd") | Some("qmd") => "rmd",
        _ => "r",
    }
}

/// `file://` + path absoluto con percent-encoding mínimo.
pub fn path_to_uri(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut out = String::from("file://");
    for b in abs.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Inverso de [`path_to_uri`] (para diagnósticos publicados por Ark).
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

/// Extrae `(path, diagnósticos)` de un `textDocument/publishDiagnostics`.
pub fn parse_diagnostics(params: &Value) -> Option<(PathBuf, Vec<Diagnostic>)> {
    let path = uri_to_path(params.get("uri")?.as_str()?)?;
    let mut out = Vec::new();
    for d in params.get("diagnostics")?.as_array()? {
        let range = d.get("range")?;
        let start = range.get("start")?;
        let end = range.get("end")?;
        out.push(Diagnostic {
            line: start.get("line")?.as_u64()? as usize,
            start: start.get("character")?.as_u64()? as usize,
            end_line: end.get("line")?.as_u64()? as usize,
            end: end.get("character")?.as_u64()? as usize,
            severity: d.get("severity").and_then(Value::as_u64).unwrap_or(1) as u8,
            message: d
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }
    Some((path, out))
}

/// Todos los diagnósticos aplanados y ordenados por archivo, línea y columna.
pub fn flatten_diagnostics(
    diagnostics: &std::collections::HashMap<PathBuf, Vec<Diagnostic>>,
) -> Vec<(PathBuf, Diagnostic)> {
    let mut paths: Vec<&PathBuf> = diagnostics.keys().collect();
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let mut items = diagnostics[path].clone();
        items.sort_by_key(|d| (d.line, d.start));
        for d in items {
            out.push((path.clone(), d));
        }
    }
    out
}

/// Extrae (path, línea, columna) de un `Location`, `Location[]` o `LocationLink`.
pub fn parse_location(result: &Value) -> Option<(PathBuf, u32, u32)> {
    let loc = match result {
        Value::Array(items) => items.first()?,
        v => v,
    };
    if loc.is_null() {
        return None;
    }
    let (uri, range) = match (loc.get("targetUri"), loc.get("targetRange")) {
        (Some(uri), Some(range)) => (uri, range),
        _ => (loc.get("uri")?, loc.get("range")?),
    };
    let path = uri_to_path(uri.as_str()?)?;
    let start = range.get("start")?;
    Some((
        path,
        start.get("line")?.as_u64()? as u32,
        start.get("character")?.as_u64()? as u32,
    ))
}

/// Texto plano de un `Hover.contents` (MarkupContent, string o array).
pub fn hover_text(result: &Value) -> Option<String> {
    let contents = result.get("contents")?;
    let text = match contents {
        Value::String(s) => s.clone(),
        Value::Object(o) => o.get("value")?.as_str()?.to_string(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| match i {
                Value::String(s) => Some(s.clone()),
                Value::Object(o) => o.get("value")?.as_str().map(str::to_string),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub insert: String,
    pub detail: String,
}

/// Items de un `Completion` (array o `CompletionList`).
pub fn completion_items(result: &Value) -> Vec<CompletionItem> {
    let items = result
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| result.as_array());
    let Some(items) = items else {
        return Vec::new();
    };
    items
        .iter()
        .take(200)
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_string();
            let insert = item
                .get("insertText")
                .and_then(Value::as_str)
                .unwrap_or(&label)
                .to_string();
            let detail = item
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Some(CompletionItem {
                label,
                insert,
                detail,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_roundtrip_escapes_spaces() {
        let p = Path::new("/tmp/dir con espacio/a.R");
        let uri = path_to_uri(p);
        assert!(uri.starts_with("file:///tmp/dir%20con%20espacio/"));
        assert_eq!(uri_to_path(&uri).unwrap(), p);
    }

    #[test]
    fn parses_diagnostics_notification() {
        let params = json!({
            "uri": "file:///tmp/a.R",
            "diagnostics": [{
                "range": {"start": {"line": 1, "character": 2},
                          "end": {"line": 1, "character": 5}},
                "severity": 2,
                "message": "no existe"
            }]
        });
        let (path, diags) = parse_diagnostics(&params).unwrap();
        assert_eq!(path, PathBuf::from("/tmp/a.R"));
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].line, 1);
        assert_eq!(diags[0].end, 5);
        assert_eq!(diags[0].severity, 2);
    }

    #[test]
    fn parses_definition_locations() {
        let single = json!({
            "uri": "file:///tmp/a.R",
            "range": {"start": {"line": 2, "character": 4}, "end": {"line": 2, "character": 6}}
        });
        assert_eq!(
            parse_location(&single),
            Some((PathBuf::from("/tmp/a.R"), 2, 4))
        );
        let list = json!([single]);
        assert_eq!(
            parse_location(&list),
            Some((PathBuf::from("/tmp/a.R"), 2, 4))
        );
        let link = json!({
            "targetUri": "file:///tmp/b.R",
            "targetRange": {"start": {"line": 0, "character": 1}, "end": {"line": 0, "character": 2}},
            "targetSelectionRange": {"start": {"line": 0, "character": 1}, "end": {"line": 0, "character": 2}}
        });
        assert_eq!(
            parse_location(&link),
            Some((PathBuf::from("/tmp/b.R"), 0, 1))
        );
        assert_eq!(parse_location(&json!(null)), None);
    }

    #[test]
    fn hover_accepts_markup_and_string() {
        assert_eq!(
            hover_text(&json!({"contents": {"kind": "plaintext", "value": "x <- 1"}})),
            Some("x <- 1".into())
        );
        assert_eq!(hover_text(&json!({"contents": "hola"})), Some("hola".into()));
        assert_eq!(hover_text(&json!({"contents": {"kind": "markdown", "value": " "}})), None);
    }

    #[test]
    fn completion_accepts_list_and_array() {
        let list = json!({"items": [{"label": "mean", "insertText": "mean()", "detail": "base"}]});
        assert_eq!(completion_items(&list)[0].insert, "mean()");
        let arr = json!([{"label": "sum"}]);
        assert_eq!(completion_items(&arr)[0].insert, "sum");
    }
}
