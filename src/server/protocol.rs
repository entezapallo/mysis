//! Protocolo binario cliente↔server por Unix socket.
//! Mensajes framed: `u32 LE` longitud + payload postcard.
//! JSONL queda solo para `--trace-jsonl` (debug explícito).

use std::io::{Read, Write};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

pub const PROTO_VERSION: u32 = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyCode {
    Char(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Backspace,
    Delete,
    Insert,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    Key { code: KeyCode, mods: Mods },
    Paste(String),
    Resize { width: u16, height: u16 },
    Focus(bool),
    Mouse {
        action: MouseAction,
        row: u16,
        col: u16,
        mods: Mods,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseAction {
    Down(MouseButton),
    Up(MouseButton),
    Drag(MouseButton),
    Moved,
    ScrollUp,
    ScrollDown,
    ScrollLeft,
    ScrollRight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    #[default]
    Reset,
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    Gray,
    DarkGray,
    LightRed,
    LightGreen,
    LightYellow,
    LightBlue,
    LightMagenta,
    LightCyan,
    White,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub reversed: bool,
    pub dim: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellPatch {
    pub symbol: String,
    pub style: Style,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub x: u16,
    pub y: u16,
    pub cells: Vec<CellPatch>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramePatch {
    pub width: u16,
    pub height: u16,
    pub full: bool,
    pub runs: Vec<Run>,
    pub cursor: Option<(u16, u16)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub id: u32,
    pub name: String,
}

/// Capacidades del terminal del cliente (imágenes, tamaño de celda en px).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caps {
    pub images: bool,
    pub cell_px: (u16, u16),
    pub protocol: String,
}

/// Contexto que acompaña a un `Compute`: qué panel del TUI lo pidió y qué
/// había seleccionado el usuario. El kernel no lo interpreta; el server lo usa
/// para decidir cómo mostrar el resultado y qué nombre de objeto recordar.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeContext {
    /// Vista que originó el pedido (`console`, `editor`, `files`, …).
    pub view_tag: String,
    /// Texto seleccionado en el editor, si hay.
    pub selection: Option<String>,
    /// Workspace activo.
    pub workspace: Option<String>,
    /// Posición del cursor en el editor (columna, fila).
    pub cursor_pos: Option<(u32, u32)>,
    /// Si viene, el plot se renderiza a este tamaño exacto (px) en vez de
    /// copiarse del device de Ark.
    pub plot_size: Option<(u32, u32)>,
    /// Metadato libre para consumidores específicos.
    pub extra: Option<String>,
}

/// Resultado estructurado de un `Compute`. Un solo response cubre las tres
/// vistas que antes pedían endpoints propios: `text` (writing/consola),
/// `plot_base64` (plotting) y `df_name` (datastruct/data viewer).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeResult {
    /// Salida de texto de R (print/cat/summary).
    pub text: String,
    /// PNG en base64 si la expresión generó un gráfico.
    pub plot_base64: Option<String>,
    /// Nombre de un data frame/modelo producido, si se pudo determinar.
    pub df_name: Option<String>,
    /// Metadato libre: `ok`, `error: …`, `timeout`, etc.
    pub info: String,
}

/// Plot generado a un tamaño exacto (endpoint `PlotSelected`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlotResult {
    pub png_base64: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub cwd: String,
    /// Nombre puesto con `:session name` (si hay).
    pub name: Option<String>,
    pub clients: u32,
    pub workspaces: Vec<WorkspaceInfo>,
    pub kernel: String,
    pub busy: bool,
    pub plots: usize,
    pub env_rows: usize,
    pub diagnostics: usize,
    pub open_files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Hello {
        proto_version: u32,
        width: u16,
        height: u16,
        term: String,
        caps: Caps,
    },
    Input(InputEvent),
    Resize {
        width: u16,
        height: u16,
    },
    SelectWorkspace {
        ws: u32,
    },
    EnsureWorkspace {
        name: Option<String>,
        preset: Option<String>,
    },
    Run {
        code: String,
    },
    /// Único endpoint de ejecución R con contexto y resultado estructurado.
    Compute {
        expr: String,
        context: ComputeContext,
    },
    /// Plot de un objeto R a un tamaño exacto de panel.
    PlotSelected {
        obj_name: String,
        width: u32,
        height: u32,
    },
    Interrupt,
    RestartKernel,
    OpenFile {
        path: String,
    },
    SaveFile,
    OpenTerminal,
    QueryEnv,
    Detach,
    Kill {
        force: bool,
    },
    List,
    /// El cliente corre dentro de una ventana del modo `--window`.
    SetWindow {
        enabled: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    Welcome {
        proto_version: u32,
        session: String,
        workspaces: Vec<WorkspaceInfo>,
        active_workspace: u32,
    },
    Patch(FramePatch),
    WorkspaceSelected {
        workspace: WorkspaceInfo,
        created: bool,
    },
    SessionInfo(SessionInfo),
    Error(String),
    Bye,
    /// Activa o desactiva la captura de ratón en ese cliente.
    SetMouse(bool),
    /// Abre una ventana nueva para el workspace indicado.
    OpenWindow(u32),
    /// Abre una ventana nueva en el directorio indicado.
    OpenWindowAt(String),
    /// Texto para el portapapeles del sistema (OSC 52).
    Clipboard(String),
    /// Respuesta a un `Compute` (llega por el outbox del cliente).
    Computed(ComputeResult),
    /// Respuesta a un `PlotSelected`.
    PlotRendered(PlotResult),
}

pub fn write_msg<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> Result<()> {
    let bytes = postcard::to_stdvec(msg).context("serializar mensaje")?;
    let len = u32::try_from(bytes.len()).context("mensaje demasiado grande")?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

pub fn read_msg<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> Result<T> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let len = u32::from_le_bytes(header) as usize;
    if len > 64 * 1024 * 1024 {
        bail!("mensaje inválido: {len} bytes");
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    postcard::from_bytes(&buf).context("deserializar mensaje")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello() -> Request {
        Request::Hello {
            proto_version: PROTO_VERSION,
            width: 120,
            height: 40,
            term: "kitty".into(),
            caps: Caps {
                images: false,
                cell_px: (8, 16),
                protocol: "none".into(),
            },
        }
    }

    #[test]
    fn request_roundtrip() {
        let msgs = vec![
            hello(),
            Request::Input(InputEvent::Key {
                code: KeyCode::Char('b'),
                mods: Mods {
                    ctrl: true,
                    ..Default::default()
                },
            }),
            Request::Input(InputEvent::Paste("hola\n".into())),
            Request::Resize {
                width: 80,
                height: 24,
            },
            Request::SelectWorkspace { ws: 2 },
            Request::EnsureWorkspace {
                name: Some("runtime".into()),
                preset: Some("runtime".into()),
            },
            Request::Run {
                code: "1+1".into(),
            },
            Request::Compute {
                expr: "summary(mtcars)".into(),
                context: ComputeContext {
                    view_tag: "console".into(),
                    selection: None,
                    workspace: Some("main".into()),
                    cursor_pos: Some((3, 7)),
                    plot_size: Some((640, 480)),
                    extra: None,
                },
            },
            Request::PlotSelected {
                obj_name: "mtcars".into(),
                width: 640,
                height: 480,
            },
            Request::Interrupt,
            Request::RestartKernel,
            Request::OpenFile {
                path: "script.R".into(),
            },
            Request::SaveFile,
            Request::OpenTerminal,
            Request::QueryEnv,
            Request::Detach,
            Request::Kill { force: true },
            Request::List,
        ];
        for msg in msgs {
            let mut buf = Vec::new();
            write_msg(&mut buf, &msg).unwrap();
            let back: Request = read_msg(&mut buf.as_slice()).unwrap();
            assert_eq!(msg, back);
        }
    }

    #[test]
    fn response_roundtrip() {
        let patch = FramePatch {
            width: 2,
            height: 1,
            full: false,
            runs: vec![Run {
                x: 0,
                y: 0,
                cells: vec![
                    CellPatch {
                        symbol: "a".into(),
                        style: Style {
                            fg: Color::Red,
                            bold: true,
                            ..Default::default()
                        },
                    },
                    CellPatch {
                        symbol: "ñ".into(),
                        style: Style {
                            bg: Color::Rgb(1, 2, 3),
                            ..Default::default()
                        },
                    },
                ],
            }],
            cursor: Some((1, 0)),
        };
        let info = SessionInfo {
            cwd: "/tmp".into(),
            name: Some("proyecto".into()),
            clients: 1,
            workspaces: vec![WorkspaceInfo {
                id: 1,
                name: "main".into(),
            }],
            kernel: "idle".into(),
            busy: false,
            plots: 0,
            env_rows: 0,
            diagnostics: 0,
            open_files: vec!["a.R".into()],
        };
        let msgs = vec![
            Response::Patch(patch),
            Response::SessionInfo(info),
            Response::Error("boom".into()),
            Response::Bye,
            Response::Computed(ComputeResult {
                text: "mpg\n".into(),
                plot_base64: Some("iVBOR".into()),
                df_name: Some("mtcars".into()),
                info: "ok".into(),
            }),
            Response::PlotRendered(PlotResult {
                png_base64: "iVBOR".into(),
                title: "mtcars".into(),
            }),
        ];
        for msg in msgs {
            let mut buf = Vec::new();
            write_msg(&mut buf, &msg).unwrap();
            let back: Response = read_msg(&mut buf.as_slice()).unwrap();
            assert_eq!(msg, back);
        }
    }
}
