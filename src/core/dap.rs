//! Cliente DAP mínimo para el servidor de debug de Ark.
//!
//! Ark registra el server comm `ark_dap`. Al abrirlo con
//! `{"ip_address": "127.0.0.1"}` Ark responde por iopub `server_started` con el
//! puerto TCP, y desde ahí se habla Debug Adapter Protocol con framing
//! `Content-Length`, igual que el LSP pero con mensajes `request`/`response`/
//! `event` en vez de JSON-RPC.
//!
//! El `Session` es dueño del estado; este módulo solo escribe mensajes y
//! entrega eventos por canal (el lector corre en su propio hilo).

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::PathBuf,
    sync::mpsc,
    thread,
};

use anyhow::{Context, Result};
use serde_json::{Value, json};

#[derive(Debug)]
pub enum DapEvent {
    Response {
        request_seq: i64,
        command: String,
        success: bool,
        body: Value,
        message: Option<String>,
    },
    Event {
        event: String,
        body: Value,
    },
    Closed,
    Error(String),
}

/// Un frame del stack de R (líneas y columnas 1-based, como manda DAP).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StackFrame {
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub name: String,
    pub reference: i64,
    pub expensive: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub kind: String,
    pub reference: i64,
}

pub struct DapClient {
    writer: TcpStream,
    next_seq: i64,
    pub rx: mpsc::Receiver<DapEvent>,
}

impl DapClient {
    pub fn connect(port: u16) -> Result<Self> {
        let stream = TcpStream::connect(("127.0.0.1", port))
            .with_context(|| format!("conectar DAP en 127.0.0.1:{port}"))?;
        stream.set_nodelay(true).ok();
        let reader = stream.try_clone().context("clonar socket DAP")?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("dap-reader".into())
            .spawn(move || read_loop(reader, tx))
            .context("spawn lector DAP")?;
        Ok(Self {
            writer: stream,
            next_seq: 1,
            rx,
        })
    }

    pub fn initialize(&mut self) -> Result<i64> {
        self.request(
            "initialize",
            json!({
                "clientID": "mysis",
                "clientName": "Mysis",
                "adapterID": "ark",
                "pathFormat": "path",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "supportsVariableType": true,
                "supportsVariablePaging": false,
                "supportsRunInTerminalRequest": false,
            }),
        )
    }

    pub fn attach(&mut self) -> Result<i64> {
        self.request("attach", json!({}))
    }

    pub fn configuration_done(&mut self) -> Result<i64> {
        // Sin `arguments`: el dap crate no acepta `{}` acá y cierra la conexión.
        self.request_no_args("configurationDone")
    }

    pub fn set_exception_breakpoints(&mut self, filters: &[&str]) -> Result<i64> {
        self.request("setExceptionBreakpoints", json!({ "filters": filters }))
    }

    /// `lines` son 1-based (las mismas líneas del editor).
    pub fn set_breakpoints(&mut self, path: &PathBuf, lines: &[usize]) -> Result<i64> {
        let breakpoints: Vec<Value> = lines.iter().map(|l| json!({ "line": l })).collect();
        self.request(
            "setBreakpoints",
            json!({
                "source": { "path": path.display().to_string(), "name": path.file_name()
                    .and_then(|n| n.to_str()).unwrap_or("script.R") },
                "breakpoints": breakpoints,
                "lines": lines,
                "sourceModified": false,
            }),
        )
    }

    pub fn continue_(&mut self, thread_id: i64) -> Result<i64> {
        self.request("continue", json!({ "threadId": thread_id }))
    }

    pub fn next(&mut self, thread_id: i64) -> Result<i64> {
        self.request("next", json!({ "threadId": thread_id }))
    }

    pub fn step_in(&mut self, thread_id: i64) -> Result<i64> {
        self.request("stepIn", json!({ "threadId": thread_id }))
    }

    pub fn step_out(&mut self, thread_id: i64) -> Result<i64> {
        self.request("stepOut", json!({ "threadId": thread_id }))
    }

    pub fn pause(&mut self, thread_id: i64) -> Result<i64> {
        self.request("pause", json!({ "threadId": thread_id }))
    }

    pub fn stack_trace(&mut self, thread_id: i64) -> Result<i64> {
        self.request(
            "stackTrace",
            json!({ "threadId": thread_id, "startFrame": 0, "levels": 50 }),
        )
    }

    pub fn scopes(&mut self, frame_id: i64) -> Result<i64> {
        self.request("scopes", json!({ "frameId": frame_id }))
    }

    pub fn variables(&mut self, reference: i64) -> Result<i64> {
        self.request(
            "variables",
            json!({ "variablesReference": reference }),
        )
    }

    pub fn evaluate(&mut self, expression: &str, frame_id: Option<i64>) -> Result<i64> {
        let mut args = json!({ "expression": expression, "context": "repl" });
        if let Some(frame) = frame_id {
            args["frameId"] = json!(frame);
        }
        self.request("evaluate", args)
    }

    pub fn disconnect(&mut self, terminate: bool) -> Result<i64> {
        self.request(
            "disconnect",
            json!({ "terminateDebuggee": terminate, "restart": false }),
        )
    }

    pub fn request_no_args(&mut self, command: &str) -> Result<i64> {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.send(json!({
            "seq": seq,
            "type": "request",
            "command": command,
        }))?;
        Ok(seq)
    }

    pub fn request(&mut self, command: &str, arguments: Value) -> Result<i64> {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.send(json!({
            "seq": seq,
            "type": "request",
            "command": command,
            "arguments": arguments,
        }))?;
        Ok(seq)
    }

    fn send(&mut self, msg: Value) -> Result<()> {
        let body = msg.to_string();
        write!(self.writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)
            .context("escribir mensaje DAP")
    }
}

fn read_loop(stream: TcpStream, tx: mpsc::Sender<DapEvent>) {
    let mut reader = BufReader::new(stream);
    loop {
        let msg = match read_message(&mut reader) {
            Ok(Some(msg)) => msg,
            Ok(None) => {
                let _ = tx.send(DapEvent::Closed);
                return;
            }
            Err(e) => {
                let _ = tx.send(DapEvent::Error(e.to_string()));
                return;
            }
        };
        let event = match msg.get("type").and_then(Value::as_str) {
            Some("response") => DapEvent::Response {
                request_seq: msg.get("request_seq").and_then(Value::as_i64).unwrap_or(0),
                command: msg
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                success: msg.get("success").and_then(Value::as_bool).unwrap_or(false),
                body: msg.get("body").cloned().unwrap_or(Value::Null),
                message: msg.get("message").and_then(Value::as_str).map(str::to_string),
            },
            Some("event") => DapEvent::Event {
                event: msg
                    .get("event")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                body: msg.get("body").cloned().unwrap_or(Value::Null),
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
            // Ark deja una línea en blanco después del body; se ignora hasta
            // tener los headers del mensaje siguiente.
            if len.is_some() {
                break;
            }
            continue;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            len = v.trim().parse().ok();
        }
    }
    let Some(len) = len else {
        anyhow::bail!("mensaje DAP sin Content-Length");
    };
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(Some(serde_json::from_slice(&buf)?))
}

pub fn parse_frames(body: &Value) -> Vec<StackFrame> {
    let Some(frames) = body.get("stackFrames").and_then(Value::as_array) else {
        return Vec::new();
    };
    frames
        .iter()
        .filter_map(|f| {
            let source = f.get("source");
            Some(StackFrame {
                id: f.get("id")?.as_i64()?,
                name: f
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
                path: source
                    .and_then(|s| s.get("path"))
                    .and_then(Value::as_str)
                    .map(PathBuf::from),
                line: f.get("line").and_then(Value::as_u64).unwrap_or(1) as usize,
                column: f.get("column").and_then(Value::as_u64).unwrap_or(1) as usize,
            })
        })
        .collect()
}

pub fn parse_scopes(body: &Value) -> Vec<Scope> {
    let Some(scopes) = body.get("scopes").and_then(Value::as_array) else {
        return Vec::new();
    };
    scopes
        .iter()
        .filter_map(|s| {
            Some(Scope {
                name: s.get("name")?.as_str()?.to_string(),
                reference: s.get("variablesReference")?.as_i64()?,
                expensive: s
                    .get("expensive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

pub fn parse_variables(body: &Value) -> Vec<Variable> {
    let Some(vars) = body.get("variables").and_then(Value::as_array) else {
        return Vec::new();
    };
    vars.iter()
        .filter_map(|v| {
            Some(Variable {
                name: v.get("name")?.as_str()?.to_string(),
                value: v
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                kind: v
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                reference: v
                    .get("variablesReference")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            })
        })
        .collect()
}

/// `(reason, threadId)` de un evento `stopped`.
pub fn parse_stopped(body: &Value) -> (String, i64) {
    (
        body.get("reason")
            .and_then(Value::as_str)
            .unwrap_or("breakpoint")
            .to_string(),
        body.get("threadId")
            .and_then(Value::as_i64)
            .unwrap_or(1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn framing_roundtrip_against_fake_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Leer el request del cliente.
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = None;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end();
                if line.is_empty() {
                    break;
                }
                if let Some(v) = line.strip_prefix("Content-Length:") {
                    len = Some(v.trim().parse::<usize>().unwrap());
                }
            }
            let mut buf = vec![0u8; len.unwrap()];
            reader.read_exact(&mut buf).unwrap();
            let req: Value = serde_json::from_slice(&buf).unwrap();
            assert_eq!(req["command"], "initialize");
            // Responder.
            let body = json!({
                "seq": 1, "type": "response", "request_seq": req["seq"],
                "success": true, "command": "initialize",
                "body": {"supportsConfigurationDoneRequest": true}
            })
            .to_string();
            write!(stream, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
            // Y mandar un evento initialized.
            let ev = json!({"seq": 2, "type": "event", "event": "initialized", "body": {}}).to_string();
            write!(stream, "Content-Length: {}\r\n\r\n{}", ev.len(), ev).unwrap();
            stream.flush().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
        });

        let mut client = DapClient::connect(port).unwrap();
        let seq = client.initialize().unwrap();
        assert_eq!(seq, 1);
        match client.rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap() {
            DapEvent::Response {
                request_seq,
                command,
                success,
                body,
                ..
            } => {
                assert_eq!(request_seq, 1);
                assert_eq!(command, "initialize");
                assert!(success);
                assert_eq!(body["supportsConfigurationDoneRequest"], true);
            }
            other => panic!("esperaba response, llegó {other:?}"),
        }
        match client.rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap() {
            DapEvent::Event { event, .. } => assert_eq!(event, "initialized"),
            other => panic!("esperaba event, llegó {other:?}"),
        }
        server.join().unwrap();
    }

    #[test]
    fn parses_stack_frames() {
        let body = json!({"stackFrames": [
            {"id": 11, "name": "f()", "source": {"path": "/tmp/a.R"}, "line": 3, "column": 0},
            {"id": 12, "name": "g()", "line": 9, "column": 0},
        ]});
        let frames = parse_frames(&body);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].id, 11);
        assert_eq!(frames[0].path, Some(PathBuf::from("/tmp/a.R")));
        assert_eq!(frames[0].line, 3);
        assert_eq!(frames[1].path, None);
    }

    #[test]
    fn parses_scopes_and_variables() {
        let scopes = parse_scopes(&json!({"scopes": [
            {"name": "Locals", "variablesReference": 1001, "expensive": false}
        ]}));
        assert_eq!(scopes[0].reference, 1001);
        let vars = parse_variables(&json!({"variables": [
            {"name": "x", "value": "1", "type": "double", "variablesReference": 0},
            {"name": "df", "value": "<data.frame>", "type": "data.frame", "variablesReference": 42},
        ]}));
        assert_eq!(vars.len(), 2);
        assert_eq!(vars[1].reference, 42);
        assert_eq!(vars[1].kind, "data.frame");
    }

    #[test]
    fn parses_stopped_event() {
        let (reason, thread) = parse_stopped(&json!({"reason": "breakpoint", "threadId": 7}));
        assert_eq!(reason, "breakpoint");
        assert_eq!(thread, 7);
    }
}
