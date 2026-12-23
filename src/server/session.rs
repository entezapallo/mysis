//! Estado de sesión del server: workspaces con layout de panes, vistas
//! (editor, consola, plots, environment, files, terminal), kernel Ark y
//! persistencia. El server es el único dueño del estado mutable; los clientes
//! son finos (TTY + frames diff).

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    process::{Command as ProcessCommand, Stdio},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use jupyter_protocol::{JupyterMessage, JupyterMessageContent, Media, MediaType};
use rat_text::{
    event::crossterm::event::{
        Event as CEvent, KeyCode as CKey, KeyEvent as CKeyEvent, KeyModifiers as CModifiers,
        MouseButton as CtMouseButton, MouseEvent as CMouseEvent, MouseEventKind as CMouseEventKind,
    },
    text_area::TextArea,
};
use ratatui::{
    Frame, Terminal,
    backend::TestBackend,
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style as TStyle},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Wrap},
};
use uuid::Uuid;

use crate::{
    core::{
        autosave::{self, Draft, file_stamp},
        dap::{self, DapClient, DapEvent},
        editor::{EditorState, SharedDoc},
        input_encode,
        jobs::{Job, JobEvent, JobManager},
        kernel::{KernelEvent, KernelHandle, spawn_kernel},
        lsp::{self, CompletionItem, Diagnostic, LspClient, LspEvent},
        paths::SessionPaths,
        plot::PlotStore,
        commands::CommandsFile,
        session_file::{SavedBreakpoint, SavedCursor, SavedLayout, SavedPane, SavedView, SavedWorkspace, SessionFile},
        theme::Theme,
    },
    engine::{
        frame,
        modal::{Mode, Modal},
    },
    server::{
        protocol::*,
        views::{
            ConsoleState, DataMode, DataViewerState, DebugState, EnvState, FilesState,
            GraveyardState, HelpState, HistoryState, JobsState, PackagesState, TerminalState,
            View, ViewKind, ViewTag, ViewerState, dataviewer as dataviewer_view,
            diagnostics as diagnostics_view, env as env_view, help as help_view,
            packages as packages_view, terminal::ScrollPos,
        },
    },
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KernelState {
    #[default]
    Off,
    Starting,
    Idle,
    Busy,
    InputRequest,
    Dead,
}

impl KernelState {
    fn label(self) -> &'static str {
        match self {
            KernelState::Off => "off",
            KernelState::Starting => "starting",
            KernelState::Idle => "idle",
            KernelState::Busy => "busy",
            KernelState::InputRequest => "input",
            KernelState::Dead => "dead",
        }
    }

    fn busy(self) -> bool {
        matches!(self, KernelState::Busy | KernelState::InputRequest)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueryKind {
    Env,
    Help,
    Packages,
    DataViewer,
}

impl QueryKind {
    /// Timeout como red de seguridad ante un kernel colgado. `installed.packages()`
    /// puede tardar decenas de segundos, por eso Packages tiene más margen.
    fn timeout(self) -> Duration {
        match self {
            QueryKind::Env => Duration::from_secs(5),
            QueryKind::Help => Duration::from_secs(15),
            QueryKind::Packages => Duration::from_secs(60),
            QueryKind::DataViewer => Duration::from_secs(30),
        }
    }
}

/// Qué se esperaba cuando llega una respuesta LSP.
enum LspPending {
    Hover,
    Definition,
    Completion {
        line: u32,
        start_col: u32,
    },
}

/// Qué se esperaba cuando llega una respuesta DAP.
enum DapPending {
    StackTrace,
    Scopes,
    Variables,
    SetBreakpoints { path: PathBuf },
    Other,
}

struct CompletionPopup {
    items: Vec<CompletionItem>,
    selected: usize,
    line: u32,
    start_col: u32,
}

enum Dest {
    Console,
    /// Consulta interna: el snippet R escribe a `path` y el server lo lee al
    /// recibir el reply (Ark puede desordenar iopub).
    Query {
        kind: QueryKind,
        path: PathBuf,
        started: Instant,
    },
    /// Instalación desde CRAN: el snippet escribe `ok|fail` a `path`.
    Install {
        path: PathBuf,
        started: Instant,
    },
    /// `View(expr)`/`:data expr`: al evaluar, abrir el DataViewer de `name`.
    View {
        client: u64,
        name: String,
        started: Instant,
    },
    /// Re-render de un plot a otra resolución; el PNG queda en `path`.
    PlotRerender {
        id: u64,
        path: PathBuf,
        started: Instant,
    },
    /// `Compute`: ejecución R con resultado estructurado para un cliente.
    Compute {
        client: u64,
        path: PathBuf,
        /// PNG de tamaño exacto, si el pedido traía `plot_size`.
        plot_path: Option<PathBuf>,
        text: String,
        plot_base64: Option<String>,
        errored: bool,
        echo: bool,
        /// El kernel ya mandó el ExecuteReply.
        replied: bool,
        /// El kernel ya mandó el Status Idle de esta ejecución (todo su iopub
        /// llegó, incluido el PNG). Se cierra cuando ambos son true.
        idle_seen: bool,
        started: Instant,
    },
    /// `PlotSelected`: PNG del objeto a tamaño exacto en `path`.
    PlotSelected {
        client: u64,
        title: String,
        path: PathBuf,
        started: Instant,
    },
}

pub enum Action {
    None,
    Detach,
    Shutdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDir {
    /// División izquierda/derecha.
    Vertical,
    /// División arriba/abajo.
    Horizontal,
}

#[derive(Clone, Debug)]
pub enum LayoutNode {
    Leaf { pane: PaneId },
    Split {
        dir: SplitDir,
        ratio: u16,
        first: Box<LayoutNode>,
        second: Box<LayoutNode>,
    },
}

pub type PaneId = u32;
pub type ViewId = u64;

pub struct Pane {
    pub id: PaneId,
    pub views: Vec<View>,
    pub active: usize,
}

pub struct Workspace {
    pub id: u32,
    pub name: String,
    pub layout: LayoutNode,
    pub focused: PaneId,
    pub panes: HashMap<PaneId, Pane>,
}

struct ClientState {
    size: (u16, u16),
    term: String,
    active_ws: u32,
    modal: Modal,
    last: Option<Buffer>,
    notify: Option<mpsc::Sender<()>>,
    /// Consola de comandos `:` (estado por cliente).
    cmdline: CmdLine,
    /// Esperando la flecha después de Alt+Supr (cambiar de vista).
    tab_pending: bool,
    /// Preferencia de ratón (`:mouse on|off`).
    mouse: bool,
    /// Respuestas dirigidas a este cliente (p. ej. `SetMouse`).
    outbox: Vec<Response>,
    /// Últimas rects de panes en pantalla, para el hit testing del ratón.
    rects: Vec<(PaneId, Rect)>,
    /// Corre dentro de una ventana del modo `--window`.
    window: bool,
    /// Barra de herramientas visible (`:toolbar on|off`).
    toolbar: bool,
    /// Hitboxes de la barra de menús: (y, x0, x1, índice de menú).
    toolbar_hits: Vec<(u16, u16, u16, usize)>,
    /// Menú desplegable abierto.
    menu: Option<MenuState>,
    /// Rect del popup de menú abierto (hit testing).
    menu_rect: Option<Rect>,
    /// Hitboxes de pestañas: (pane, x0, x1, índice de vista).
    tab_hits: Vec<(PaneId, u16, u16, usize)>,
    /// Hitboxes de elementos clickeables dentro de una vista.
    view_hits: Vec<(PaneId, u16, u16, ViewAction)>,
    /// Capacidades declaradas por el cliente (cell_px, imágenes).
    caps: Caps,
    /// Bordes de splits del último frame.
    splits: Vec<SplitHit>,
    /// Split que se está arrastrando.
    drag_split: Option<SplitHit>,
    /// Inicio de selección por líneas para copiar (modo copia).
    copy_anchor: Option<usize>,
    /// Última posición del ratón (para hover).
    last_mouse: Option<(u16, u16)>,
}

#[derive(Default)]
struct CmdLine {
    active: bool,
    input: String,
    /// Offset en bytes dentro de `input`.
    cursor: usize,
    history: Vec<String>,
    hist_idx: Option<usize>,
    suggestion: String,
}

/// Menús de la barra superior: (etiqueta, entradas (etiqueta, comando `:`)).
const MENUS: &[(&str, &[(&str, &str)])] = &[
    (
        "File",
        &[
            ("Nuevo archivo", "enew"),
            ("Abrir archivo", "e "),
            ("Guardar", "w"),
            ("Guardar todo", "wa"),
            ("Cerrar vista", "q"),
            ("Salir", "q!"),
        ],
    ),
    (
        "Edit",
        &[
            ("Deshacer", "undo"),
            ("Rehacer", "redo"),
            ("Buscar", "find"),
            ("Pegar", "paste"),
        ],
    ),
    (
        "Code",
        &[("Correr línea", "run"), ("Correr archivo", "source")],
    ),
    (
        "View",
        &[
            ("Split horizontal", "sp"),
            ("Split vertical", "vsp"),
            ("Solo este pane", "only"),
            ("Environment", "env"),
            ("History", "history"),
            ("Console", "console"),
        ],
    ),
    (
        "Plots",
        &[("Abrir Plots", "plots"), ("Limpiar", "clearplots")],
    ),
    (
        "Session",
        &[
            ("Nuevo workspace", "ws new"),
            ("Cerrar workspace", "ws close"),
            ("Reiniciar kernel", "restart"),
            ("Interrumpir", "interrupt"),
            ("Detach", "detach"),
        ],
    ),
    (
        "Debug",
        &[
            ("Breakpoint", "bp"),
            ("Listar breakpoints", "bl"),
            ("Continuar", "continue"),
            ("Next", "next"),
            ("Step in", "stepin"),
            ("Step out", "stepout"),
            ("Browser", "browser"),
        ],
    ),
    (
        "Help",
        &[
            ("Atajos", "keys"),
            ("Ayuda R", "help"),
            ("Paquetes", "packages"),
        ],
    ),
];

/// Borde de un split del layout, para redimensionar con el ratón.
#[derive(Clone, Debug)]
struct SplitHit {
    /// Camino en el árbol (`false` = first, `true` = second).
    path: Vec<bool>,
    dir: SplitDir,
    area: Rect,
    ratio: u16,
}

/// Acción clickeable dentro de una vista.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewAction {
    PlotPrev,
    PlotNext,
}

/// Menú desplegable abierto en la barra.
#[derive(Clone, Copy, Debug)]
struct MenuState {
    index: usize,
    selected: usize,
}

/// Comandos de la consola `:` (para sugerencias y `:keys`).
const COMMANDS: &[&str] = &[
    "w", "wa", "q", "q!", "qa", "qa!", "wq", "e", "sp", "vsp", "only", "restart", "interrupt", "clear", "ws", "ls",
    "env", "files", "plots", "term", "console", "history", "help", "packages", "install", "viewer",
    "graveyard", "diag", "jobs", "debug", "job", "stopjob", "bp", "bl", "continue", "next",
    "stepin", "stepout", "stop", "browser", "detach", "keys", "mouse", "add", "del",
    "aliases", "layout", "toolbar", "session", "name", "enew", "undo", "redo", "find",
    "run", "source", "paste", "clearplots", "newproject", "plot", "data",
    "compute", "plotselected",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewStep {
    Next,
    Prev,
    First,
    Last,
}

pub struct Session {
    pub cwd: PathBuf,
    pub shutdown: bool,
    paths: SessionPaths,
    workspaces: Vec<Workspace>,
    active_workspace: u32,
    next_ws: u32,
    next_view: u64,
    clients: HashMap<u64, ClientState>,
    next_client: u64,
    rev: u64,

    console: ConsoleState,
    plots: PlotStore,
    env: EnvState,
    help: HelpState,
    packages: PackagesState,
    history: HistoryState,
    dataviewer: DataViewerState,
    viewer: ViewerState,

    kernel: Option<KernelHandle>,
    kernel_state: KernelState,
    kernel_version: Option<String>,
    kernel_rx: Option<mpsc::Receiver<KernelEvent>>,
    pending: HashMap<String, Dest>,
    /// Documentos compartidos por path entre todas las vistas (multi-view).
    buffers: HashMap<PathBuf, Rc<RefCell<SharedDoc>>>,
    graveyard: GraveyardState,
    diag_selected: usize,
    /// Cliente que mandó el último input (para respuestas LSP asincrónicas).
    last_client: Option<u64>,
    /// `g` pendiente en modo Normal (para `gg` y `gd`).
    pending_g: bool,
    /// Portapapeles interno para Visual `y`/`p`.
    register: String,
    /// `i` pendiente (para `ip`/`iw`/`ciw`).
    pending_object: bool,
    /// Operador pendiente en Normal (`d`, `y`, `c`) para `dd`/`yy`/`ciw`.
    pending_op: Option<char>,
    needs_env_refresh: bool,

    lsp: Option<LspClient>,
    lsp_started: bool,
    lsp_init_id: Option<i64>,
    lsp_pending: HashMap<i64, LspPending>,
    diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
    hover: Option<Vec<String>>,
    completion: Option<CompletionPopup>,

    dap: Option<DapClient>,
    dap_started: bool,
    dap_comm_id: Option<String>,
    dap_initialized: bool,
    dap_pending: HashMap<i64, DapPending>,
    /// Breakpoints por archivo (líneas 1-based, como el editor).
    breakpoints: HashMap<PathBuf, BTreeSet<usize>>,
    debug: DebugState,

    jobs: JobManager,
    job_tx: mpsc::Sender<JobEvent>,
    job_rx: mpsc::Receiver<JobEvent>,
    jobs_state: JobsState,

    dirty_layout: bool,
    last_persist: Instant,
    last_autosave: Instant,
    last_edit: Option<Instant>,
    status: String,
    /// Nombre de la sesión (`:session name`), persistido.
    session_name: Option<String>,
    /// Alias y layouts de usuario (`commands.toml`).
    commands: CommandsFile,
    commands_path: PathBuf,
    /// Profundidad de expansión de alias.
    cmd_depth: usize,
}

impl Session {
    pub fn new(cwd: PathBuf) -> Self {
        let paths = SessionPaths::for_cwd(&cwd);
        let (job_tx, job_rx) = mpsc::channel();
        let mut session = Self {
            cwd: cwd.clone(),
            shutdown: false,
            paths,
            workspaces: Vec::new(),
            active_workspace: 1,
            next_ws: 1,
            next_view: 1,
            clients: HashMap::new(),
            next_client: 1,
            rev: 0,
            console: ConsoleState::new(),
            plots: PlotStore::new(),
            env: EnvState::default(),
            help: HelpState::default(),
            packages: PackagesState::default(),
            history: HistoryState::default(),
            dataviewer: DataViewerState::default(),
            viewer: ViewerState::default(),
            kernel: None,
            kernel_state: KernelState::Off,
            kernel_version: None,
            kernel_rx: None,
            pending: HashMap::new(),
            buffers: HashMap::new(),
            graveyard: GraveyardState::default(),
            diag_selected: 0,
            last_client: None,
            pending_g: false,
            register: String::new(),
            pending_object: false,
            pending_op: None,
            needs_env_refresh: false,
            lsp: None,
            lsp_started: false,
            lsp_init_id: None,
            lsp_pending: HashMap::new(),
            diagnostics: HashMap::new(),
            hover: None,
            completion: None,
            dap: None,
            dap_started: false,
            dap_comm_id: None,
            dap_initialized: false,
            dap_pending: HashMap::new(),
            breakpoints: HashMap::new(),
            debug: DebugState::default(),
            jobs: JobManager::new(),
            job_tx,
            job_rx,
            jobs_state: JobsState::default(),
            dirty_layout: false,
            last_persist: Instant::now(),
            last_autosave: Instant::now(),
            last_edit: None,
            status: String::new(),
            session_name: None,
            commands: CommandsFile::load(&CommandsFile::path()),
            commands_path: CommandsFile::path(),
            cmd_depth: 0,
        };
        // `[aliases]` de config.toml solo aporta los que no estén guardados.
        for (name, value) in &crate::core::config::Config::get().aliases {
            session
                .commands
                .aliases
                .entry(name.clone())
                .or_insert_with(|| value.clone());
        }
        let restored = SessionFile::load(&session.paths.session_dir)
            .map(|sf| session.restore(sf))
            .unwrap_or(false);
        if !restored || session.workspaces.is_empty() {
            let ws = default_workspace(1, "main".into(), &cwd, &mut session.next_view);
            session.workspaces.push(ws);
            session.active_workspace = 1;
            session.next_ws = 2;
        }
        session.console.system(format!(
            "Mysis {} · Ark {} · {}",
            env!("CARGO_PKG_VERSION"),
            session.kernel_version.as_deref().unwrap_or("lazy"),
            session.cwd.display()
        ));
        session.console.system(
            ": comandos · Alt+flechas paneles · Alt+letra vistas · F1 ayuda · :detach sale",
        );
        session.console.system("i editar · Ctrl+Enter correr · :help · :packages · :keys atajos");
        session
    }

    // ---------- clientes ----------

    pub fn add_client(
        &mut self,
        width: u16,
        height: u16,
        term: String,
        caps: Caps,
    ) -> (u64, mpsc::Receiver<()>) {
        let id = self.next_client;
        self.next_client += 1;
        let (tx, rx) = mpsc::channel();
        let active_ws = if self.workspaces.iter().any(|w| w.id == self.active_workspace) {
            self.active_workspace
        } else {
            self.workspaces.first().map(|w| w.id).unwrap_or(1)
        };
        self.clients.insert(
            id,
            ClientState {
                size: (width, height),
                term,
                active_ws,
                modal: Modal::new(),
                last: None,
                notify: Some(tx),
                cmdline: CmdLine::default(),
                tab_pending: false,
                mouse: false,
                outbox: Vec::new(),
                rects: Vec::new(),
                window: false,
                caps,
                toolbar: crate::core::config::Config::get().ui.toolbar,
                toolbar_hits: Vec::new(),
                menu: None,
                menu_rect: None,
                tab_hits: Vec::new(),
                view_hits: Vec::new(),
                splits: Vec::new(),
                drag_split: None,
                copy_anchor: None,
                last_mouse: None,
            },
        );
        (id, rx)
    }

    pub fn remove_client(&mut self, id: u64) {
        self.clients.remove(&id);
        self.autosave_all();
    }

    pub fn client_count(&self) -> usize {
        self.clients.len()
    }

    pub fn set_window(&mut self, id: u64, enabled: bool) {
        if let Some(c) = self.clients.get_mut(&id) {
            c.window = enabled;
        }
    }

    /// Mensajes puntuales para un cliente; el daemon los escribe tras el frame.
    pub fn take_outbox(&mut self, id: u64) -> Vec<Response> {
        self.clients
            .get_mut(&id)
            .map(|c| std::mem::take(&mut c.outbox))
            .unwrap_or_default()
    }

    pub fn notify_all(&self) {
        for client in self.clients.values() {
            if let Some(tx) = &client.notify {
                let _ = tx.send(());
            }
        }
    }

    pub fn welcome(&self, id: u64) -> Response {
        let active = self
            .clients
            .get(&id)
            .map(|c| c.active_ws)
            .unwrap_or(self.active_workspace);
        Response::Welcome {
            proto_version: PROTO_VERSION,
            session: self.cwd.display().to_string(),
            workspaces: self.workspace_infos(),
            active_workspace: active,
        }
    }

    pub fn session_info(&self, exclude: Option<u64>) -> SessionInfo {
        let clients = self
            .clients
            .keys()
            .filter(|id| Some(**id) != exclude)
            .count();
        SessionInfo {
            cwd: self.cwd.display().to_string(),
            name: self.session_name.clone(),
            clients: clients as u32,
            workspaces: self.workspace_infos(),
            kernel: self.kernel_state.label().to_string(),
            busy: self.kernel_state.busy(),
            plots: self.plots.len(),
            env_rows: self.env.rows.len(),
            diagnostics: self.diagnostic_count(),
            open_files: self.open_files(),
        }
    }

    fn open_files(&self) -> Vec<String> {
        let mut out = Vec::new();
        for ws in &self.workspaces {
            for pane in ws.panes.values() {
                for view in &pane.views {
                    if let ViewKind::Editor(ed) = &view.kind {
                        let p = ed.path.display().to_string();
                        if !out.contains(&p) {
                            out.push(p);
                        }
                    }
                }
            }
        }
        out
    }

    fn workspace_infos(&self) -> Vec<WorkspaceInfo> {
        self.workspaces
            .iter()
            .map(|w| WorkspaceInfo {
                id: w.id,
                name: w.name.clone(),
            })
            .collect()
    }

    pub fn workspace_names(&self) -> String {
        self.workspaces
            .iter()
            .map(|w| format!("{}:{}", w.id, w.name))
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn select_workspace(&mut self, id: u64, ws: u32) -> bool {
        if !self.workspaces.iter().any(|w| w.id == ws) {
            return false;
        }
        if let Some(client) = self.clients.get_mut(&id) {
            client.active_ws = ws;
            client.last = None;
            self.active_workspace = ws;
            true
        } else {
            false
        }
    }

    pub fn ensure_workspace(
        &mut self,
        name: Option<String>,
        _preset: Option<String>,
    ) -> (WorkspaceInfo, bool) {
        if let Some(name) = name {
            if let Some(ws) = self.workspaces.iter().find(|w| w.name == name) {
                return (
                    WorkspaceInfo {
                        id: ws.id,
                        name: ws.name.clone(),
                    },
                    false,
                );
            }
            let id = self.next_ws;
            self.next_ws += 1;
            let ws = default_workspace(id, name, &self.cwd, &mut self.next_view);
            let info = WorkspaceInfo {
                id: ws.id,
                name: ws.name.clone(),
            };
            self.workspaces.push(ws);
            self.dirty_layout = true;
            return (info, true);
        }
        let ws = &self.workspaces[0];
        (
            WorkspaceInfo {
                id: ws.id,
                name: ws.name.clone(),
            },
            false,
        )
    }

    /// Crea un workspace sin cambiar el activo del cliente.
    fn create_workspace(&mut self) -> u32 {
        let ws_id = self.next_ws;
        self.next_ws += 1;
        let ws = default_workspace(ws_id, format!("ws{ws_id}"), &self.cwd, &mut self.next_view);
        self.workspaces.push(ws);
        self.console.system(format!("workspace creado: {ws_id}"));
        self.dirty_layout = true;
        ws_id
    }

    fn new_workspace(&mut self, id: u64) {
        let ws_id = self.create_workspace();
        self.select_workspace(id, ws_id);
    }


    fn cycle_workspace(&mut self, id: u64, delta: i32) {
        let Some(client) = self.clients.get(&id) else {
            return;
        };
        let n = self.workspaces.len() as i32;
        if n == 0 {
            return;
        }
        let idx = self
            .workspaces
            .iter()
            .position(|w| w.id == client.active_ws)
            .unwrap_or(0) as i32;
        let next = (idx + delta).rem_euclid(n) as usize;
        let ws = self.workspaces[next].id;
        self.select_workspace(id, ws);
    }

    // ---------- input ----------

    fn bump(&mut self) {
        self.rev += 1;
        self.notify_all();
    }

    pub fn handle_input(&mut self, id: u64, ev: InputEvent) -> Action {
        match ev {
            InputEvent::Key { code, mods } => self.handle_key(id, code, mods),
            InputEvent::Paste(text) => {
                match self.focused_tag(id) {
                    Some(ViewTag::Editor) => {
                        let changed = self
                            .with_editor(id, |ed| ed.handle_event(&CEvent::Paste(text.clone())))
                            .unwrap_or(false);
                        if changed {
                            self.last_edit = Some(Instant::now());
                        }
                    }
                    Some(ViewTag::Console) => self.console.insert_str(&text),
                    Some(ViewTag::Terminal) => {
                        self.with_terminal(id, |t| t.write(text.as_bytes()));
                    }
                    _ => {}
                }
                self.bump();
                Action::None
            }
            InputEvent::Resize { width, height } => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.size = (width, height);
                    client.last = None;
                }
                self.bump();
                Action::None
            }
            InputEvent::Focus(_) => Action::None,
            InputEvent::Mouse {
                action,
                row,
                col,
                mods,
            } => self.handle_mouse(id, action, row, col, mods),
        }
    }

    /// Ratón: enfoca el pane bajo el cursor y reparte el evento a su vista.
    /// El editor usa el manejo nativo de rat-text (click, arrastre, doble click).
    fn handle_mouse(
        &mut self,
        id: u64,
        action: MouseAction,
        row: u16,
        col: u16,
        mods: Mods,
    ) -> Action {
        let Some(client) = self.clients.get(&id) else {
            return Action::None;
        };
        let rects = client.rects.clone();
        let toolbar_hits = client.toolbar_hits.clone();
        let tab_hits = client.tab_hits.clone();
        let view_hits = client.view_hits.clone();
        if let Some(c) = self.clients.get_mut(&id) {
            c.last_mouse = Some((row, col));
        }

        if matches!(action, MouseAction::Down(MouseButton::Left)) {
            // Menú abierto: click en una entrada o fuera para cerrar.
            if let Some(menu) = self.clients.get(&id).and_then(|c| c.menu) {
                let menu_rect = self.clients.get(&id).and_then(|c| c.menu_rect);
                if let Some(r) = menu_rect {
                    if r.contains(ratatui::layout::Position::new(col, row)) {
                        let selected = row.saturating_sub(r.y + 1) as usize;
                        if let Some(c) = self.clients.get_mut(&id) {
                            c.menu = Some(MenuState { index: menu.index, selected });
                        }
                        return self.activate_menu(id);
                    }
                }
                if let Some(c) = self.clients.get_mut(&id) {
                    c.menu = None;
                }
                let on_toolbar = toolbar_hits
                    .iter()
                    .any(|(y, x0, x1, _)| *y == row && col >= *x0 && col < *x1);
                if !on_toolbar {
                    self.bump();
                    return Action::None;
                }
            }
            // Click en la barra de herramientas.
            if let Some((_, _, _, i)) = toolbar_hits
                .iter()
                .find(|(y, x0, x1, _)| *y == row && col >= *x0 && col < *x1)
                .copied()
            {
                let current = self.clients.get(&id).and_then(|c| c.menu);
                let next = match current {
                    Some(m) if m.index == i => None,
                    _ => Some(MenuState {
                        index: i,
                        selected: 0,
                    }),
                };
                if let Some(c) = self.clients.get_mut(&id) {
                    c.menu = next;
                }
                self.bump();
                return Action::None;
            }
        }

        // Arrastrar el borde de un split para redimensionar panes.
        let splits = self
            .clients
            .get(&id)
            .map(|c| c.splits.clone())
            .unwrap_or_default();
        // Prioridad: si el borde es también una pestaña, gana la pestaña.
        let on_tab = tab_hits.iter().any(|(pid, x0, x1, _)| {
            rects
                .iter()
                .any(|(p, r)| p == pid && row == r.y && col >= *x0 && col < *x1)
        });
        if matches!(action, MouseAction::Down(MouseButton::Left)) && !on_tab {
            if let Some(hit) = splits
                .iter()
                .find(|h| split_boundary_hit(h, col, row))
                .cloned()
            {
                if let Some(c) = self.clients.get_mut(&id) {
                    c.drag_split = Some(hit);
                }
                self.bump();
                return Action::None;
            }
        }
        if let MouseAction::Drag(MouseButton::Left) = action {
            if let Some(hit) = self.clients.get(&id).and_then(|c| c.drag_split.clone()) {
                self.resize_split(id, &hit, col, row);
                return Action::None;
            }
        }
        if matches!(action, MouseAction::Up(MouseButton::Left)) {
            if let Some(c) = self.clients.get_mut(&id) {
                c.drag_split = None;
            }
        }

        let Some((pane_id, pane_rect)) = rects
            .iter()
            .find(|(_, r)| r.contains(ratatui::layout::Position::new(col, row)))
            .copied()
        else {
            // Fuera de paneles (p. ej. hover sobre la barra): redibujar.
            self.bump();
            return Action::None;
        };

        // Click en un elemento de la vista (p. ej. flechas de Plots).
        if matches!(action, MouseAction::Down(MouseButton::Left)) {
            if let Some((_, _, _, view_action)) = view_hits
                .iter()
                .find(|(pid, x0, x1, _)| *pid == pane_id && row == pane_rect.y + 1 && col >= *x0 && col < *x1)
                .copied()
            {
                match view_action {
                    ViewAction::PlotPrev => self.plots.prev(),
                    ViewAction::PlotNext => self.plots.next(),
                }
                self.bump();
                return Action::None;
            }
        }

        // Click en una pestaña del borde superior: cambia la vista del pane.
        if matches!(action, MouseAction::Down(MouseButton::Left)) && row == pane_rect.y {
            if let Some((_, _, _, idx)) = tab_hits
                .iter()
                .find(|(pid, x0, x1, _)| *pid == pane_id && col >= *x0 && col < *x1)
                .copied()
            {
                if let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) {
                    if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) {
                        ws.focused = pane_id;
                        if let Some(pane) = ws.panes.get_mut(&pane_id) {
                            pane.active = idx;
                        }
                    }
                }
                self.bump();
                return Action::None;
            }
        }
        if let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) {
            if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) {
                ws.focused = pane_id;
            }
        }
        match action {
            MouseAction::ScrollUp | MouseAction::ScrollDown => {
                let up = action == MouseAction::ScrollUp;
                match self.focused_tag(id) {
                    Some(ViewTag::Editor) => {
                        self.with_editor(id, |ed| ed.scroll(up));
                    }
                    Some(ViewTag::Terminal) => {
                        self.with_terminal(id, |t| t.scroll(if up { 3 } else { -3 }));
                    }
                    _ => {
                        let code = if up { KeyCode::Up } else { KeyCode::Down };
                        return self.handle_key(id, code, Mods::default());
                    }
                }
                self.bump();
            }
            _ => {
                if self.focused_tag(id) == Some(ViewTag::Editor) {
                    let ev = CEvent::Mouse(CMouseEvent {
                        kind: match action {
                            MouseAction::Down(b) => CMouseEventKind::Down(ct_button(b)),
                            MouseAction::Up(b) => CMouseEventKind::Up(ct_button(b)),
                            MouseAction::Drag(b) => CMouseEventKind::Drag(ct_button(b)),
                            MouseAction::Moved => CMouseEventKind::Moved,
                            MouseAction::ScrollUp => CMouseEventKind::ScrollUp,
                            MouseAction::ScrollDown => CMouseEventKind::ScrollDown,
                            MouseAction::ScrollLeft => CMouseEventKind::ScrollLeft,
                            MouseAction::ScrollRight => CMouseEventKind::ScrollRight,
                        },
                        column: col,
                        row,
                        modifiers: CModifiers::NONE,
                    });
                    let changed = self
                        .with_editor(id, |ed| ed.handle_event(&ev))
                        .unwrap_or(false);
                    if changed {
                        self.last_edit = Some(Instant::now());
                        self.lsp_sync(id, false);
                    }
                }
                let _ = mods;
                self.bump();
            }
        }
        Action::None
    }

    fn handle_key(&mut self, id: u64, code: KeyCode, mods: Mods) -> Action {
        self.last_client = Some(id);
        let Some(client) = self.clients.get(&id) else {
            return Action::None;
        };
        let mode = client.modal.mode();

        // Consola de comandos abierta: captura todo.
        if client.cmdline.active {
            return self.cmdline_key(id, code, mods);
        }
        // Menú desplegable abierto: navegación de menú.
        if self.clients.get(&id).and_then(|c| c.menu).is_some() {
            return self.menu_key(id, code);
        }
        // Alt+Supr dejó pendiente la flecha para cambiar de vista.
        if client.tab_pending {
            if let Some(c) = self.clients.get_mut(&id) {
                c.tab_pending = false;
            }
            match code {
                KeyCode::Left => self.switch_view(id, ViewStep::Prev),
                KeyCode::Right => self.switch_view(id, ViewStep::Next),
                KeyCode::Up => self.switch_view(id, ViewStep::First),
                KeyCode::Down => self.switch_view(id, ViewStep::Last),
                _ => {}
            }
            self.status.clear();
            self.bump();
            return Action::None;
        }
        // Alt: paneles (flechas), vistas (letras) y Alt+Supr (chord de tabs).
        if mods.alt && !mods.ctrl {
            if code == KeyCode::Delete {
                if let Some(c) = self.clients.get_mut(&id) {
                    c.tab_pending = true;
                }
                self.status = "tab: ←/→ anterior/siguiente · ↑/↓ primera/última".into();
                self.bump();
                return Action::None;
            }
            if self.alt_key(id, code) {
                return Action::None;
            }
        }
        // `:` abre la consola de comandos salvo en contextos de texto.
        if code == KeyCode::Char(':') && !mods.ctrl && !mods.alt && self.can_open_cmdline(id) {
            self.open_cmdline(id);
            return Action::None;
        }
        // Modo copia en vistas de texto (Normal): `v` ancla, `y` copia, `Y` todo.
        if self.can_copy(id) && !mods.ctrl && !mods.alt {
            match code {
                KeyCode::Char('v') => {
                    let off = self.view_scroll(id);
                    if let Some(c) = self.clients.get_mut(&id) {
                        c.copy_anchor = Some(off);
                    }
                    self.status = "copiar: j/k mueve · y copia · Y todo · Esc".into();
                    self.bump();
                    return Action::None;
                }
                KeyCode::Char('Y') => {
                    self.copy_all(id);
                    return Action::None;
                }
                KeyCode::Char('y') => {
                    if self.clients.get(&id).and_then(|c| c.copy_anchor).is_some() {
                        let end = self.view_scroll(id);
                        self.copy_selection(id, end);
                        return Action::None;
                    }
                }
                KeyCode::Esc => {
                    if self.clients.get_mut(&id).and_then(|c| c.copy_anchor.take()).is_some() {
                        self.status.clear();
                        self.bump();
                        return Action::None;
                    }
                }
                _ => {}
            }
        }
        match self.focused_tag(id) {
            Some(ViewTag::Editor) => self.editor_key(id, code, mods, mode),
            Some(ViewTag::Console) => self.console_key(id, code, mods, mode),
            Some(ViewTag::Terminal) => self.terminal_key(id, code, mods, mode),
            Some(ViewTag::Environment) => {
                self.env_key(id, code);
                Action::None
            }
            Some(ViewTag::Files) => {
                self.files_key(id, code);
                Action::None
            }
            Some(ViewTag::Plots) => {
                self.plots_key(code);
                Action::None
            }
            Some(ViewTag::History) => {
                self.history_key(id, code);
                Action::None
            }
            Some(ViewTag::Help) => {
                self.help_key(code);
                Action::None
            }
            Some(ViewTag::Packages) => {
                self.packages_key(id, code);
                Action::None
            }
            Some(ViewTag::DataViewer) => {
                self.dataviewer_key(id, code);
                Action::None
            }
            Some(ViewTag::Viewer) => {
                self.viewer_key(code);
                Action::None
            }
            Some(ViewTag::Graveyard) => {
                self.graveyard_key(id, code);
                Action::None
            }
            Some(ViewTag::Diagnostics) => {
                self.diagnostics_key(id, code);
                Action::None
            }
            Some(ViewTag::Debug) => {
                self.debug_key(code);
                Action::None
            }
            Some(ViewTag::Jobs) => {
                self.jobs_key(id, code);
                Action::None
            }
            None => Action::None,
        }
    }

    fn set_modal(&mut self, id: u64, f: impl FnOnce(&mut Modal)) {
        if let Some(c) = self.clients.get_mut(&id) {
            f(&mut c.modal);
        }
    }

    fn editor_key(&mut self, id: u64, code: KeyCode, mods: Mods, mode: Mode) -> Action {
        // Si otra vista del mismo archivo editó, traer el texto antes de actuar.
        self.with_editor(id, |ed| ed.sync_from_shared());
        // Barra de búsqueda: captura el input mientras está activa.
        if self.with_editor(id, |ed| ed.search.active).unwrap_or(false) {
            match code {
                KeyCode::Esc => {
                    self.with_editor(id, |ed| ed.search_close());
                }
                KeyCode::Enter => {
                    let dir = if mods.shift { -1 } else { 1 };
                    self.with_editor(id, |ed| ed.search_next(dir));
                }
                KeyCode::Down => {
                    self.with_editor(id, |ed| ed.search_next(1));
                }
                KeyCode::Up => {
                    self.with_editor(id, |ed| ed.search_next(-1));
                }
                KeyCode::Backspace => {
                    self.with_editor(id, |ed| ed.search_backspace());
                }
                KeyCode::Char('r') if mods.alt => {
                    self.with_editor(id, |ed| ed.search_toggle_regex());
                }
                KeyCode::Char(c) if !mods.ctrl && !mods.alt => {
                    self.with_editor(id, |ed| ed.search_push(c));
                }
                _ => {}
            }
            self.bump();
            return Action::None;
        }
        if mods.ctrl && !mods.shift && code == KeyCode::Char('f') {
            self.with_editor(id, |ed| ed.search_open());
            self.bump();
            return Action::None;
        }
        // Popups LSP primero: completions navegables y hover cerrable.
        if self.completion.is_some() {
            match code {
                KeyCode::Up => {
                    if let Some(p) = &mut self.completion {
                        p.selected = p.selected.saturating_sub(1);
                    }
                    return Action::None;
                }
                KeyCode::Down => {
                    if let Some(p) = &mut self.completion {
                        p.selected = (p.selected + 1).min(p.items.len().saturating_sub(1));
                    }
                    return Action::None;
                }
                KeyCode::Enter | KeyCode::Tab => {
                    self.accept_completion(id);
                    return Action::None;
                }
                KeyCode::Esc => {
                    self.completion = None;
                    self.bump();
                    return Action::None;
                }
                _ => {
                    self.completion = None;
                    self.bump();
                }
            }
        }
        if self.hover.is_some() && code == KeyCode::Esc {
            self.hover = None;
            self.bump();
            return Action::None;
        }
        if code == KeyCode::F(2) {
            self.request_completion(id);
            return Action::None;
        }
        if code == KeyCode::Char('K') && mode == Mode::Normal {
            self.request_hover(id);
            return Action::None;
        }
        if mods.ctrl && !mods.shift && code == KeyCode::Char('s') {
            self.save_file(id);
            return Action::None;
        }
        if code == KeyCode::F(1) {
            let topic = self
                .with_editor(id, |ed| ed.word_at_cursor())
                .flatten();
            self.request_help(topic);
            return Action::None;
        }
        // Ctrl+Enter no siempre llega por terminales legacy; F5/F6 son el
        // camino confiable.
        match code {
            KeyCode::F(5) => {
                self.run_from_editor(id, false);
                return Action::None;
            }
            KeyCode::F(6) => {
                self.run_from_editor(id, true);
                return Action::None;
            }
            _ => {}
        }
        if mods.ctrl && code == KeyCode::Enter {
            self.run_from_editor(id, mods.shift);
            return Action::None;
        }
        match mode {
            Mode::Insert => {
                if code == KeyCode::Esc && !mods.ctrl {
                    self.set_modal(id, |m| { m.escape(); });
                    return Action::None;
                }
                if let Some(ev) = to_crossterm(code, mods) {
                    let changed = self
                        .with_editor(id, |ed| ed.handle_event(&ev))
                        .unwrap_or(false);
                    if changed {
                        self.last_edit = Some(Instant::now());
                        self.lsp_sync(id, false);
                        self.bump();
                    }
                }
            }
            Mode::Normal => {
                // Operador pendiente: `dd`, `yy`, `cc`, `diw`, `yiw`, `ciw`.
                if let Some(op) = self.pending_op.take() {
                    if self.pending_object {
                        self.pending_object = false;
                        match code {
                            KeyCode::Char('w') => {
                                let selected =
                                    self.with_editor(id, |ed| ed.select_word()).unwrap_or(false);
                                if selected {
                                    self.apply_operator(id, op);
                                }
                                self.bump();
                                return Action::None;
                            }
                            KeyCode::Char('p') => {
                                self.with_editor(id, |ed| ed.select_paragraph());
                                self.apply_operator(id, op);
                                self.bump();
                                return Action::None;
                            }
                            _ => {}
                        }
                    } else if code == KeyCode::Char('i') {
                        self.pending_op = Some(op);
                        self.pending_object = true;
                        return Action::None;
                    } else if code == KeyCode::Char('w') {
                        self.with_editor(id, |ed| ed.extend_word(true));
                        self.apply_operator(id, op);
                        self.bump();
                        return Action::None;
                    } else if code == KeyCode::Char(op) {
                        match op {
                            'd' => {
                                let changed = self
                                    .with_editor(id, |ed| ed.delete_line())
                                    .unwrap_or(false);
                                if changed {
                                    self.last_edit = Some(Instant::now());
                                    self.lsp_sync(id, false);
                                }
                            }
                            'y' => {
                                if let Some(line) = self.with_editor(id, |ed| ed.line_text()) {
                                    self.copy_to_clipboard(id, line);
                                }
                            }
                            'c' => {
                                let changed = self
                                    .with_editor(id, |ed| ed.delete_line())
                                    .unwrap_or(false);
                                if changed {
                                    self.last_edit = Some(Instant::now());
                                    self.lsp_sync(id, false);
                                }
                                self.set_modal(id, |m| m.enter_insert());
                            }
                            _ => {}
                        }
                        self.bump();
                        return Action::None;
                    }
                }
                if self.pending_g {
                    self.pending_g = false;
                    match code {
                        KeyCode::Char('g') => {
                            self.with_editor(id, |ed| ed.area.move_to_start(false));
                        }
                        KeyCode::Char('d') => self.request_definition(id),
                        _ => {}
                    }
                    self.bump();
                    return Action::None;
                }
                if mods.ctrl {
                    match code {
                        KeyCode::Char('a') => {
                            self.with_editor(id, |ed| ed.select_all_text());
                            self.set_modal(id, |m| m.enter_visual());
                            self.bump();
                            return Action::None;
                        }
                        KeyCode::Char('r') => {
                            self.with_editor(id, |ed| {
                                ed.send_key(
                                    CKey::Char('Z'),
                                    CModifiers::CONTROL | CModifiers::SHIFT,
                                )
                            });
                            self.bump();
                            return Action::None;
                        }
                        _ => {}
                    }
                }
                match code {
                    KeyCode::Char('i') | KeyCode::Insert => {
                        self.set_modal(id, |m| m.enter_insert())
                    }
                    KeyCode::Char('a') => {
                        self.with_editor(id, |ed| ed.send_key(CKey::Right, CModifiers::NONE));
                        self.set_modal(id, |m| m.enter_insert());
                    }
                    KeyCode::Char('o') => {
                        self.with_editor(id, |ed| {
                            ed.send_key(CKey::End, CModifiers::NONE);
                            ed.send_key(CKey::Enter, CModifiers::NONE);
                        });
                        self.set_modal(id, |m| m.enter_insert());
                    }
                    KeyCode::Char('v') => self.set_modal(id, |m| m.enter_visual()),
                    KeyCode::Char('w') => {
                        self.with_editor(id, |ed| ed.move_word(true));
                    }
                    KeyCode::Char('b') => {
                        self.with_editor(id, |ed| ed.move_word(false));
                    }
                    KeyCode::Char('e') => {
                        self.with_editor(id, |ed| ed.move_word_end());
                    }
                    KeyCode::Char('V') => {
                        self.with_editor(id, |ed| ed.select_line());
                        self.set_modal(id, |m| m.enter_visual());
                    }
                    KeyCode::Char('A') => {
                        self.with_editor(id, |ed| {
                            ed.area.move_to_line_end(false);
                        });
                        self.set_modal(id, |m| m.enter_insert());
                    }
                    KeyCode::Char('I') => {
                        self.with_editor(id, |ed| {
                            ed.area.move_to_line_start(false);
                        });
                        self.set_modal(id, |m| m.enter_insert());
                    }
                    KeyCode::Char('O') => {
                        self.with_editor(id, |ed| {
                            ed.area.move_to_line_start(false);
                            ed.send_key(CKey::Enter, CModifiers::NONE);
                            ed.send_key(CKey::Up, CModifiers::NONE);
                        });
                        self.set_modal(id, |m| m.enter_insert());
                    }
                    KeyCode::Char('d') => self.pending_op = Some('d'),
                    KeyCode::Char('y') => self.pending_op = Some('y'),
                    KeyCode::Char('c') => self.pending_op = Some('c'),
                    KeyCode::Char('/') => {
                        self.with_editor(id, |ed| ed.search_open());
                        self.bump();
                        return Action::None;
                    }
                    KeyCode::Char('n') => {
                        self.with_editor(id, |ed| ed.search_next(1));
                    }
                    KeyCode::Char('N') => {
                        self.with_editor(id, |ed| ed.search_next(-1));
                    }
                    KeyCode::Char('h') | KeyCode::Left => {
                        self.with_editor(id, |ed| ed.send_key(CKey::Left, CModifiers::NONE));
                    }
                    KeyCode::Char('l') | KeyCode::Right => {
                        self.with_editor(id, |ed| ed.send_key(CKey::Right, CModifiers::NONE));
                    }
                    KeyCode::Char('j') | KeyCode::Down => {
                        self.with_editor(id, |ed| ed.send_key(CKey::Down, CModifiers::NONE));
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        self.with_editor(id, |ed| ed.send_key(CKey::Up, CModifiers::NONE));
                    }
                    KeyCode::Char('0') | KeyCode::Home => {
                        self.with_editor(id, |ed| {
                            ed.area.move_to_line_start(false);
                        });
                    }
                    KeyCode::Char('$') | KeyCode::End => {
                        self.with_editor(id, |ed| {
                            ed.area.move_to_line_end(false);
                        });
                    }
                    KeyCode::Char('g') => self.pending_g = true,
                    KeyCode::Char('G') => {
                        self.with_editor(id, |ed| {
                            ed.area.move_to_end(false);
                        });
                    }
                    KeyCode::Char('x') => {
                        self.with_editor(id, |ed| ed.send_key(CKey::Delete, CModifiers::NONE));
                    }
                    KeyCode::Char('u') => {
                        self.with_editor(id, |ed| {
                            ed.send_key(CKey::Char('z'), CModifiers::CONTROL);
                        });
                    }
                    KeyCode::Char('p') => {
                        let reg = self.register.clone();
                        let changed = !reg.is_empty()
                            && self
                                .with_editor(id, |ed| ed.insert_text(&reg))
                                .unwrap_or(false);
                        if changed {
                            self.last_edit = Some(Instant::now());
                            self.lsp_sync(id, false);
                        }
                    }
                    KeyCode::F(9) => self.toggle_breakpoint(id),
                    _ => {}
                }
                self.bump();
            }
            Mode::Visual => {
                // `ip` / `iw`: objeto de texto tras `i`.
                if self.pending_object {
                    self.pending_object = false;
                    match code {
                        KeyCode::Char('p') => {
                            self.with_editor(id, |ed| ed.select_paragraph());
                        }
                        KeyCode::Char('w') => {
                            self.with_editor(id, |ed| ed.select_word());
                        }
                        _ => {}
                    }
                    self.bump();
                    return Action::None;
                }
                match code {
                    KeyCode::Esc => {
                        self.pending_object = false;
                        self.set_modal(id, |m| { m.escape(); });
                    }
                    KeyCode::Char('i') => self.pending_object = true,
                    KeyCode::Char('y') => {
                        if let Some(sel) = self.with_editor(id, |ed| ed.selected_text()).flatten() {
                            self.copy_to_clipboard(id, sel);
                        }
                        self.set_modal(id, |m| { m.escape(); });
                    }
                    KeyCode::Char('d') | KeyCode::Char('x') => {
                        let changed = self
                            .with_editor(id, |ed| ed.delete_selection())
                            .unwrap_or(false);
                        self.set_modal(id, |m| { m.escape(); });
                        if changed {
                            self.last_edit = Some(Instant::now());
                            self.lsp_sync(id, false);
                        }
                    }
                    KeyCode::Char('p') => {
                        let reg = self.register.clone();
                        let changed = !reg.is_empty()
                            && self
                                .with_editor(id, |ed| ed.insert_text(&reg))
                                .unwrap_or(false);
                        self.set_modal(id, |m| { m.escape(); });
                        if changed {
                            self.last_edit = Some(Instant::now());
                            self.lsp_sync(id, false);
                        }
                    }
                    KeyCode::Char('c') => {
                        let changed = self
                            .with_editor(id, |ed| ed.delete_selection())
                            .unwrap_or(false);
                        if changed {
                            self.last_edit = Some(Instant::now());
                            self.lsp_sync(id, false);
                        }
                        self.set_modal(id, |m| m.enter_insert());
                    }
                    KeyCode::Char('w') => {
                        self.with_editor(id, |ed| ed.extend_word(true));
                    }
                    KeyCode::Char('b') => {
                        self.with_editor(id, |ed| ed.extend_word(false));
                    }
                    KeyCode::Char('e') => {
                        self.with_editor(id, |ed| ed.extend_word_end());
                    }
                    _ => {
                        let ck = match code {
                            KeyCode::Char('h') | KeyCode::Left => Some(CKey::Left),
                            KeyCode::Char('l') | KeyCode::Right => Some(CKey::Right),
                            KeyCode::Char('j') | KeyCode::Down => Some(CKey::Down),
                            KeyCode::Char('k') | KeyCode::Up => Some(CKey::Up),
                            KeyCode::Home => Some(CKey::Home),
                            KeyCode::End => Some(CKey::End),
                            _ => None,
                        };
                        if let Some(ck) = ck {
                            self.with_editor(id, |ed| ed.send_key(ck, CModifiers::SHIFT));
                        }
                    }
                }
                self.bump();
            }
        }
        Action::None
    }

    /// Aplica un operador pendiente (`d`/`y`/`c`) sobre la selección actual.
    fn apply_operator(&mut self, id: u64, op: char) {
        match op {
            'd' | 'c' => {
                let changed = self
                    .with_editor(id, |ed| ed.delete_selection())
                    .unwrap_or(false);
                if changed {
                    self.last_edit = Some(Instant::now());
                    self.lsp_sync(id, false);
                }
                if op == 'c' {
                    self.set_modal(id, |m| m.enter_insert());
                }
            }
            'y' => {
                if let Some(sel) = self.with_editor(id, |ed| ed.selected_text()).flatten() {
                    self.copy_to_clipboard(id, sel);
                }
                self.with_editor(id, |ed| ed.clear_selection());
            }
            _ => {}
        }
    }

    fn console_key(&mut self, id: u64, code: KeyCode, mods: Mods, mode: Mode) -> Action {
        // Popup de completion abierto: captura navegación (antes de Enter).
        if self.console.completion.is_some() {
            match code {
                KeyCode::Up | KeyCode::BackTab => self.console.completion_cycle(-1),
                KeyCode::Down | KeyCode::Tab => self.console.completion_cycle(1),
                KeyCode::Enter => {
                    self.console.completion_accept();
                    self.bump();
                    return Action::None;
                }
                KeyCode::Esc => {
                    self.console.completion_close();
                    self.bump();
                    return Action::None;
                }
                _ => self.console.completion_close(),
            }
            if self.console.completion.is_some() {
                self.bump();
                return Action::None;
            }
        }
        if mods.ctrl && code == KeyCode::Char('c') {
            if matches!(
                self.kernel_state,
                KernelState::Busy | KernelState::InputRequest
            ) {
                self.interrupt();
            }
            self.bump();
            return Action::None;
        }
        if mods.ctrl && code == KeyCode::Char('l') {
            self.console.clear();
            self.bump();
            return Action::None;
        }
        // Enter ejecuta en ambos modos (es una consola de R).
        if code == KeyCode::Enter {
            if self.console.input_request.is_some() {
                let value = self.console.take_input();
                self.console.input_request = None;
                if let Some(k) = &self.kernel {
                    k.input_reply(value.clone());
                }
                self.kernel_state = KernelState::Busy;
                self.console
                    .push_line(Line::from(format!("{}{}", self.console.prompt(), value)));
            } else {
                let code_text = self.console.take_input();
                if !code_text.trim().is_empty() {
                    self.console.push_history(code_text.clone());
                    if let Some(expr) = view_call_arg(&code_text) {
                        self.open_data_expr(id, &expr);
                        self.bump();
                        return Action::None;
                    }
                    if let Some(req) = help_call_arg(&code_text) {
                        self.console.echo(&code_text);
                        self.show_view(id, ViewKind::Help);
                        let topic = match req {
                            HelpRequest::Topic(t) => t,
                            HelpRequest::Search(t) => format!("?{t}"),
                        };
                        self.request_help(Some(topic));
                        self.bump();
                        return Action::None;
                    }
                    self.execute(code_text, Dest::Console);
                }
            }
            self.bump();
            return Action::None;
        }
        match mode {
            Mode::Insert => {
                match code {
                KeyCode::Esc => {
                    self.set_modal(id, |m| {
                        m.escape();
                    });
                }
                KeyCode::Backspace => self.console.backspace(),
                KeyCode::Delete => self.console.delete(),
                KeyCode::Left => self.console.move_left(),
                KeyCode::Right => self.console.move_right(),
                KeyCode::Home => self.console.home(),
                KeyCode::End => self.console.end(),
                KeyCode::Up => self.console.history_prev(),
                KeyCode::Down => self.console.history_next(),
                KeyCode::Char(c) if !mods.ctrl && !mods.alt => self.console.insert_char(c),
                KeyCode::Tab => {
                    let candidates = self.completion_candidates();
                    if !self.console.open_completion(candidates) {
                        let width = crate::core::config::Config::get().editor.tab_width.max(1);
                        self.console.insert_str(&" ".repeat(width));
                    }
                }
                _ => {}
                }
            }
            Mode::Normal => match code {
                KeyCode::Char('i') | KeyCode::Insert => self.set_modal(id, |m| m.enter_insert()),
                KeyCode::Char('k') | KeyCode::Up => self.console.history_prev(),
                KeyCode::Char('j') | KeyCode::Down => self.console.history_next(),
                _ => {}
            },
            Mode::Visual => self.set_modal(id, |m| {
                m.escape();
            }),
        }
        self.bump();
        Action::None
    }

    fn terminal_key(&mut self, id: u64, code: KeyCode, mods: Mods, mode: Mode) -> Action {
        match mode {
            Mode::Insert => {
                let bytes = input_encode::encode_key(code, mods);
                self.with_terminal(id, |t| t.write(&bytes));
            }
            _ => {
                match code {
                    KeyCode::Char('i') | KeyCode::Insert => {
                        self.set_modal(id, |m| m.enter_insert())
                    }
                    KeyCode::Char('j') | KeyCode::Down => {
                        self.with_terminal(id, |t| t.scroll(-1));
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        self.with_terminal(id, |t| t.scroll(1));
                    }
                    KeyCode::Char('g') => {
                        self.with_terminal(id, |t| t.scroll_to(ScrollPos::Top));
                    }
                    KeyCode::Char('G') => {
                        self.with_terminal(id, |t| t.scroll_to(ScrollPos::Bottom));
                    }
                    KeyCode::PageUp => {
                        self.with_terminal(id, |t| t.scroll(10));
                    }
                    KeyCode::PageDown => {
                        self.with_terminal(id, |t| t.scroll(-10));
                    }
                    _ => {}
                }
                self.bump();
            }
        }
        Action::None
    }

    fn env_key(&mut self, id: u64, code: KeyCode) {
        match code {
            KeyCode::Char('j') | KeyCode::Down => self.env.select(1),
            KeyCode::Char('k') | KeyCode::Up => self.env.select(-1),
            KeyCode::Char('g') => self.env.selected = 0,
            KeyCode::Char('G') => self.env.selected = self.env.rows.len().saturating_sub(1),
            KeyCode::Char('r') => self.request_env(),
            KeyCode::Char('v') => {
                if let Some(row) = self.env.selected_row() {
                    let name = row.name.clone();
                    self.request_dataviewer(id, name, DataMode::Data);
                }
            }
            KeyCode::Char('m') => {
                if let Some(row) = self.env.selected_row() {
                    let name = row.name.clone();
                    self.request_dataviewer(id, name, DataMode::Describe);
                }
            }
            KeyCode::Char('f') => {
                if let Some(row) = self.env.selected_row() {
                    let name = row.name.clone();
                    self.request_dataviewer(id, name, DataMode::Frequency);
                }
            }
            KeyCode::Enter => {
                if let Some(row) = self.env.selected_row() {
                    let code = format!("str({})", row.name);
                    self.execute(code, Dest::Console);
                }
            }
            KeyCode::Char('d') => {
                let Some(row) = self.env.selected_row() else {
                    return;
                };
                let name = row.name.clone();
                if self.env.confirm_delete.as_deref() == Some(name.as_str()) {
                    self.env.confirm_delete = None;
                    self.execute(format!("rm({name})"), Dest::Console);
                } else {
                    self.env.confirm_delete = Some(name);
                    self.status = "d de nuevo para borrar".into();
                }
            }
            _ => {}
        }
        let _ = id;
        self.bump();
    }

    fn open_diagnostics(&mut self, id: u64) {
        let n = lsp::flatten_diagnostics(&self.diagnostics).len();
        self.diag_selected = self.diag_selected.min(n.saturating_sub(1));
        self.show_view(id, ViewKind::Diagnostics);
        self.bump();
    }

    fn diagnostics_key(&mut self, id: u64, code: KeyCode) {
        let items = lsp::flatten_diagnostics(&self.diagnostics);
        let n = items.len();
        match code {
            KeyCode::Char('j') | KeyCode::Down => {
                if n > 0 {
                    self.diag_selected = (self.diag_selected + 1).min(n - 1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.diag_selected = self.diag_selected.saturating_sub(1);
            }
            KeyCode::Char('g') => self.diag_selected = 0,
            KeyCode::Char('G') => self.diag_selected = n.saturating_sub(1),
            KeyCode::Enter => {
                if let Some((path, d)) = items.get(self.diag_selected) {
                    let (path, line, col) = (path.clone(), d.line, d.start);
                    self.open_file(id, path);
                    self.with_editor(id, |ed| ed.set_cursor_xy(col as u32, line as u32));
                }
            }
            _ => {}
        }
        self.bump();
    }

    fn request_definition(&mut self, id: u64) {
        let Some((path, line, col)) = self.editor_position(id) else {
            return;
        };
        let Some(lsp) = &mut self.lsp else {
            self.status = "LSP no conectado".into();
            return;
        };
        match lsp.definition(&path, line, col) {
            Ok(id) => {
                self.lsp_pending.insert(id, LspPending::Definition);
            }
            Err(e) => self.status = format!("LSP definition: {e}"),
        }
    }

    fn open_graveyard(&mut self, id: u64) {
        self.reload_graveyard();
        self.show_view(id, ViewKind::Graveyard);
        self.bump();
    }

    /// Carga los drafts que no corresponden a archivos ya abiertos.
    fn reload_graveyard(&mut self) {
        let open = self.open_files();
        let drafts: Vec<_> = autosave::list_drafts(&self.drafts_dir())
            .into_iter()
            .filter(|d| !open.contains(&d.path))
            .collect();
        self.graveyard.load(drafts);
    }

    fn graveyard_key(&mut self, id: u64, code: KeyCode) {
        match code {
            KeyCode::Char('j') | KeyCode::Down => self.graveyard.select(1),
            KeyCode::Char('k') | KeyCode::Up => self.graveyard.select(-1),
            KeyCode::Char('g') => self.graveyard.selected = 0,
            KeyCode::Char('G') => {
                self.graveyard.selected = self.graveyard.entries.len().saturating_sub(1);
            }
            KeyCode::Enter => {
                if let Some(entry) = self.graveyard.selected_entry() {
                    let path = entry.path.clone();
                    self.open_file(id, path);
                }
            }
            KeyCode::Char('x') | KeyCode::Char('d') => {
                if let Some(entry) = self.graveyard.selected_entry() {
                    let path = entry.path.clone();
                    autosave::delete_draft(&self.drafts_dir(), &path);
                    self.status = format!("descartado {}", path.display());
                    self.reload_graveyard();
                }
            }
            KeyCode::Char('r') => self.reload_graveyard(),
            _ => {}
        }
        self.bump();
    }

    fn history_key(&mut self, id: u64, code: KeyCode) {
        let len = self.console.history.len();
        match code {
            KeyCode::Char('j') | KeyCode::Down => self.history.select(1, len),
            KeyCode::Char('k') | KeyCode::Up => self.history.select(-1, len),
            KeyCode::Char('g') => self.history.selected = 0,
            KeyCode::Char('G') => self.history.selected = len.saturating_sub(1),
            KeyCode::Enter => {
                let Some(entry) = self.console.history.get(self.history.selected).cloned() else {
                    return;
                };
                self.console.input = entry;
                self.console.end();
                self.focus_console(id);
            }
            KeyCode::Char('d') => {
                if self.history.selected < len {
                    self.console.history.remove(self.history.selected);
                    self.history.clamp(self.console.history.len());
                    self.dirty_layout = true;
                }
            }
            _ => {}
        }
        self.bump();
    }

    fn help_key(&mut self, code: KeyCode) {
        // Búsqueda integrada: mientras se escribe, captura el texto.
        if self.help.searching {
            match code {
                KeyCode::Esc => {
                    self.help.searching = false;
                    self.help.query.clear();
                    self.help.scroll = 0;
                }
                KeyCode::Enter => self.help.searching = false,
                KeyCode::Backspace => {
                    self.help.query.pop();
                    self.help.scroll = 0;
                }
                KeyCode::Char(c) if !c.is_control() => {
                    self.help.query.push(c);
                    self.help.scroll = 0;
                }
                _ => {}
            }
            self.bump();
            return;
        }
        match code {
            KeyCode::Char('/') => {
                self.help.searching = true;
                self.help.query.clear();
                self.help.scroll = 0;
            }
            KeyCode::Esc => {
                self.help.query.clear();
                self.help.scroll = 0;
            }
            KeyCode::Char('n') => self.help.jump(1),
            KeyCode::Char('N') => self.help.jump(-1),
            KeyCode::Char('j') | KeyCode::Down => self.help.scroll_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.help.scroll_by(-1),
            KeyCode::PageDown => self.help.scroll_by(20),
            KeyCode::PageUp => self.help.scroll_by(-20),
            KeyCode::Char('g') => self.help.scroll = 0,
            KeyCode::Char('G') => {
                self.help.scroll = self.help.matches().len().saturating_sub(1);
            }
            KeyCode::Char('r') => {
                let topic = self.help.topic.clone();
                self.request_help(topic);
            }
            _ => {}
        }
        self.bump();
    }

    fn packages_key(&mut self, _id: u64, code: KeyCode) {
        if self.packages.input.is_some() {
            match code {
                KeyCode::Esc => self.packages.close_install_input(),
                KeyCode::Backspace => self.packages.install_backspace(),
                KeyCode::Enter => match self.packages.take_install_names() {
                    Ok(pkgs) => self.request_install(pkgs),
                    Err(e) => self.packages.install_error(&e),
                },
                KeyCode::Char(c) => self.packages.install_push(c),
                _ => {}
            }
            self.bump();
            return;
        }
        match code {
            KeyCode::Char('j') | KeyCode::Down => self.packages.select(1),
            KeyCode::Char('k') | KeyCode::Up => self.packages.select(-1),
            KeyCode::Char('g') => self.packages.selected = 0,
            KeyCode::Char('G') => {
                self.packages.selected = self.packages.rows.len().saturating_sub(1);
            }
            KeyCode::Char('r') => self.request_packages(),
            KeyCode::Char('i') => self.packages.open_install_input(),
            KeyCode::Enter => {
                let Some(row) = self.packages.selected_row() else {
                    return;
                };
                let name = row.name.clone();
                let code = if row.attached {
                    format!("detach(\"package:{name}\", unload = TRUE)")
                } else {
                    format!("library({name})")
                };
                self.execute(code, Dest::Console);
            }
            _ => {}
        }
        self.bump();
    }

    fn viewer_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('j') | KeyCode::Down => self.viewer.scroll_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.viewer.scroll_by(-1),
            KeyCode::PageDown | KeyCode::Char(' ') => self.viewer.scroll_by(20),
            KeyCode::PageUp => self.viewer.scroll_by(-20),
            KeyCode::Char('g') => self.viewer.scroll = 0,
            KeyCode::Char('G') => self.viewer.scroll = usize::MAX / 2,
            KeyCode::Char('n') => self.viewer.next_chunk(1),
            KeyCode::Char('N') => self.viewer.next_chunk(-1),
            KeyCode::Enter => {
                if let Some(chunk) = self.viewer.current_chunk() {
                    self.execute(chunk, Dest::Console);
                }
            }
            _ => {}
        }
        self.bump();
    }

    /// Renderiza el editor enfocado (Rmd→MD si corresponde) en la vista Viewer.
    fn open_viewer(&mut self, id: u64) {
        let Some((path, text)) = self.with_editor(id, |ed| (ed.path.clone(), ed.text())) else {
            self.status = "Viewer: enfocá un editor primero".into();
            return;
        };
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Viewer")
            .to_string();
        let rmd = matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("Rmd") | Some("rmd") | Some("qmd")
        );
        if rmd {
            self.viewer.show_rmd(title, Some(path), &text);
        } else {
            self.viewer.show_markdown(title, Some(path), &text);
        }
        self.show_view(id, ViewKind::Viewer);
        self.bump();
    }

    fn dataviewer_key(&mut self, id: u64, code: KeyCode) {
        // Input del filtro: captura todo mientras está activo.
        if self.dataviewer.filtering {
            match code {
                KeyCode::Esc => {
                    self.dataviewer.filter.clear();
                    self.dataviewer.filtering = false;
                    self.dataviewer.page = 0;
                    self.dataviewer.selected = 0;
                }
                KeyCode::Enter => self.dataviewer.filtering = false,
                KeyCode::Backspace => {
                    self.dataviewer.filter.pop();
                    self.dataviewer.page = 0;
                    self.dataviewer.selected = 0;
                }
                KeyCode::Char(c) if !c.is_control() => {
                    self.dataviewer.filter.push(c);
                    self.dataviewer.page = 0;
                    self.dataviewer.selected = 0;
                }
                _ => {}
            }
            self.bump();
            return;
        }
        match code {
            KeyCode::Char('j') | KeyCode::Down => self.dataviewer.select(1),
            KeyCode::Char('k') | KeyCode::Up => self.dataviewer.select(-1),
            KeyCode::Char('l') | KeyCode::Right => self.dataviewer.hscroll += 1,
            KeyCode::Char('h') | KeyCode::Left => {
                self.dataviewer.hscroll = self.dataviewer.hscroll.saturating_sub(1);
            }
            KeyCode::Char('0') => self.dataviewer.hscroll = 0,
            KeyCode::Char('n') | KeyCode::PageDown => self.dataviewer.next_page(1),
            KeyCode::Char('p') | KeyCode::PageUp => self.dataviewer.next_page(-1),
            KeyCode::Char('g') => {
                self.dataviewer.page = 0;
                self.dataviewer.selected = 0;
            }
            KeyCode::Char('G') => {
                self.dataviewer.page = self.dataviewer.page_count().saturating_sub(1);
                self.dataviewer.selected = 0;
            }
            KeyCode::Char('s') => self.dataviewer.cycle_sort(),
            KeyCode::Char('S') => self.dataviewer.toggle_sort_dir(),
            KeyCode::Char('f') | KeyCode::Char('/') => self.dataviewer.filtering = true,
            KeyCode::Char('y') => {
                let text = self
                    .dataviewer
                    .page_rows()
                    .get(self.dataviewer.selected)
                    .map(|row| row.join("\t"));
                if let Some(text) = text {
                    self.copy_to_clipboard(id, text);
                }
            }
            KeyCode::Char('Y') => {
                let text: Vec<String> = self
                    .dataviewer
                    .page_rows()
                    .iter()
                    .map(|row| row.join("\t"))
                    .collect();
                self.copy_to_clipboard(id, text.join("\n"));
            }
            KeyCode::Char('1') => self.refresh_dataviewer(DataMode::Data),
            KeyCode::Char('2') => self.refresh_dataviewer(DataMode::Describe),
            KeyCode::Char('3') => self.refresh_dataviewer(DataMode::Frequency),
            KeyCode::Char('4') => self.refresh_dataviewer(DataMode::Structure),
            _ => {}
        }
        self.bump();
    }

    fn files_key(&mut self, id: u64, code: KeyCode) {
        match code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.with_files(id, |f| f.select(1));
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.with_files(id, |f| f.select(-1));
            }
            KeyCode::Char('h') | KeyCode::Backspace => {
                self.with_files(id, |f| {
                    f.up();
                });
            }
            KeyCode::Char('r') => {
                self.with_files(id, |f| f.reload());
            }
            KeyCode::Char('.') => {
                self.with_files(id, |f| {
                    f.show_hidden = !f.show_hidden;
                    f.reload();
                });
            }
            KeyCode::Char('t') => {
                let cwd = self
                    .with_files(id, |f| f.cwd.clone())
                    .unwrap_or_else(|| self.cwd.clone());
                self.open_terminal_at(id, cwd);
            }
            KeyCode::Char('J') => {
                if let Some(Some(path)) = self.with_files(id, |f| f.selected_path()) {
                    let is_r = matches!(
                        path.extension().and_then(|e| e.to_str()),
                        Some("R") | Some("r") | Some("Rmd") | Some("rmd")
                    );
                    if is_r {
                        self.start_job(path);
                    } else {
                        self.status = "J sólo sobre scripts .R/.Rmd".into();
                    }
                }
            }
            KeyCode::Enter => {
                let path = self.with_files(id, |f| f.enter());
                if let Some(Some(path)) = path {
                    self.open_file(id, path);
                }
            }
            _ => {}
        }
        self.bump();
    }

    fn plots_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('n') | KeyCode::Right => self.plots.next(),
            KeyCode::Char('p') | KeyCode::Left => self.plots.prev(),
            KeyCode::Char('z') => self.plots.zoom = !self.plots.zoom,
            KeyCode::Char('e') => {
                let dir = self.paths.session_dir.join("plots");
                match self.plots.export_active(&dir) {
                    Ok(Some(path)) => self.status = format!("exportado {}", path.display()),
                    Ok(None) => self.status = "no hay plot para exportar".into(),
                    Err(e) => self.status = format!("export: {e}"),
                }
            }
            KeyCode::Char('d') => self.plots.delete_active(),
            KeyCode::Char('c') => self.plots.clear(),
            _ => {}
        }
        self.bump();
    }

    // ---------- consola de comandos `:` ----------

    fn can_open_cmdline(&self, id: u64) -> bool {
        let mode = self.mode(id);
        match self.focused_tag(id) {
            Some(ViewTag::Editor) => {
                let search = self
                    .focused_editor(id)
                    .map(|e| e.search.active)
                    .unwrap_or(false);
                mode != Mode::Insert && !search && self.completion.is_none()
            }
            Some(ViewTag::Console) => mode != Mode::Insert,
            Some(ViewTag::Terminal) => mode != Mode::Insert,
            Some(ViewTag::Packages) => self.packages.input.is_none(),
            Some(_) => true,
            None => false,
        }
    }

    fn open_cmdline(&mut self, id: u64) {
        if let Some(c) = self.clients.get_mut(&id) {
            c.menu = None;
            c.cmdline.active = true;
            c.cmdline.input.clear();
            c.cmdline.cursor = 0;
            c.cmdline.hist_idx = None;
            c.cmdline.suggestion = cmdline_suggestion("");
        }
        self.bump();
    }

    fn cmdline_key(&mut self, id: u64, code: KeyCode, mods: Mods) -> Action {
        let Some(c) = self.clients.get_mut(&id) else {
            return Action::None;
        };
        let line = &mut c.cmdline;
        match code {
            KeyCode::Esc => {
                line.active = false;
                line.suggestion.clear();
                self.bump();
                return Action::None;
            }
            KeyCode::Enter => {
                let input = line.input.trim().to_string();
                line.active = false;
                line.suggestion.clear();
                if input.is_empty() {
                    self.bump();
                    return Action::None;
                }
                if line.history.last().map(|h| h != &input).unwrap_or(true) {
                    line.history.push(input.clone());
                }
                line.hist_idx = None;
                self.bump();
                return self.execute_cmdline(id, &input);
            }
            KeyCode::Tab => {
                if !line.suggestion.is_empty() {
                    line.input = line.suggestion.clone();
                    line.cursor = line.input.len();
                }
            }
            KeyCode::Up => {
                if !line.history.is_empty() {
                    let idx = match line.hist_idx {
                        Some(i) => i.saturating_sub(1),
                        None => line.history.len() - 1,
                    };
                    line.hist_idx = Some(idx);
                    line.input = line.history[idx].clone();
                    line.cursor = line.input.len();
                }
            }
            KeyCode::Down => match line.hist_idx {
                Some(i) if i + 1 < line.history.len() => {
                    line.hist_idx = Some(i + 1);
                    line.input = line.history[i + 1].clone();
                    line.cursor = line.input.len();
                }
                _ => {
                    line.hist_idx = None;
                    line.input.clear();
                    line.cursor = 0;
                }
            },
            KeyCode::Backspace => {
                if line.cursor > 0 {
                    let prev = prev_char_boundary(&line.input, line.cursor);
                    line.input.replace_range(prev..line.cursor, "");
                    line.cursor = prev;
                }
            }
            KeyCode::Delete => {
                if line.cursor < line.input.len() {
                    let next = next_char_boundary(&line.input, line.cursor);
                    line.input.replace_range(line.cursor..next, "");
                }
            }
            KeyCode::Left => line.cursor = prev_char_boundary(&line.input, line.cursor),
            KeyCode::Right => line.cursor = next_char_boundary(&line.input, line.cursor),
            KeyCode::Home => line.cursor = 0,
            KeyCode::End => line.cursor = line.input.len(),
            KeyCode::Char(ch) if !mods.ctrl && !mods.alt => {
                line.input.insert(line.cursor, ch);
                line.cursor += ch.len_utf8();
            }
            _ => {}
        }
        line.suggestion = cmdline_suggestion(&line.input);
        self.bump();
        Action::None
    }

    fn execute_cmdline(&mut self, id: u64, line: &str) -> Action {
        let mut parts = line.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        match cmd {
            "w" => self.save_file(id),
            "wa" => self.save_all(),
            "q" => self.close_active_view(id),
            // `:q!` sale de la app (detach) como en vim.
            "q!" | "qa" | "qa!" => return Action::Detach,
            "wq" => {
                self.save_file(id);
                self.close_active_view(id);
            }
            "enew" => self.new_scratch_editor(id),
            "newproject" => self.new_project(id, arg),
            "undo" => {
                self.with_editor(id, |ed| ed.send_key(CKey::Char('z'), CModifiers::CONTROL));
            }
            "redo" => {
                self.with_editor(id, |ed| {
                    ed.send_key(CKey::Char('Z'), CModifiers::CONTROL | CModifiers::SHIFT)
                });
            }
            "find" => {
                if self.focused_tag(id) == Some(ViewTag::Editor) {
                    self.with_editor(id, |ed| ed.search_open());
                }
            }
            "run" => self.run_from_editor(id, false),
            "source" => self.run_from_editor(id, true),
            "paste" => {
                let reg = self.register.clone();
                if !reg.is_empty() {
                    self.with_editor(id, |ed| ed.insert_text(&reg));
                }
            }
            "clearplots" => self.plots.clear(),
            "plot" => self.plot_command(arg),
            "data" => {
                if arg.is_empty() {
                    self.status = "data: usa :data <nombre|expr>".into();
                } else {
                    self.open_data_expr(id, arg);
                }
            }
            "compute" => {
                let mut context = self.compute_context(id);
                // El comando se escribe en la consola: su salida se ve ahí.
                context.view_tag = "console".into();
                self.compute(id, arg.to_string(), context);
            }
            "plotselected" => {
                let mut it = arg.split_whitespace();
                let obj = it.next().unwrap_or("");
                let width = it.next().and_then(|s| s.parse().ok()).unwrap_or(640);
                let height = it.next().and_then(|s| s.parse().ok()).unwrap_or(480);
                self.plot_selected(id, obj.to_string(), width, height);
            }
            "e" => {
                if arg.is_empty() {
                    self.status = "e: falta la ruta".into();
                } else {
                    self.open_file(id, PathBuf::from(arg));
                }
            }
            "sp" => self.split_focused(id, SplitDir::Horizontal),
            "vsp" => self.split_focused(id, SplitDir::Vertical),
            "only" => self.only_focused(id),
            "restart" => self.restart_kernel(),
            "interrupt" => self.interrupt(),
            "clear" => self.console.clear(),
            "ws" => self.ws_command(id, arg),
            "ls" => {
                self.console
                    .system(format!("workspaces: {}", self.workspace_names()));
                self.status = self.workspace_names();
            }
            "env" => {
                self.show_view(id, ViewKind::Environment);
                self.request_env();
            }
            "files" => {
                let cwd = self.cwd.clone();
                self.show_view(id, ViewKind::Files(FilesState::new(cwd)));
            }
            "plots" => {
                self.show_view(id, ViewKind::Plots);
            }
            "term" => self.focus_terminal(id),
            "console" => self.focus_console(id),
            "history" => self.open_history(id),
            "help" => {
                self.show_view(id, ViewKind::Help);
                if arg.is_empty() {
                    if self.help.topic.is_none() {
                        self.status = "help: falta el tema".into();
                    }
                } else {
                    self.request_help(Some(arg.to_string()));
                }
            }
            "packages" => self.open_packages(id),
            "install" => {
                let pkgs: Vec<String> = arg.split_whitespace().map(str::to_string).collect();
                if pkgs.is_empty() {
                    self.status = "install: falta el paquete".into();
                } else {
                    self.request_install(pkgs);
                }
            }
            "viewer" => self.open_viewer(id),
            "graveyard" => self.open_graveyard(id),
            "diag" => self.open_diagnostics(id),
            "jobs" => self.open_jobs(id),
            "debug" => self.open_debug(id),
            "job" => {
                let script = if arg.is_empty() {
                    self.with_editor(id, |ed| ed.path.clone())
                } else {
                    Some(self.cwd.join(arg))
                };
                match script {
                    Some(path) => self.start_job(path),
                    None => self.status = "job: sin archivo".into(),
                }
            }
            "stopjob" => {
                if let Some(job_id) = self.jobs.jobs.get(self.jobs_state.selected).map(|j| j.id) {
                    self.jobs.kill(job_id);
                } else {
                    self.status = "stopjob: no hay job seleccionado".into();
                }
            }
            "bp" => self.toggle_breakpoint(id),
            "bl" => self.list_breakpoints(),
            "continue" => self.dap_step(|d, t| d.continue_(t)),
            "next" => self.dap_step(|d, t| d.next(t)),
            "stepin" => self.dap_step(|d, t| d.step_in(t)),
            "stepout" => self.dap_step(|d, t| d.step_out(t)),
            "stop" => {
                if let Some(d) = &mut self.dap {
                    let _ = d.disconnect(false);
                }
                self.debug.reset();
            }
            "browser" => self.execute("browser()".into(), Dest::Console),
            "detach" => {
                self.bump();
                return Action::Detach;
            }
            "keys" => self.show_keys(id),
            "layout" => self.layout_command(id, arg),
            "session" | "name" => {
                let value = if cmd == "name" {
                    arg.trim().to_string()
                } else {
                    let mut it = arg.splitn(2, char::is_whitespace);
                    let sub = it.next().unwrap_or("");
                    let rest = it.next().unwrap_or("").trim();
                    if sub == "name" || sub.is_empty() {
                        rest.to_string()
                    } else {
                        String::new()
                    }
                };
                if !value.is_empty() {
                    self.session_name = Some(value.clone());
                    self.status = format!("sesión: {value}");
                    self.dirty_layout = true;
                } else if let Some(current) = &self.session_name {
                    self.status = format!("sesión: {current} (usá :session name <n>)");
                } else {
                    self.status = "session: usá :session name <nombre>".into();
                }
            }
            "toolbar" => {
                let enabled = match arg {
                    "on" => true,
                    "off" => false,
                    _ => {
                        self.status = "toolbar: on|off".into();
                        self.bump();
                        return Action::None;
                    }
                };
                if let Some(c) = self.clients.get_mut(&id) {
                    c.toolbar = enabled;
                }
                self.status = format!("toolbar: {}", if enabled { "on" } else { "off" });
            }
            "mouse" => {
                let enabled = match arg {
                    "on" => true,
                    "off" => false,
                    _ => {
                        self.status = "mouse: on|off".into();
                        self.bump();
                        return Action::None;
                    }
                };
                if let Some(c) = self.clients.get_mut(&id) {
                    c.mouse = enabled;
                    c.outbox.push(Response::SetMouse(enabled));
                }
                self.status = if enabled {
                    "mouse: on".into()
                } else {
                    "mouse: off".into()
                };
            }
            "add" => {
                let mut it = arg.splitn(2, char::is_whitespace);
                let name = it.next().unwrap_or("");
                let value = it.next().unwrap_or("").trim();
                if name.is_empty() || value.is_empty() {
                    self.status = "add: usa :add <nombre> <comando...>".into();
                } else if COMMANDS.contains(&name) {
                    self.status = format!("add: '{name}' ya es un comando");
                } else {
                    self.commands
                        .aliases
                        .insert(name.to_string(), value.to_string());
                    self.save_commands();
                    self.status = format!("alias :{name} = {value}");
                }
            }
            "del" => {
                if self.commands.aliases.remove(arg).is_some() {
                    self.save_commands();
                    self.status = format!("alias :{arg} borrado");
                } else {
                    self.status = format!("del: no existe el alias {arg}");
                }
            }
            "aliases" => {
                let list: Vec<String> = self
                    .commands
                    .aliases
                    .iter()
                    .map(|(k, v)| format!(":{k} = {v}"))
                    .collect();
                let text = if list.is_empty() {
                    "sin alias".to_string()
                } else {
                    list.join(" · ")
                };
                self.console.system(text.clone());
                self.status = text;
            }
            other => {
                if let Some(action) = self.run_alias(id, other, arg) {
                    return action;
                }
                self.status = format!("comando desconocido: {other}");
            }
        }
        self.bump();
        Action::None
    }

    /// Persiste alias/layouts en `commands.toml`.
    fn save_commands(&mut self) {
        if let Err(e) = self.commands.save(&self.commands_path) {
            self.status = format!("commands.toml: {e}");
        }
    }

    /// Abre el DataViewer de una expresión: nombre simple directo, o evaluada
    /// a `..mysis_view` y luego mostrada.
    fn open_data_expr(&mut self, id: u64, expr: &str) {
        let expr = expr.trim();
        if is_identifier(expr) {
            self.request_dataviewer(id, expr.to_string(), DataMode::Data);
            return;
        }
        self.execute(
            format!("..mysis_view <- {expr}"),
            Dest::View {
                client: id,
                name: "..mysis_view".into(),
                started: Instant::now(),
            },
        );
    }

    /// Candidatos locales para Tab en la consola: comandos `:`, objetos del
    /// Environment e historial.
    fn completion_candidates(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if self.console.input.trim_start().starts_with(':') {
            out.extend(COMMANDS.iter().map(|c| format!(":{c}")));
        }
        out.extend(self.env.rows.iter().map(|r| r.name.clone()));
        out.extend(self.console.history.iter().rev().cloned());
        out
    }

    // ---------- copiar al portapapeles ----------

    /// Vistas de solo lectura con texto copiable (Normal).
    fn can_copy(&self, id: u64) -> bool {
        if self.mode(id) == Mode::Insert {
            return false;
        }
        matches!(
            self.focused_tag(id),
            Some(ViewTag::Help | ViewTag::Viewer | ViewTag::Jobs | ViewTag::Console)
        )
    }

    /// Líneas de texto de la vista enfocada.
    fn view_text(&self, id: u64) -> Option<Vec<String>> {
        match self.focused_tag(id)? {
            ViewTag::Help => Some(
                self.help
                    .matches()
                    .iter()
                    .filter_map(|i| self.help.lines.get(*i).cloned())
                    .collect(),
            ),
            ViewTag::Viewer => Some(self.viewer.markdown.lines().map(str::to_string).collect()),
            ViewTag::Jobs => self
                .jobs
                .jobs
                .get(self.jobs_state.selected)
                .map(|j| j.lines.iter().cloned().collect()),
            ViewTag::Console => {
                let mut lines: Vec<String> = self
                    .console
                    .lines
                    .iter()
                    .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                    .collect();
                if let Some(pending) = self.console.pending_line() {
                    lines.push(pending);
                }
                lines.push(format!("{}{}", self.console.prompt(), self.console.input));
                Some(lines)
            }
            _ => None,
        }
    }

    /// Offset de scroll de la vista (para anclar la selección).
    fn view_scroll(&self, id: u64) -> usize {
        match self.focused_tag(id) {
            Some(ViewTag::Help) => self.help.scroll,
            Some(ViewTag::Viewer) => self.viewer.scroll,
            Some(ViewTag::Jobs) => self.jobs_state.scroll,
            _ => 0,
        }
    }

    fn copy_all(&mut self, id: u64) {
        let Some(lines) = self.view_text(id) else {
            return;
        };
        let last = lines.len().saturating_sub(1);
        self.copy_range(id, 0, last);
    }

    fn copy_selection(&mut self, id: u64, end: usize) {
        let anchor = self
            .clients
            .get(&id)
            .and_then(|c| c.copy_anchor)
            .unwrap_or(0);
        if let Some(c) = self.clients.get_mut(&id) {
            c.copy_anchor = None;
        }
        self.copy_range(id, anchor.min(end), anchor.max(end));
    }

    fn copy_range(&mut self, id: u64, start: usize, end: usize) {
        let Some(lines) = self.view_text(id) else {
            return;
        };
        if lines.is_empty() {
            self.status = "nada que copiar".into();
            self.bump();
            return;
        }
        let a = start.min(lines.len() - 1);
        let b = end.min(lines.len() - 1).max(a);
        let text = lines[a..=b].join("\n");
        self.copy_to_clipboard(id, text);
    }

    /// Registro interno + portapapeles del sistema (OSC 52 vía cliente).
    fn copy_to_clipboard(&mut self, id: u64, text: String) {
        if text.is_empty() {
            self.status = "nada que copiar".into();
            self.bump();
            return;
        }
        self.register = text.clone();
        if let Some(c) = self.clients.get_mut(&id) {
            c.outbox.push(Response::Clipboard(text.clone()));
        }
        self.status = format!("copiado ({} bytes)", text.len());
        self.bump();
    }

    /// `:plot [next|prev|goto <id>|save <nombre> [id]|list]...` (se encadenan).
    fn plot_command(&mut self, arg: &str) {
        let mut it = arg.split_whitespace().peekable();
        if it.peek().is_none() {
            self.show_view(self.last_client.unwrap_or(0), ViewKind::Plots);
        }
        while let Some(cmd) = it.next() {
            match cmd {
                "next" => self.plots.next(),
                "prev" => self.plots.prev(),
                "list" => {
                    let ids: Vec<String> =
                        self.plots.items.iter().map(|i| i.id.to_string()).collect();
                    self.status = if ids.is_empty() {
                        "sin plots".into()
                    } else {
                        format!("plots: {}", ids.join(", "))
                    };
                }
                "goto" => match it.next().and_then(|n| n.parse::<u64>().ok()) {
                    Some(id) if self.plots.goto_id(id) => {
                        self.status = format!("plot {id}");
                    }
                    Some(id) => self.status = format!("plot: no existe {id}"),
                    None => self.status = "plot goto: falta el id".into(),
                },
                "save" => {
                    let name = it.next().map(str::to_string);
                    let id = match it.peek().and_then(|n| n.parse::<u64>().ok()) {
                        Some(id) => {
                            it.next();
                            Some(id)
                        }
                        None => None,
                    };
                    let target = match &name {
                        Some(name) => self.expand_path(name),
                        None => {
                            let id = id.or_else(|| self.plots.active_id()).unwrap_or(0);
                            self.cwd.join(format!("plot-{id}.png"))
                        }
                    };
                    match self.plots.export_to(id, &target) {
                        Ok(Some(path)) => self.status = format!("guardado {}", path.display()),
                        Ok(None) => self.status = "plot: no hay plot para guardar".into(),
                        Err(e) => self.status = format!("plot save: {e}"),
                    }
                }
                other => self.status = format!("plot: subcomando desconocido {other}"),
            }
        }
        self.bump();
    }

    /// `:enew`: editor scratch nuevo en el cwd.
    fn new_scratch_editor(&mut self, id: u64) {
        let mut n = 1;
        let path = loop {
            let p = self.cwd.join(format!("scratch-{n}.R"));
            if !p.exists() {
                break p;
            }
            n += 1;
        };
        self.open_file(id, path.clone());
        self.status = format!("nuevo: {}", path.display());
    }

    fn expand_path(&self, p: &str) -> PathBuf {
        if let Some(rest) = p.strip_prefix("~/") {
            if let Some(home) = std::env::var_os("HOME") {
                return PathBuf::from(home).join(rest);
            }
        }
        let path = PathBuf::from(p);
        if path.is_absolute() {
            path
        } else {
            self.cwd.join(path)
        }
    }

    /// `:newproject <ruta> [empty|r-package|quarto|shiny] [--no-git]`.
    fn new_project(&mut self, id: u64, arg: &str) {
        let mut path = None;
        let mut template = "empty";
        let mut git = true;
        for word in arg.split_whitespace() {
            match word {
                "--no-git" => git = false,
                "empty" | "r-package" | "quarto" | "shiny" => template = word,
                other => path = Some(self.expand_path(other)),
            }
        }
        let Some(dir) = path else {
            self.status =
                "newproject: usá :newproject <ruta> [empty|r-package|quarto|shiny] [--no-git]"
                    .into();
            return;
        };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.status = format!("newproject: {e}");
            return;
        }
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("proyecto")
            .to_string();
        let mut errors = Vec::new();
        for (rel, content) in project_template(&name, template) {
            let target = dir.join(rel);
            if target.exists() {
                continue;
            }
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = std::fs::write(&target, content) {
                errors.push(format!("{rel}: {e}"));
            }
        }
        let gitignore = dir.join(".gitignore");
        if !gitignore.exists() {
            let _ = std::fs::write(
                &gitignore,
                ".Rhistory\n.RData\n.Rproj.user\n*.Rproj.user\n",
            );
        }
        if git {
            match ProcessCommand::new("git")
                .arg("init")
                .current_dir(&dir)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
            {
                Ok(st) if st.success() => {}
                Ok(st) => errors.push(format!("git init: {st}")),
                Err(e) => errors.push(format!("git init: {e}")),
            }
        }
        self.status = if errors.is_empty() {
            format!("proyecto creado: {}", dir.display())
        } else {
            format!("proyecto con errores: {}", errors.join(" · "))
        };
        // Abrir el proyecto: ventana nueva en --window, Files si no.
        if self.clients.get(&id).map(|c| c.window).unwrap_or(false) {
            if let Some(c) = self.clients.get_mut(&id) {
                c.outbox.push(Response::OpenWindowAt(dir.display().to_string()));
            }
        } else {
            self.show_view(id, ViewKind::Files(FilesState::new(dir)));
        }
    }

    /// `:layout`, `:layout save <n>`, `:layout <n>`, `:layout delete <n>`.
    fn layout_command(&mut self, id: u64, arg: &str) {
        let mut it = arg.splitn(2, char::is_whitespace);
        let sub = it.next().unwrap_or("");
        let name = it.next().unwrap_or("").trim();
        match (sub, name) {
            ("", _) | ("list", _) => {
                let names: Vec<&str> = self.commands.layouts.keys().map(String::as_str).collect();
                self.status = if names.is_empty() {
                    "sin layouts guardados".into()
                } else {
                    format!("layouts: {}", names.join(", "))
                };
            }
            ("save", n) if !n.is_empty() => {
                let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
                    return;
                };
                let Some(saved) = self.saved_workspace(ws_id) else {
                    self.status = "layout: workspace vacío".into();
                    return;
                };
                self.commands.layouts.insert(n.to_string(), saved);
                self.save_commands();
                self.status = format!("layout guardado: {n}");
            }
            ("delete", n) if !n.is_empty() => {
                if self.commands.layouts.remove(n).is_some() {
                    self.save_commands();
                    self.status = format!("layout borrado: {n}");
                } else {
                    self.status = format!("layout: no existe {n}");
                }
            }
            ("save" | "delete", _) => {
                self.status = format!("layout: usa :layout {sub} <nombre>");
            }
            (n, _) => self.apply_layout(id, n),
        }
    }

    fn saved_workspace(&self, ws_id: u32) -> Option<SavedWorkspace> {
        self.to_session_file()
            .workspaces
            .into_iter()
            .find(|w| w.id == ws_id)
    }

    fn apply_layout(&mut self, id: u64, name: &str) {
        let Some(saved) = self.commands.layouts.get(name).cloned() else {
            self.status = format!("layout: no existe {name}");
            return;
        };
        let Some((panes, layout, focused)) = self.build_workspace_views(&saved, &[]) else {
            self.status = format!("layout {name}: sin vistas válidas");
            return;
        };
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) {
            // Las terminales del layout reemplazado se cierran.
            for pane in ws.panes.values_mut() {
                for view in &mut pane.views {
                    if let ViewKind::Terminal(t) = &mut view.kind {
                        t.kill();
                    }
                }
            }
            ws.panes = panes;
            ws.layout = layout;
            ws.focused = focused;
        }
        self.dirty_layout = true;
        self.status = format!("layout aplicado: {name}");
    }

    /// Expande `:<name> [arg]` si existe el alias; corta la recursión a 5.
    fn run_alias(&mut self, id: u64, name: &str, arg: &str) -> Option<Action> {
        let mut line = self.commands.aliases.get(name)?.clone();
        if !arg.is_empty() {
            line.push(' ');
            line.push_str(arg);
        }
        if self.cmd_depth >= 5 {
            self.status = format!("alias {name}: demasiada recursión");
            return Some(Action::None);
        }
        self.cmd_depth += 1;
        let action = self.execute_cmdline(id, &line);
        self.cmd_depth -= 1;
        Some(action)
    }

    /// Recalcula el ratio de un split al arrastrar su borde.
    fn resize_split(&mut self, id: u64, hit: &SplitHit, col: u16, row: u16) {
        let new_ratio = match hit.dir {
            SplitDir::Vertical => {
                (col as u32).saturating_sub(hit.area.x as u32) * 100 / hit.area.width.max(1) as u32
            }
            SplitDir::Horizontal => {
                (row as u32).saturating_sub(hit.area.y as u32) * 100 / hit.area.height.max(1) as u32
            }
        }
        .clamp(10, 90) as u16;
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) else {
            return;
        };
        if let Some(LayoutNode::Split { ratio, .. }) = split_at_mut(&mut ws.layout, &hit.path) {
            *ratio = new_ratio;
        }
        self.dirty_layout = true;
        self.bump();
    }

    /// Teclas con un menú desplegable abierto.
    fn menu_key(&mut self, id: u64, code: KeyCode) -> Action {
        let Some(mut menu) = self.clients.get(&id).and_then(|c| c.menu) else {
            return Action::None;
        };
        let menus = MENUS.len();
        let entries = MENUS[menu.index].1.len();
        match code {
            KeyCode::Esc => {
                if let Some(c) = self.clients.get_mut(&id) {
                    c.menu = None;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                menu.selected = (menu.selected + entries - 1) % entries;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                menu.selected = (menu.selected + 1) % entries;
            }
            KeyCode::Left => {
                menu.index = (menu.index + menus - 1) % menus;
                menu.selected = 0;
            }
            KeyCode::Right => {
                menu.index = (menu.index + 1) % menus;
                menu.selected = 0;
            }
            KeyCode::Enter => {
                if let Some(c) = self.clients.get_mut(&id) {
                    c.menu = Some(menu);
                }
                return self.activate_menu(id);
            }
            KeyCode::Char(c) => {
                let lc = c.to_ascii_lowercase();
                if let Some(idx) = MENUS[menu.index]
                    .1
                    .iter()
                    .position(|(label, _)| label.to_lowercase().starts_with(lc))
                {
                    menu.selected = idx;
                }
            }
            _ => {}
        }
        if let Some(c) = self.clients.get_mut(&id) {
            c.menu = Some(menu);
        }
        self.bump();
        Action::None
    }

    fn activate_menu(&mut self, id: u64) -> Action {
        let Some(menu) = self.clients.get(&id).and_then(|c| c.menu) else {
            return Action::None;
        };
        let cmd = MENUS[menu.index]
            .1
            .get(menu.selected)
            .map(|(_, cmd)| *cmd)
            .unwrap_or("");
        if let Some(c) = self.clients.get_mut(&id) {
            c.menu = None;
        }
        self.run_toolbar_cmd(id, cmd)
    }

    /// Ejecuta el comando de un botón/menú. Si termina en espacio, abre la
    /// consola `:` con ese texto para completar (p. ej. `:e ` o `:newproject `).
    fn run_toolbar_cmd(&mut self, id: u64, cmd: &str) -> Action {
        if cmd.ends_with(' ') {
            self.open_cmdline(id);
            if let Some(c) = self.clients.get_mut(&id) {
                c.cmdline.input = cmd.to_string();
                c.cmdline.cursor = c.cmdline.input.len();
                c.cmdline.suggestion = cmdline_suggestion(&c.cmdline.input);
                c.menu = None;
            }
            self.bump();
            return Action::None;
        }
        let action = self.execute_cmdline(id, cmd);
        self.bump();
        action
    }

    fn ws_command(&mut self, id: u64, arg: &str) {
        match arg {
            "" => self.status = "ws: <n>|next|prev|new|close".into(),
            "next" => self.cycle_workspace(id, 1),
            "prev" => self.cycle_workspace(id, -1),
            "new" => {
                let window = self.clients.get(&id).map(|c| c.window).unwrap_or(false);
                if window {
                    // En modo ventana: el workspace nuevo va a su propia ventana.
                    let ws_id = self.create_workspace();
                    if let Some(c) = self.clients.get_mut(&id) {
                        c.outbox.push(Response::OpenWindow(ws_id));
                    }
                    self.status = format!("ventana nueva: workspace {ws_id}");
                } else {
                    self.new_workspace(id);
                }
            }
            "close" => self.close_workspace(id),
            n => match n.parse::<u32>() {
                Ok(ws) => {
                    if !self.select_workspace(id, ws) {
                        self.status = format!("no existe workspace {ws}; hay: {}", self.workspace_names());
                    }
                }
                Err(_) => self.status = format!("ws: argumento inválido {n:?}"),
            },
        }
    }

    /// Deja sólo el pane enfocado en el layout (los demás se cierran).
    fn only_focused(&mut self, id: u64) {
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) else {
            return;
        };
        let keep = ws.focused;
        ws.panes.retain(|pid, pane| {
            if *pid == keep {
                return true;
            }
            for view in &mut pane.views {
                if let ViewKind::Terminal(t) = &mut view.kind {
                    t.kill();
                }
            }
            false
        });
        ws.layout = LayoutNode::Leaf { pane: keep };
        self.dirty_layout = true;
    }

    fn save_all(&mut self) {
        let mut paths: Vec<PathBuf> = Vec::new();
        for ws in &self.workspaces {
            for pane in ws.panes.values() {
                for view in &pane.views {
                    if let ViewKind::Editor(ed) = &view.kind {
                        if ed.dirty && !paths.contains(&ed.path) {
                            paths.push(ed.path.clone());
                        }
                    }
                }
            }
        }
        if paths.is_empty() {
            self.status = "wa: nada para guardar".into();
            return;
        }
        for path in paths {
            self.save_path(&path);
        }
    }

    fn save_path(&mut self, path: &Path) {
        let mut saved = false;
        for ws in &mut self.workspaces {
            for pane in ws.panes.values_mut() {
                for view in &mut pane.views {
                    if let ViewKind::Editor(ed) = &mut view.kind {
                        if ed.path == path && ed.dirty {
                            if let Err(e) = ed.save() {
                                self.status = format!("error al guardar: {e}");
                                return;
                            }
                            saved = true;
                        }
                    }
                }
            }
        }
        if saved {
            autosave::delete_draft(&self.drafts_dir(), path);
            if let Some(lsp) = &mut self.lsp {
                let _ = lsp.did_save(path);
            }
            self.status = format!("guardado {}", path.display());
            self.dirty_layout = true;
        }
    }

    fn list_breakpoints(&mut self) {
        if self.breakpoints.is_empty() {
            self.console.system("sin breakpoints");
            return;
        }
        let mut paths: Vec<&PathBuf> = self.breakpoints.keys().collect();
        paths.sort();
        for path in paths {
            let lines: Vec<String> = self.breakpoints[path]
                .iter()
                .map(usize::to_string)
                .collect();
            self.console
                .system(format!("bp {}: {}", path.display(), lines.join(", ")));
        }
    }

    /// Cheatsheet de teclas en el Viewer.
    fn show_keys(&mut self, id: u64) {
        self.viewer.show_markdown("Atajos".into(), None, KEY_CHEATSHEET);
        self.show_view(id, ViewKind::Viewer);
    }

    fn mode(&self, id: u64) -> Mode {
        self.clients
            .get(&id)
            .map(|c| c.modal.mode())
            .unwrap_or(Mode::Normal)
    }

    /// Alt+letra y Alt+flechas. Devuelve true si la tecla se consumió.
    fn alt_key(&mut self, id: u64, code: KeyCode) -> bool {
        // Al salir de una Terminal interactiva con Alt+flechas, el modo vuelve
        // a Normal para que `:` y las vistas funcionen en el nuevo pane.
        let leave_terminal = self.focused_tag(id) == Some(ViewTag::Terminal)
            && self.mode(id) == Mode::Insert;
        match code {
            KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => {
                let dir = match code {
                    KeyCode::Left => Dir::Left,
                    KeyCode::Right => Dir::Right,
                    KeyCode::Up => Dir::Up,
                    _ => Dir::Down,
                };
                self.focus_direction(id, dir);
                if leave_terminal {
                    self.set_modal(id, |m| {
                        m.escape();
                    });
                }
            }
            KeyCode::Char(c) => {
                // En la terminal interactiva Alt+letra es de readline.
                if self.focused_tag(id) == Some(ViewTag::Terminal)
                    && self.mode(id) == Mode::Insert
                {
                    return false;
                }
                if !self.alt_letter(id, c) {
                    return false;
                }
            }
            _ => return false,
        }
        self.bump();
        true
    }

    fn alt_letter(&mut self, id: u64, c: char) -> bool {
        match c {
            'e' => {
                self.show_view(id, ViewKind::Environment);
                self.request_env();
            }
            'f' => {
                let cwd = self.cwd.clone();
                self.show_view(id, ViewKind::Files(FilesState::new(cwd)));
            }
            'o' => {
                self.show_view(id, ViewKind::Plots);
            }
            'h' => self.open_history(id),
            'p' => self.open_packages(id),
            'v' => self.open_viewer(id),
            'g' => self.open_graveyard(id),
            'd' => self.open_diagnostics(id),
            'j' => self.open_jobs(id),
            'b' => self.open_debug(id),
            't' => self.focus_terminal(id),
            'H' => self.open_help(id),
            _ => return false,
        }
        true
    }

    /// Mueve el foco al pane más cercano en esa dirección.
    fn focus_direction(&mut self, id: u64, dir: Dir) {
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) else {
            return;
        };
        let rects = layout_rects(&ws.layout, Rect::new(0, 0, 100, 100));
        let Some((_, cur)) = rects.iter().find(|(p, _)| *p == ws.focused) else {
            return;
        };
        let center = |r: &Rect| {
            (
                (r.x as i32 * 2 + r.width as i32),
                (r.y as i32 * 2 + r.height as i32),
            )
        };
        let (cx, cy) = center(cur);
        let mut best: Option<(i64, PaneId)> = None;
        for (pid, r) in &rects {
            if *pid == ws.focused {
                continue;
            }
            let (px, py) = center(r);
            let (dx, dy) = (px - cx, py - cy);
            let (primary, secondary) = match dir {
                Dir::Left => (-dx, dy.abs()),
                Dir::Right => (dx, dy.abs()),
                Dir::Up => (-dy, dx.abs()),
                Dir::Down => (dy, dx.abs()),
            };
            if primary <= 0 {
                continue;
            }
            let score = primary as i64 * 1000 + secondary as i64;
            if best.map(|(s, _)| score < s).unwrap_or(true) {
                best = Some((score, *pid));
            }
        }
        if let Some((_, pid)) = best {
            ws.focused = pid;
        }
    }

    fn switch_view(&mut self, id: u64, step: ViewStep) {
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) else {
            return;
        };
        let Some(pane) = ws.panes.get_mut(&ws.focused) else {
            return;
        };
        let len = pane.views.len();
        if len == 0 {
            return;
        }
        pane.active = match step {
            ViewStep::Next => (pane.active + 1) % len,
            ViewStep::Prev => (pane.active + len - 1) % len,
            ViewStep::First => 0,
            ViewStep::Last => len - 1,
        };
    }

    // ---------- layout ----------

    fn split_focused(&mut self, id: u64, dir: SplitDir) {
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        let vid = self.next_view;
        let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) else {
            return;
        };
        let target = ws.focused;
        let new_id = ws.panes.keys().copied().max().unwrap_or(0) + 1;
        ws.panes.insert(
            new_id,
            Pane {
                id: new_id,
                views: vec![View {
                    id: vid,
                    kind: ViewKind::Console,
                }],
                active: 0,
            },
        );
        let replacement = LayoutNode::Split {
            dir,
            ratio: 50,
            first: Box::new(LayoutNode::Leaf { pane: target }),
            second: Box::new(LayoutNode::Leaf { pane: new_id }),
        };
        replace_leaf(&mut ws.layout, target, replacement);
        self.next_view += 1;
        self.dirty_layout = true;
    }

    fn close_workspace(&mut self, id: u64) {
        let ws_id = self.clients.get(&id).map(|c| c.active_ws).unwrap_or(0);
        if self.workspaces.len() <= 1 {
            self.status = "no se puede cerrar el último workspace".into();
            return;
        }
        if let Some(pos) = self.workspaces.iter().position(|w| w.id == ws_id) {
            let mut ws = self.workspaces.remove(pos);
            for pane in ws.panes.values_mut() {
                for view in &mut pane.views {
                    if let ViewKind::Terminal(t) = &mut view.kind {
                        t.kill();
                    }
                }
            }
            let first = self.workspaces[0].id;
            for client in self.clients.values_mut() {
                if client.active_ws == ws_id {
                    client.active_ws = first;
                    client.last = None;
                }
            }
            self.active_workspace = first;
            self.dirty_layout = true;
        }
    }

    fn focus_terminal(&mut self, id: u64) {
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        let vid = self.next_view;
        let mut used = false;
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) {
            if let Some(pane) = ws.panes.get_mut(&ws.focused) {
                if let Some(idx) = pane
                    .views
                    .iter()
                    .position(|v| v.kind.tag() == ViewTag::Terminal)
                {
                    pane.active = idx;
                } else {
                    pane.views.push(View {
                        id: vid,
                        kind: ViewKind::Terminal(TerminalState::new(self.cwd.clone())),
                    });
                    pane.active = pane.views.len() - 1;
                    used = true;
                }
            }
        }
        if used {
            self.next_view += 1;
            self.dirty_layout = true;
        }
    }

    /// Muestra una vista en el pane enfocado: activa la pestaña si ya existe
    /// (mismo tag) o la agrega.
    fn show_view(&mut self, id: u64, kind: ViewKind) -> bool {
        let tag = kind.tag();
        let vid = self.next_view;
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return false;
        };
        let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) else {
            return false;
        };
        // Si la vista ya está abierta en el workspace, activarla ahí (Help,
        // Packages, Viewer… viven en su pane) en vez de duplicarla.
        for pane in ws.panes.values_mut() {
            if let Some(idx) = pane.views.iter().position(|v| v.kind.tag() == tag) {
                pane.active = idx;
                ws.focused = pane.id;
                self.dirty_layout = true;
                return true;
            }
        }
        let Some(pane) = ws.panes.get_mut(&ws.focused) else {
            return false;
        };
        pane.views.push(View { id: vid, kind });
        pane.active = pane.views.len() - 1;
        self.next_view += 1;
        self.dirty_layout = true;
        true
    }

    fn open_history(&mut self, id: u64) {
        // Abrir en la entrada más reciente, como RStudio.
        self.history.selected = self.console.history.len().saturating_sub(1);
        self.show_view(id, ViewKind::History);
    }

    fn open_help(&mut self, id: u64) {
        self.show_view(id, ViewKind::Help);
        if self.help.topic.is_none() {
            self.status = "F1 sobre un símbolo o ?tema en consola".into();
        }
    }

    fn open_packages(&mut self, id: u64) {
        self.show_view(id, ViewKind::Packages);
        if self.packages.rows.is_empty() && !self.packages.loading {
            self.request_packages();
        }
    }

    fn focus_console(&mut self, id: u64) {
        let vid = self.next_view;
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) else {
            return;
        };
        let Some(pane) = ws.panes.get_mut(&ws.focused) else {
            return;
        };
        if let Some(idx) = pane
            .views
            .iter()
            .position(|v| v.kind.tag() == ViewTag::Console)
        {
            pane.active = idx;
        } else {
            pane.views.push(View {
                id: vid,
                kind: ViewKind::Console,
            });
            pane.active = pane.views.len() - 1;
            self.next_view += 1;
            self.dirty_layout = true;
        }
    }

    fn close_active_view(&mut self, id: u64) {
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) else {
            return;
        };
        let Some(pane) = ws.panes.get_mut(&ws.focused) else {
            return;
        };
        if pane.views.len() <= 1 {
            self.status = "no se puede cerrar la última vista del pane".into();
            return;
        }
        let mut view = pane.views.remove(pane.active);
        if let ViewKind::Terminal(t) = &mut view.kind {
            t.kill();
        }
        let closed_editor = match &view.kind {
            ViewKind::Editor(ed) => Some((
                ed.path.clone(),
                if ed.dirty {
                    Some((ed.text(), ed.base_stamp()))
                } else {
                    None
                },
            )),
            _ => None,
        };
        pane.active = pane.active.min(pane.views.len() - 1);
        self.dirty_layout = true;
        if let Some((path, draft)) = closed_editor {
            // Graveyard: el borrador queda en drafts/ y se restaura al reabrir.
            if let Some((text, (mtime, size))) = draft {
                let draft = Draft {
                    path: path.display().to_string(),
                    base_mtime_ns: mtime,
                    base_size: size,
                    text,
                };
                let _ = autosave::write_draft(&self.drafts_dir(), &draft);
            }
            let still_open = self.workspaces.iter().any(|ws| {
                ws.panes.values().any(|pane| {
                    pane.views
                        .iter()
                        .any(|v| matches!(&v.kind, ViewKind::Editor(e) if e.path == path))
                })
            });
            if !still_open {
                self.buffers.remove(&path);
                self.lsp_close(&path);
            }
        }
    }

    pub fn open_terminal_focused(&mut self, id: u64) {
        self.focus_terminal(id);
        self.bump();
    }

    fn open_terminal_at(&mut self, id: u64, cwd: PathBuf) {
        let vid = self.next_view;
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) {
            if let Some(pane) = ws.panes.get_mut(&ws.focused) {
                pane.views.push(View {
                    id: vid,
                    kind: ViewKind::Terminal(TerminalState::new(cwd)),
                });
                pane.active = pane.views.len() - 1;
            }
        }
        self.next_view += 1;
        self.dirty_layout = true;
    }

    // ---------- archivos / editor ----------

    pub fn open_file(&mut self, id: u64, path: PathBuf) {
        let path = if path.is_absolute() {
            path
        } else {
            self.cwd.join(path)
        };
        let ws_id = self.clients.get(&id).map(|c| c.active_ws).unwrap_or(1);
        // Si ya está abierto en el workspace, activarlo.
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) {
            for pane in ws.panes.values_mut() {
                if let Some(idx) = pane.views.iter().position(|v| {
                    matches!(&v.kind, ViewKind::Editor(ed) if ed.path == path)
                }) {
                    let pane_id = pane.id;
                    pane.active = idx;
                    ws.focused = pane_id;
                    self.bump();
                    return;
                }
            }
        }
        let mut ed = match EditorState::open(path.clone()) {
            Ok(ed) => ed,
            Err(e) => {
                self.console.system(format!("no pude abrir {}: {e}", path.display()));
                self.bump();
                return;
            }
        };
        if let Some(draft) = autosave::read_draft(&self.drafts_dir(), &path) {
            let stamp = file_stamp(&path).unwrap_or((0, 0));
            if draft.base_mtime_ns == stamp.0 && draft.base_size == stamp.1 {
                ed.set_text(&draft.text);
                ed.dirty = true;
            }
        }
        self.attach_buffer(&mut ed);
        let text = ed.text();
        let vid = self.next_view;
        self.next_view += 1;
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) {
            if let Some(pane) = ws.panes.get_mut(&ws.focused) {
                pane.views.push(View {
                    id: vid,
                    kind: ViewKind::Editor(Box::new(ed)),
                });
                pane.active = pane.views.len() - 1;
            }
        }
        if let Some(lsp) = &mut self.lsp {
            let _ = lsp.did_open(&path, &text);
        }
        self.dirty_layout = true;
        self.bump();
    }

    pub fn save_file(&mut self, id: u64) {
        let Some(path) = self.with_editor(id, |ed| ed.path.clone()) else {
            self.status = "sin editor enfocado".into();
            return;
        };
        match self.with_editor(id, |ed| ed.save()) {
            Some(Ok(())) => {
                autosave::delete_draft(&self.drafts_dir(), &path);
                if let Some(lsp) = &mut self.lsp {
                    let _ = lsp.did_save(&path);
                }
                self.status = format!("guardado {}", path.display());
                self.dirty_layout = true;
            }
            Some(Err(e)) => self.status = format!("error al guardar: {e}"),
            None => self.status = "sin editor enfocado".into(),
        }
        self.bump();
    }

    fn run_from_editor(&mut self, id: u64, all: bool) {
        let Some(code) = self.with_editor(id, |ed| ed.run_text(all)) else {
            return;
        };
        if code.trim().is_empty() {
            return;
        }
        self.execute(code, Dest::Console);
    }

    // ---------- kernel ----------

    pub fn run_code(&mut self, code: String) {
        self.execute(code, Dest::Console);
    }

    /// Único endpoint de ejecución: corre `expr` en R y devuelve un
    /// `ComputeResult` estructurado al cliente que lo pidió.
    pub fn compute(&mut self, id: u64, expr: String, context: ComputeContext) {
        // Sin expresión explícita, la selección del editor es la entrada.
        let expr = if expr.trim().is_empty() {
            context.selection.clone().unwrap_or_default()
        } else {
            expr
        };
        let expr = expr.trim().to_string();
        if expr.is_empty() {
            self.status = "compute: expresión vacía".into();
            self.bump();
            return;
        }
        let echo = context.view_tag == "console";
        if echo {
            self.console.echo(&expr);
        }
        let nonce = Uuid::new_v4().simple().to_string();
        let path = self.paths.session_dir.join(format!("compute-{nonce}.txt"));
        let plot_path = context
            .plot_size
            .filter(|(w, h)| *w > 0 && *h > 0)
            .map(|_| self.paths.session_dir.join(format!("compute-{nonce}.png")));
        let code = crate::rbridge::compute_code(&expr, &context, &path, plot_path.as_deref());
        self.execute(
            code,
            Dest::Compute {
                client: id,
                path,
                plot_path,
                text: String::new(),
                plot_base64: None,
                errored: false,
                echo,
                replied: false,
                idle_seen: false,
                started: Instant::now(),
            },
        );
    }

    /// Re-renderiza un objeto R a un PNG del tamaño exacto pedido.
    pub fn plot_selected(&mut self, id: u64, obj_name: String, width: u32, height: u32) {
        let obj_name = obj_name.trim().to_string();
        if obj_name.is_empty() {
            self.status = "plotselected: falta el objeto".into();
            self.bump();
            return;
        }
        let nonce = Uuid::new_v4().simple().to_string();
        let path = self
            .paths
            .session_dir
            .join(format!("plotselected-{nonce}.png"));
        let code = crate::rbridge::plot_code(&obj_name, width, height, &path);
        self.execute(
            code,
            Dest::PlotSelected {
                client: id,
                title: obj_name,
                path,
                started: Instant::now(),
            },
        );
    }

    /// Contexto del pedido actual: vista enfocada, selección y cursor.
    fn compute_context(&self, id: u64) -> ComputeContext {
        let view_tag = self
            .focused_tag(id)
            .map(|t| format!("{t:?}").to_lowercase())
            .unwrap_or_default();
        let (selection, cursor_pos) = match self.focused_editor(id) {
            Some(ed) => {
                let (row, col) = ed.cursor_pos();
                (ed.selected_text(), Some((col as u32, row as u32)))
            }
            None => (None, None),
        };
        let workspace = self
            .clients
            .get(&id)
            .and_then(|c| self.workspaces.iter().find(|w| w.id == c.active_ws))
            .map(|w| w.name.clone());
        ComputeContext {
            view_tag,
            selection,
            workspace,
            cursor_pos,
            plot_size: None,
            extra: None,
        }
    }

    fn send_to_client(&mut self, client: u64, msg: Response) {
        if let Some(c) = self.clients.get_mut(&client) {
            c.outbox.push(msg);
        }
    }

    /// Cierra un `Compute` leyendo el metadata que escribió R y respondiendo al
    /// cliente. `fallback` reemplaza un `ok` cuando la ejecución no terminó
    /// (timeout).
    fn finish_compute(&mut self, dest: Dest, fallback: &str) {
        let Dest::Compute {
            client,
            path,
            plot_path,
            text,
            plot_base64,
            errored,
            echo,
            ..
        } = dest
        else {
            return;
        };
        let meta = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::remove_file(&path).ok();
        // El PNG de tamaño exacto manda sobre el que largó el device de Ark.
        let plot_base64 = match plot_path {
            Some(plot_path) => {
                let bytes = std::fs::read(&plot_path).unwrap_or_default();
                std::fs::remove_file(&plot_path).ok();
                if bytes.is_empty() {
                    plot_base64
                } else {
                    if echo {
                        self.plots.add_png(bytes.clone());
                    }
                    Some(crate::rbridge::encode_png(&bytes))
                }
            }
            None => plot_base64,
        };
        let mut result = crate::rbridge::compute_result(text, plot_base64, &meta, errored);
        if result.info == "ok" && !fallback.is_empty() {
            result.info = fallback.to_string();
        }
        if echo && !result.text.is_empty() {
            self.console.append_plain(&result.text);
            self.console.append_plain("\n");
        }
        self.send_to_client(client, Response::Computed(result));
    }

    /// Cierra un `PlotSelected` leyendo el PNG generado.
    fn finish_plot_selected(&mut self, dest: Dest, fallback: &str) {
        let Dest::PlotSelected {
            client,
            title,
            path,
            ..
        } = dest
        else {
            return;
        };
        let bytes = std::fs::read(&path).unwrap_or_default();
        std::fs::remove_file(&path).ok();
        let title = if bytes.is_empty() && !fallback.is_empty() {
            format!("{title} ({fallback})")
        } else {
            title
        };
        if !bytes.is_empty() {
            self.plots.add_png_titled(bytes.clone(), title.clone());
        }
        let result = PlotResult {
            png_base64: crate::rbridge::encode_png(&bytes),
            title,
        };
        self.send_to_client(client, Response::PlotRendered(result));
    }

    fn ensure_kernel(&mut self) {
        if self.kernel.is_some() || self.kernel_state == KernelState::Dead {
            return;
        }
        let (tx, rx) = mpsc::channel();
        match spawn_kernel(&self.cwd, &self.paths.session_dir, tx) {
            Ok(handle) => {
                self.kernel = Some(handle);
                self.kernel_rx = Some(rx);
                self.kernel_state = KernelState::Starting;
            }
            Err(e) => {
                self.kernel_state = KernelState::Dead;
                self.console.system(format!("kernel: {e}"));
            }
        }
    }

    fn execute(&mut self, code: String, dest: Dest) {
        let echo = matches!(dest, Dest::Console | Dest::Install { .. });
        if echo {
            self.console.echo(&code);
        }
        self.ensure_kernel();
        let Some(kernel) = self.kernel.clone() else {
            if let Dest::Install { .. } = dest {
                self.packages
                    .finish_install(false, "✘ kernel no disponible".into());
            }
            self.console.system("kernel no disponible");
            self.bump();
            return;
        };
        let id = Uuid::new_v4().to_string();
        if matches!(dest, Dest::Console) {
            self.needs_env_refresh = true;
        }
        let (store_history, allow_stdin) = match &dest {
            Dest::Console => (true, true),
            // Sin stdin: si R pregunta algo, falla en vez de colgarse.
            Dest::Install { .. } => (true, false),
            Dest::Query { .. }
            | Dest::PlotRerender { .. }
            | Dest::View { .. }
            | Dest::Compute { .. }
            | Dest::PlotSelected { .. } => (false, false),
        };
        self.pending.insert(id.clone(), dest);
        if !kernel.execute(id.clone(), code, false, store_history, allow_stdin) {
            if let Some(Dest::Install { .. }) = self.pending.remove(&id) {
                self.packages
                    .finish_install(false, "✘ kernel no disponible".into());
            }
            self.console.system("kernel no disponible");
        }
        self.bump();
    }

    pub fn interrupt(&mut self) {
        if let Some(k) = &self.kernel {
            k.interrupt();
            self.console.system("interrupción enviada");
        } else {
            self.console.system("no hay kernel para interrumpir");
        }
        self.bump();
    }

    pub fn restart_kernel(&mut self) {
        if let Some(k) = self.kernel.take() {
            k.shutdown();
        }
        self.kernel_rx = None;
        self.pending.clear();
        self.env.loading = false;
        self.help.loading = false;
        self.packages.loading = false;
        self.packages.install_reset();
        self.dataviewer.loading = false;
        self.lsp = None;
        self.lsp_started = false;
        self.lsp_init_id = None;
        self.lsp_pending.clear();
        self.diagnostics.clear();
        self.hover = None;
        self.completion = None;
        self.dap = None;
        self.dap_started = false;
        self.dap_comm_id = None;
        self.dap_initialized = false;
        self.dap_pending.clear();
        self.debug.reset();
        self.kernel_state = KernelState::Off;
        self.console.system("reiniciando kernel…");
        std::thread::sleep(Duration::from_millis(300));
        self.ensure_kernel();
        self.bump();
    }

    /// Engancha el editor al documento compartido del path (lo crea si es la
    /// primera vista). Varias ventanas/workspaces del mismo archivo comparten
    /// el texto y se sincronizan por versión.
    fn attach_buffer(&mut self, ed: &mut EditorState) {
        let path = ed.path.clone();
        let shared = match self.buffers.get(&path) {
            Some(shared) => shared.clone(),
            None => {
                let shared = Rc::new(RefCell::new(SharedDoc::from_editor(&ed.text(), ed.dirty)));
                self.buffers.insert(path, shared.clone());
                shared
            }
        };
        ed.attach_shared(shared);
    }

    fn request_install(&mut self, pkgs: Vec<String>) {
        if self.packages.installing.is_some() {
            return;
        }
        let nonce = Uuid::new_v4().simple().to_string();
        let path = self.paths.session_dir.join(format!("install-{nonce}.txt"));
        let code = packages_view::install_code(&pkgs, &path);
        self.packages.start_install(&pkgs);
        self.execute(
            code,
            Dest::Install {
                path,
                started: Instant::now(),
            },
        );
    }

    pub fn request_env(&mut self) {
        if self.kernel.is_none() || self.env.loading {
            return;
        }
        self.env.loading = true;
        let nonce = Uuid::new_v4().simple().to_string();
        let path = self.paths.session_dir.join(format!("env-{nonce}.tsv"));
        let code = env_view::query_code(&path);
        self.execute(
            code,
            Dest::Query {
                kind: QueryKind::Env,
                path,
                started: Instant::now(),
            },
        );
    }

    pub fn request_help(&mut self, topic: Option<String>) {
        if let Some(topic) = topic {
            self.help.set_topic(topic);
        }
        let Some(topic) = self.help.topic.clone() else {
            return;
        };
        if self.kernel.is_none() {
            self.help.loading = false;
            self.console
                .system(format!("Help({topic}): ejecutá algo antes para arrancar Ark"));
            self.bump();
            return;
        }
        self.help.loading = true;
        let nonce = Uuid::new_v4().simple().to_string();
        let path = self.paths.session_dir.join(format!("help-{nonce}.txt"));
        let code = help_view::query_code(&topic, &path);
        self.execute(
            code,
            Dest::Query {
                kind: QueryKind::Help,
                path,
                started: Instant::now(),
            },
        );
    }

    pub fn request_packages(&mut self) {
        if self.packages.loading {
            return;
        }
        if self.kernel.is_none() {
            self.status = "Packages: ejecutá algo antes para arrancar Ark".into();
            self.bump();
            return;
        }
        self.packages.loading = true;
        let nonce = Uuid::new_v4().simple().to_string();
        let path = self.paths.session_dir.join(format!("pkg-{nonce}.tsv"));
        let code = packages_view::query_code(&path);
        self.execute(
            code,
            Dest::Query {
                kind: QueryKind::Packages,
                path,
                started: Instant::now(),
            },
        );
    }

    /// Cierra una consulta interna leyendo su archivo (`complete`) o
    /// descartándola si expiró.
    fn finish_install(&mut self, path: &Path, complete: bool) {
        let marker = if complete {
            std::fs::read_to_string(path).unwrap_or_default()
        } else {
            String::new()
        };
        std::fs::remove_file(path).ok();
        let (ok, msg) = packages_view::install_outcome(marker.trim(), complete);
        self.packages.finish_install(ok, msg);
        self.request_packages();
        self.bump();
    }

    /// Pide a R que re-renderice un plot a la resolución real del pane.
    fn request_plot_rerender(&mut self, id: u64, width: u32, height: u32) {
        if self.kernel.is_none() || width == 0 || height == 0 {
            return;
        }
        let path = self
            .paths
            .session_dir
            .join(format!("plot-render-{id}-{width}x{height}.png"));
        let code = crate::rbridge::rerender_code(&path, width, height);
        self.execute(
            code,
            Dest::PlotRerender {
                id,
                path,
                started: Instant::now(),
            },
        );
    }

    fn finish_plot_rerender(&mut self, id: u64, path: &Path) {
        if let Ok(bytes) = std::fs::read(path) {
            // Un PNG válido pesa bastante más que un archivo vacío.
            if bytes.len() > 100 {
                self.plots.replace_png(id, bytes);
                self.status = "plot re-renderizado".into();
            }
        }
        std::fs::remove_file(path).ok();
        self.bump();
    }

    fn finish_query(&mut self, kind: QueryKind, path: &Path, complete: bool) {
        let text = if complete {
            std::fs::read_to_string(path).unwrap_or_default()
        } else {
            String::new()
        };
        std::fs::remove_file(path).ok();
        match kind {
            QueryKind::Env => {
                if complete {
                    self.env.rows = env_view::parse_output(&text);
                    if self.env.selected >= self.env.rows.len() {
                        self.env.selected = self.env.rows.len().saturating_sub(1);
                    }
                }
                self.env.loading = false;
            }
            QueryKind::Help => {
                if complete {
                    self.help.finish(&text);
                } else {
                    self.help.loading = false;
                }
            }
            QueryKind::Packages => {
                if complete {
                    self.packages.finish(packages_view::parse_output(&text));
                } else {
                    self.packages.loading = false;
                }
            }
            QueryKind::DataViewer => {
                if complete {
                    self.dataviewer.finish(&text);
                } else {
                    self.dataviewer.loading = false;
                }
            }
        }
        self.bump();
    }

    // ---------- Data Viewer ----------

    fn request_dataviewer(&mut self, id: u64, name: String, mode: DataMode) {
        if self.dataviewer.loading {
            return;
        }
        self.dataviewer.open(name, mode);
        self.show_view(id, ViewKind::DataViewer);
        self.query_dataviewer();
    }

    fn refresh_dataviewer(&mut self, mode: DataMode) {
        if self.dataviewer.loading || self.dataviewer.source.is_empty() {
            return;
        }
        let source = self.dataviewer.source.clone();
        self.dataviewer.open(source, mode);
        self.query_dataviewer();
    }

    fn query_dataviewer(&mut self) {
        if self.kernel.is_none() {
            self.dataviewer.loading = false;
            self.status = "Data Viewer: ejecutá algo antes para arrancar Ark".into();
            return;
        }
        let nonce = Uuid::new_v4().simple().to_string();
        let path = self.paths.session_dir.join(format!("data-{nonce}.tsv"));
        let code =
            dataviewer_view::query_code(&self.dataviewer.source, self.dataviewer.mode, &path);
        self.execute(
            code,
            Dest::Query {
                kind: QueryKind::DataViewer,
                path,
                started: Instant::now(),
            },
        );
    }

    // ---------- LSP ----------

    fn start_lsp(&mut self) {
        if self.lsp.is_some() || self.lsp_started {
            return;
        }
        let Some(kernel) = &self.kernel else {
            return;
        };
        self.lsp_started = true;
        let mut data = serde_json::Map::new();
        // Ark 0.1.x espera `ip_address`; versiones nuevas `client_address`.
        data.insert("ip_address".into(), "127.0.0.1".into());
        data.insert("client_address".into(), "127.0.0.1".into());
        kernel.comm_open(format!("mysis-lsp-{}", Uuid::new_v4().simple()), "lsp", data);
    }

    fn connect_lsp(&mut self, port: u16) {
        if self.lsp.is_some() {
            return;
        }
        match LspClient::connect(port) {
            Ok(mut client) => {
                match client.initialize(&self.cwd) {
                    Ok(id) => self.lsp_init_id = Some(id),
                    Err(e) => self.console.system(format!("LSP initialize: {e}")),
                }
                self.lsp = Some(client);
            }
            Err(e) => self.console.system(format!("LSP: {e}")),
        }
    }

    fn open_docs_in_lsp(&mut self) {
        let mut docs: Vec<(PathBuf, String)> = Vec::new();
        for ws in &self.workspaces {
            for pane in ws.panes.values() {
                for view in &pane.views {
                    if let ViewKind::Editor(ed) = &view.kind {
                        let path = ed.path.clone();
                        if !docs.iter().any(|(p, _)| *p == path) {
                            docs.push((path, ed.text()));
                        }
                    }
                }
            }
        }
        if let Some(lsp) = &mut self.lsp {
            for (path, text) in docs {
                let _ = lsp.did_open(&path, &text);
            }
        }
    }

    /// Manda `didChange` (o `didSave`) del editor enfocado.
    fn lsp_sync(&mut self, id: u64, saved: bool) {
        let Some((path, text)) = self.with_editor(id, |ed| (ed.path.clone(), ed.text())) else {
            return;
        };
        let Some(lsp) = &mut self.lsp else { return };
        let result = if saved {
            lsp.did_save(&path)
        } else {
            lsp.did_change(&path, &text)
        };
        if let Err(e) = result {
            self.console.system(format!("LSP: {e}"));
        }
    }

    fn lsp_close(&mut self, path: &Path) {
        if let Some(lsp) = &mut self.lsp {
            let _ = lsp.did_close(path);
        }
        self.diagnostics.remove(path);
    }

    fn editor_position(&self, id: u64) -> Option<(PathBuf, u32, u32)> {
        let ed = self.focused_editor(id)?;
        let (row, col) = ed.cursor_pos();
        Some((ed.path.clone(), row as u32, col as u32))
    }

    fn request_hover(&mut self, id: u64) {
        let Some((path, line, col)) = self.editor_position(id) else {
            return;
        };
        let Some(lsp) = &mut self.lsp else {
            self.status = "LSP no conectado".into();
            return;
        };
        match lsp.hover(&path, line, col) {
            Ok(id) => {
                self.lsp_pending.insert(id, LspPending::Hover);
            }
            Err(e) => self.status = format!("LSP hover: {e}"),
        }
    }

    fn request_completion(&mut self, id: u64) {
        let Some((path, line, col)) = self.editor_position(id) else {
            return;
        };
        let start_col = self
            .with_editor(id, |ed| ed.word_start_col())
            .flatten()
            .unwrap_or(col as usize) as u32;
        let Some(lsp) = &mut self.lsp else {
            self.status = "LSP no conectado".into();
            return;
        };
        match lsp.completion(&path, line, col) {
            Ok(id) => {
                self.lsp_pending
                    .insert(id, LspPending::Completion { line, start_col });
            }
            Err(e) => self.status = format!("LSP completion: {e}"),
        }
    }

    fn accept_completion(&mut self, id: u64) {
        let Some(popup) = &self.completion else { return };
        let Some(item) = popup.items.get(popup.selected).cloned() else {
            return;
        };
        let start = (popup.start_col as u32, popup.line as u32);
        let Some((row, col)) = self.with_editor(id, |ed| ed.cursor_pos()) else {
            return;
        };
        let end = (col as u32, row as u32);
        let changed = self
            .with_editor(id, |ed| ed.replace_range(start, end, &item.insert))
            .unwrap_or(false);
        self.completion = None;
        if changed {
            self.last_edit = Some(Instant::now());
            self.lsp_sync(id, false);
        }
        self.bump();
    }

    fn on_lsp_event(&mut self, ev: LspEvent) {
        match ev {
            LspEvent::Notification { method, params } => match method.as_str() {
                "textDocument/publishDiagnostics" => {
                    if let Some((path, diags)) = lsp::parse_diagnostics(&params) {
                        if diags.is_empty() {
                            self.diagnostics.remove(&path);
                        } else {
                            self.diagnostics.insert(path, diags);
                        }
                        self.bump();
                    }
                }
                "window/showMessage" => {
                    if let Some(msg) = params.get("message").and_then(|m| m.as_str()) {
                        self.status = msg.to_string();
                    }
                }
                _ => {}
            },
            LspEvent::ServerRequest { id, method, params } => {
                // Responder siempre: Ark bloquea si un request del server queda sin reply.
                let result = match method.as_str() {
                    "workspace/configuration" => {
                        let n = params
                            .get("items")
                            .and_then(|i| i.as_array())
                            .map(|a| a.len())
                            .unwrap_or(0);
                        serde_json::Value::Array(vec![serde_json::Value::Null; n])
                    }
                    "workspace/applyEdit" => serde_json::json!({"applied": false}),
                    _ => serde_json::Value::Null,
                };
                if let Some(lsp) = &mut self.lsp {
                    let _ = lsp.respond(id, result);
                }
            }
            LspEvent::Response { id, result, error } => {
                if Some(id) == self.lsp_init_id {
                    self.lsp_init_id = None;
                    if let Some(err) = error {
                        self.console.system(format!("LSP initialize: {err}"));
                        return;
                    }
                    if let Some(lsp) = &mut self.lsp {
                        let _ = lsp.initialized();
                    }
                    self.open_docs_in_lsp();
                    self.console.system("LSP de Ark conectado");
                    self.bump();
                    return;
                }
                match self.lsp_pending.remove(&id) {
                    Some(LspPending::Definition) => {
                        if let Some((path, line, col)) = lsp::parse_location(&result) {
                            if let Some(cid) = self.last_client {
                                self.open_file(cid, path);
                                self.with_editor(cid, |ed| ed.set_cursor_xy(col, line));
                            }
                        } else {
                            self.status = "definición no encontrada".into();
                        }
                        self.bump();
                    }
                    Some(LspPending::Hover) => {
                        self.hover = Some(match lsp::hover_text(&result) {
                            Some(text) => text.lines().map(str::to_string).collect(),
                            None => vec!["(sin documentación)".into()],
                        });
                        self.bump();
                    }
                    Some(LspPending::Completion { line, start_col }) => {
                        let items = lsp::completion_items(&result);
                        if items.is_empty() {
                            self.status = "sin completions".into();
                        } else {
                            self.completion = Some(CompletionPopup {
                                items,
                                selected: 0,
                                line,
                                start_col,
                            });
                        }
                        self.bump();
                    }
                    None => {}
                }
            }
            LspEvent::Closed => {
                self.lsp = None;
                self.lsp_init_id = None;
                self.lsp_pending.clear();
                self.console.system("LSP desconectado");
                self.bump();
            }
            LspEvent::Error(e) => {
                self.console.system(format!("LSP: {e}"));
                self.bump();
            }
        }
    }

    fn lsp_status(&self) -> &'static str {
        if self.lsp.is_some() {
            "on"
        } else if self.lsp_started {
            "…"
        } else {
            "off"
        }
    }

    fn diagnostic_count(&self) -> usize {
        self.diagnostics.values().map(Vec::len).sum()
    }

    // ---------- DAP ----------

    fn start_dap(&mut self) {
        if self.dap.is_some() || self.dap_started {
            return;
        }
        let Some(kernel) = &self.kernel else {
            return;
        };
        self.dap_started = true;
        let comm_id = format!("mysis-dap-{}", Uuid::new_v4().simple());
        let mut data = serde_json::Map::new();
        data.insert("ip_address".into(), "127.0.0.1".into());
        kernel.comm_open(comm_id.clone(), "ark_dap", data);
        self.dap_comm_id = Some(comm_id);
    }

    fn connect_dap(&mut self, port: u16) {
        if self.dap.is_some() {
            return;
        }
        match DapClient::connect(port) {
            Ok(mut client) => {
                if let Err(e) = client.initialize() {
                    self.console.system(format!("DAP initialize: {e}"));
                }
                self.dap = Some(client);
            }
            Err(e) => self.console.system(format!("DAP: {e}")),
        }
    }

    /// Mensajes RPC que Ark manda por el comm DAP (`execute`, `restart`).
    fn on_dap_comm(&mut self, data: &serde_json::Map<String, serde_json::Value>) {
        let kind = data
            .get("msg_type")
            .or_else(|| data.get("method"))
            .and_then(|v| v.as_str());
        let content = data.get("content").or_else(|| data.get("params"));
        match kind {
            Some("execute") => {
                if let Some(cmd) = content
                    .and_then(|c| c.get("command"))
                    .and_then(|v| v.as_str())
                {
                    self.debug_console_command(cmd);
                }
            }
            Some("restart") => self.restart_kernel(),
            _ => {}
        }
    }

    /// Ejecuta un comando de debug como si el usuario lo hubiera tecleado.
    /// Si el prompt de la consola todavía no llegó, queda en cola.
    fn debug_console_command(&mut self, cmd: &str) {
        if self.console.input_request.is_some() {
            // `browser()` clásico: R está esperando por stdin.
            let prompt = self.console.prompt().to_string();
            self.console.input = cmd.to_string();
            self.console.end();
            let value = self.console.take_input();
            self.console.input_request = None;
            if let Some(k) = &self.kernel {
                k.input_reply(value.clone());
            }
            self.kernel_state = KernelState::Busy;
            self.console
                .push_line(Line::from(format!("{prompt}{value}")));
        } else {
            // Stop de DAP: no hay prompt de stdin; el comando se ejecuta como
            // si el usuario lo hubiera tecleado en la consola.
            self.execute(cmd.to_string(), Dest::Console);
        }
        self.bump();
    }

    fn on_dap_event(&mut self, ev: DapEvent) {
        match ev {
            DapEvent::Event { event, body } => match event.as_str() {
                "initialized" => self.dap_after_initialized(),
                "stopped" => {
                    let (reason, thread_id) = dap::parse_stopped(&body);
                    self.debug.stopped = true;
                    self.debug.reason = reason;
                    self.debug.thread_id = thread_id;
                    let seq = self.dap.as_mut().and_then(|d| d.stack_trace(thread_id).ok());
                    if let Some(seq) = seq {
                        self.dap_pending.insert(seq, DapPending::StackTrace);
                    }
                    self.ensure_debug_visible();
                    self.bump();
                }
                "continued" => {
                    self.debug.stopped = false;
                    self.debug.frames.clear();
                    self.debug.variables.clear();
                    self.debug.current = None;
                    self.bump();
                }
                "exited" | "terminated" => {
                    self.debug.reset();
                    self.bump();
                }
                _ => {}
            },
            DapEvent::Response {
                request_seq,
                command,
                success,
                body,
                message,
            } => self.on_dap_response(request_seq, &command, success, body, message),
            DapEvent::Closed => {
                self.dap = None;
                self.dap_started = false;
                self.dap_initialized = false;
                self.dap_pending.clear();
                self.debug.reset();
                self.console.system("DAP desconectado");
                self.bump();
            }
            DapEvent::Error(e) => {
                self.console.system(format!("DAP: {e}"));
                self.bump();
            }
        }
    }

    fn dap_after_initialized(&mut self) {
        if self.dap_initialized {
            return;
        }
        self.dap_initialized = true;
        if let Some(d) = &mut self.dap {
            let _ = d.attach();
            let _ = d.set_exception_breakpoints(&["error"]);
        }
        // Los breakpoints van antes de `configurationDone`.
        let paths: Vec<PathBuf> = self.breakpoints.keys().cloned().collect();
        for path in paths {
            self.send_breakpoints(&path);
        }
        if let Some(d) = &mut self.dap {
            let _ = d.configuration_done();
        }
        self.console.system("DAP de Ark conectado");
    }

    fn send_breakpoints(&mut self, path: &Path) {
        let lines: Vec<usize> = self
            .breakpoints
            .get(path)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let seq = self
            .dap
            .as_mut()
            .and_then(|d| d.set_breakpoints(&path.to_path_buf(), &lines).ok());
        if let Some(seq) = seq {
            self.dap_pending.insert(
                seq,
                DapPending::SetBreakpoints {
                    path: path.to_path_buf(),
                },
            );
        }
    }

    fn on_dap_response(
        &mut self,
        request_seq: i64,
        command: &str,
        success: bool,
        body: serde_json::Value,
        message: Option<String>,
    ) {
        if !success {
            if let Some(msg) = message {
                self.console.system(format!("DAP {command}: {msg}"));
            }
            self.bump();
            return;
        }
        match self.dap_pending.remove(&request_seq) {
            Some(DapPending::StackTrace) => {
                self.debug.frames = dap::parse_frames(&body);
                self.debug.selected = 0;
                self.show_debug_frame();
                self.refresh_debug_variables();
                self.bump();
            }
            Some(DapPending::Scopes) => {
                let reference = dap::parse_scopes(&body).first().map(|s| s.reference);
                if let Some(reference) = reference {
                    let seq = self.dap.as_mut().and_then(|d| d.variables(reference).ok());
                    if let Some(seq) = seq {
                        self.dap_pending.insert(seq, DapPending::Variables);
                    }
                }
                self.bump();
            }
            Some(DapPending::Variables) => {
                self.debug.variables = dap::parse_variables(&body);
                self.bump();
            }
            Some(DapPending::SetBreakpoints { path }) => {
                eprintln!("setBreakpoints respuesta: {:?}", body);
                let unverified = body
                    .get("breakpoints")
                    .and_then(|v| v.as_array())
                    .map(|bps| {
                        bps.iter()
                            .filter(|b| b.get("verified").and_then(|v| v.as_bool()) != Some(true))
                            .count()
                    })
                    .unwrap_or(0);
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
                let total = body
                    .get("breakpoints")
                    .and_then(|v| v.as_array())
                    .map(|b| b.len())
                    .unwrap_or(0);
                self.console.system(format!(
                    "DAP breakpoints {name}: {}/{total} verificados",
                    total.saturating_sub(unverified)
                ));
                self.bump();
            }
            Some(DapPending::Other) | None => {}
        }
    }

    /// Abre el archivo del frame seleccionado en su línea.
    fn show_debug_frame(&mut self) {
        let Some(frame) = self.debug.frame().cloned() else {
            return;
        };
        let Some(path) = frame.path.clone() else {
            return;
        };
        if let Some(cid) = self.last_client {
            self.open_file(cid, path.clone());
            self.with_editor(cid, |ed| {
                ed.set_cursor_xy(
                    frame.column.saturating_sub(1) as u32,
                    frame.line.saturating_sub(1) as u32,
                )
            });
        }
        self.debug.current = Some((path, frame.line));
    }

    fn refresh_debug_variables(&mut self) {
        let Some(frame) = self.debug.frame().cloned() else {
            return;
        };
        let seq = self.dap.as_mut().and_then(|d| d.scopes(frame.id).ok());
        if let Some(seq) = seq {
            self.dap_pending
                .insert(seq, DapPending::Scopes);
        }
    }

    fn dap_step(&mut self, f: impl FnOnce(&mut DapClient, i64) -> anyhow::Result<i64>) {
        if !self.debug.stopped {
            self.status = "no está detenido".into();
            return;
        }
        let thread = if self.debug.thread_id == 0 {
            1
        } else {
            self.debug.thread_id
        };
        match self.dap.as_mut().map(|d| f(d, thread)) {
            Some(Ok(seq)) => {
                self.dap_pending.insert(seq, DapPending::Other);
                self.debug.stopped = false;
            }
            Some(Err(e)) => self.status = format!("DAP: {e}"),
            None => self.status = "DAP no conectado".into(),
        }
    }

    fn dap_status(&self) -> &'static str {
        if self.dap.is_some() {
            "on"
        } else if self.dap_started {
            "…"
        } else {
            "off"
        }
    }

    /// Toggle del breakpoint en la línea del cursor del editor enfocado.
    fn toggle_breakpoint(&mut self, id: u64) {
        let Some(path) = self.with_editor(id, |ed| ed.path.clone()) else {
            return;
        };
        let Some(row) = self.with_editor(id, |ed| ed.cursor_pos().0) else {
            return;
        };
        let line = row + 1;
        let (added, empty) = {
            let set = self.breakpoints.entry(path.clone()).or_default();
            if set.contains(&line) {
                set.remove(&line);
                (false, set.is_empty())
            } else {
                set.insert(line);
                (true, false)
            }
        };
        if empty {
            self.breakpoints.remove(&path);
        }
        self.send_breakpoints(&path);
        self.status = format!(
            "{} breakpoint {}:{line}",
            if added { "agregado" } else { "quitado" },
            path.file_name().and_then(|n| n.to_str()).unwrap_or("?")
        );
        self.dirty_layout = true;
        self.bump();
    }

    fn open_debug(&mut self, id: u64) {
        self.show_view(id, ViewKind::Debug);
        self.bump();
    }

    /// Agrega el panel Debug al pane de la consola sin robarle el foco al
    /// editor (así se ve la línea detenida y el panel a la vez).
    fn ensure_debug_visible(&mut self) {
        let Some(client) = self.last_client else {
            return;
        };
        let Some(ws_id) = self.clients.get(&client).map(|c| c.active_ws) else {
            return;
        };
        let vid = self.next_view;
        let mut added = false;
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) {
            let target = ws
                .panes
                .values()
                .find(|p| p.views.iter().any(|v| v.kind.tag() == ViewTag::Console))
                .map(|p| p.id)
                .or(Some(ws.focused));
            if let Some(pane) = target.and_then(|t| ws.panes.get_mut(&t)) {
                if !pane.views.iter().any(|v| v.kind.tag() == ViewTag::Debug) {
                    pane.views.push(View {
                        id: vid,
                        kind: ViewKind::Debug,
                    });
                    added = true;
                }
            }
        }
        if added {
            self.next_view += 1;
            self.dirty_layout = true;
        }
    }

    fn debug_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.debug.select(1);
                self.refresh_debug_variables();
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.debug.select(-1);
                self.refresh_debug_variables();
            }
            KeyCode::Char('g') => {
                self.debug.selected = 0;
                self.refresh_debug_variables();
            }
            KeyCode::Char('G') => {
                self.debug.selected = self.debug.frames.len().saturating_sub(1);
                self.refresh_debug_variables();
            }
            KeyCode::Enter => self.show_debug_frame(),
            KeyCode::Char('n') => self.dap_step(|d, t| d.next(t)),
            KeyCode::Char('s') => self.dap_step(|d, t| d.step_in(t)),
            KeyCode::Char('o') => self.dap_step(|d, t| d.step_out(t)),
            KeyCode::Char('c') => self.dap_step(|d, t| d.continue_(t)),
            KeyCode::Char('Q') => {
                if let Some(d) = &mut self.dap {
                    let _ = d.disconnect(false);
                }
                self.debug.reset();
            }
            _ => {}
        }
        self.bump();
    }

    // ---------- Jobs ----------

    fn open_jobs(&mut self, id: u64) {
        self.show_view(id, ViewKind::Jobs);
        self.jobs_state.clamp(self.jobs.len());
        self.bump();
    }

    fn start_job(&mut self, script: PathBuf) {
        let tx = self.job_tx.clone();
        match self.jobs.spawn_rscript(tx, &script, &self.cwd) {
            Ok(job_id) => {
                self.status = format!("job {job_id}: {}", script.display());
                if let Some(client) = self.last_client {
                    self.open_jobs(client);
                }
            }
            Err(e) => self.console.system(format!("job: {e}")),
        }
        self.bump();
    }

    fn jobs_key(&mut self, id: u64, code: KeyCode) {
        let len = self.jobs.len();
        match code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.jobs_state.select(1, len);
                self.jobs_state.scroll = 0;
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.jobs_state.select(-1, len);
                self.jobs_state.scroll = 0;
            }
            KeyCode::Char('g') => {
                self.jobs_state.selected = 0;
                self.jobs_state.scroll = 0;
            }
            KeyCode::Char('G') => {
                self.jobs_state.selected = len.saturating_sub(1);
                self.jobs_state.scroll = 0;
            }
            KeyCode::PageUp | KeyCode::Char('u') => {
                self.jobs_state.scroll = self.jobs_state.scroll.saturating_add(10);
            }
            KeyCode::PageDown | KeyCode::Char('d') => {
                self.jobs_state.scroll = self.jobs_state.scroll.saturating_sub(10);
            }
            KeyCode::Char('x') => {
                if let Some(job_id) = self.jobs.jobs.get(self.jobs_state.selected).map(|j| j.id) {
                    self.jobs.kill(job_id);
                }
            }
            KeyCode::Char('c') => {
                self.jobs.clear_finished();
                self.jobs_state.clamp(self.jobs.len());
            }
            KeyCode::Char('r') => {
                if let Some(script) = self
                    .jobs
                    .jobs
                    .get(self.jobs_state.selected)
                    .map(|j| j.script.clone())
                {
                    self.start_job(script);
                }
            }
            KeyCode::Enter => {
                if let Some(script) = self
                    .jobs
                    .jobs
                    .get(self.jobs_state.selected)
                    .map(|j| j.script.clone())
                {
                    self.open_file(id, script);
                }
            }
            _ => {}
        }
        self.bump();
    }

    pub fn shutdown_resources(&mut self) {
        if let Some(k) = self.kernel.take() {
            k.shutdown();
        }
        self.lsp = None;
        self.dap = None;
        self.jobs.kill_all();
        self.kernel_rx = None;
        for ws in &mut self.workspaces {
            for pane in ws.panes.values_mut() {
                for view in &mut pane.views {
                    if let ViewKind::Terminal(t) = &mut view.kind {
                        t.kill();
                    }
                }
            }
        }
    }

    fn on_kernel_event(&mut self, ev: KernelEvent) {
        match ev {
            KernelEvent::Ready { version } => {
                self.kernel_state = KernelState::Idle;
                self.kernel_version = Some(version.clone());
                self.console.system(format!("Ark {version} listo"));
                self.needs_env_refresh = true;
                self.start_lsp();
                self.start_dap();
            }
            KernelEvent::IoPub(msg) => self.on_jupyter(msg),
            KernelEvent::Shell(msg) => self.on_shell(msg),
            KernelEvent::Stdin(msg) => {
                if let JupyterMessageContent::InputRequest(req) = msg.content {
                    self.console.input_request = Some(req.prompt);
                    self.kernel_state = KernelState::InputRequest;
                    self.bump();
                }
            }
            KernelEvent::Died { status, log } => {
                self.kernel = None;
                self.kernel_rx = None;
                self.kernel_state = KernelState::Dead;
                self.console.busy = false;
                self.console.system(format!(
                    "kernel terminó (status {status:?}) · log: {log}"
                ));
            }
            KernelEvent::ServerStarted { comm_id, port } => {
                if comm_id.starts_with("mysis-dap") {
                    self.connect_dap(port);
                } else {
                    self.connect_lsp(port);
                }
            }
            KernelEvent::Error(e) => {
                self.console.system(format!("kernel: {e}"));
            }
        }
    }

    fn on_jupyter(&mut self, msg: JupyterMessage) {
        let pid = parent_id(&msg);
        match msg.content {
            JupyterMessageContent::Status(status) => {
                use jupyter_protocol::ExecutionState;
                match status.execution_state {
                    ExecutionState::Busy => {
                        self.kernel_state = KernelState::Busy;
                        self.console.busy = true;
                    }
                    ExecutionState::Idle => {
                        self.kernel_state = KernelState::Idle;
                        self.console.busy = false;
                        if let Some(pid) = &pid {
                            if let Some(Dest::Compute { idle_seen, .. }) =
                                self.pending.get_mut(pid)
                            {
                                *idle_seen = true;
                            }
                        }
                        self.finish_ready_computes();
                        if self.needs_env_refresh && !self.env.loading {
                            self.needs_env_refresh = false;
                            self.request_env();
                        }
                    }
                    _ => {}
                }
            }
            JupyterMessageContent::StreamContent(stream) => {
                let stderr = matches!(stream.name, jupyter_protocol::Stdio::Stderr);
                let mut echo = true;
                if let Some(pid) = &pid {
                    if let Some(Dest::Compute { text, .. }) = self.pending.get_mut(pid) {
                        text.push_str(&stream.text);
                        // El texto se muestra al cerrar el Compute, ya ordenado.
                        echo = false;
                    }
                }
                if echo {
                    self.console.append_stream(stderr, &stream.text);
                }
            }
            JupyterMessageContent::DisplayData(data) => {
                self.on_media(pid.as_deref(), &data.data, false);
            }
            JupyterMessageContent::ExecuteResult(result) => {
                self.on_media(pid.as_deref(), &result.data, true);
            }
            JupyterMessageContent::ErrorOutput(err) => {
                let mut echo = true;
                if let Some(pid) = &pid {
                    let is_compute = self
                        .pending
                        .get(pid)
                        .map(|d| matches!(d, Dest::Compute { .. }))
                        .unwrap_or(false);
                    if is_compute {
                        if let Some(Dest::Compute {
                            text,
                            errored,
                            echo: e,
                            ..
                        }) = self.pending.get_mut(pid)
                        {
                            text.push_str(&format!("Error: {}: {}\n", err.ename, err.evalue));
                            *errored = true;
                            echo = *e;
                        }
                    } else {
                        match self.pending.remove(pid) {
                            Some(Dest::Query { kind, path, .. }) => {
                                self.finish_query(kind, &path, true)
                            }
                            Some(Dest::Install { path, .. }) => self.finish_install(&path, true),
                            Some(Dest::PlotRerender { id, path, .. }) => {
                                self.finish_plot_rerender(id, &path)
                            }
                            _ => {}
                        }
                    }
                }
                if echo {
                    self.console
                        .append_error(&err.ename, &err.evalue, &err.traceback);
                }
            }
            JupyterMessageContent::CommMsg(comm) => {
                if self.dap_comm_id.as_deref() == Some(comm.comm_id.0.as_str()) {
                    self.on_dap_comm(&comm.data);
                }
            }
            _ => {}
        }
    }

    fn on_shell(&mut self, msg: JupyterMessage) {
        if let JupyterMessageContent::ExecuteReply(_) = msg.content {
            let Some(pid) = parent_id(&msg) else { return };
            // Un Compute espera Idle + ExecuteReply, en cualquier orden.
            if matches!(self.pending.get(&pid), Some(Dest::Compute { .. })) {
                if let Some(Dest::Compute { replied, .. }) = self.pending.get_mut(&pid) {
                    *replied = true;
                }
                self.finish_ready_computes();
                return;
            }
            match self.pending.remove(&pid) {
                // El archivo ya está cerrado cuando el kernel responde.
                Some(Dest::Query { kind, path, .. }) => self.finish_query(kind, &path, true),
                Some(Dest::Install { path, .. }) => self.finish_install(&path, true),
                Some(Dest::PlotRerender { id, path, .. }) => {
                    self.finish_plot_rerender(id, &path)
                }
                Some(Dest::View { client, name, .. }) => {
                    self.request_dataviewer(client, name, DataMode::Data);
                }
                Some(dest @ Dest::PlotSelected { .. }) => self.finish_plot_selected(dest, ""),
                // La consola no espera nada: no acumular en `pending`.
                _ => {}
            }
        }
    }

    /// Cierra los `Compute` que ya recibieron ExecuteReply e Idle. Se llama en
    /// ambos eventos, así el orden entre shell e iopub no importa.
    fn finish_ready_computes(&mut self) {
        let keys: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, d)| {
                matches!(
                    d,
                    Dest::Compute {
                        replied: true,
                        idle_seen: true,
                        ..
                    }
                )
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            if let Some(dest) = self.pending.remove(&key) {
                self.finish_compute(dest, "");
            }
        }
    }

    fn on_media(&mut self, pid: Option<&str>, media: &Media, echo_plain: bool) {
        let mut png = None;
        let mut png_base64 = None;
        let mut svg = None;
        let mut plain = None;
        for item in &media.content {
            match item {
                MediaType::Png(data) => {
                    png = crate::core::plot::decode_png(data);
                    png_base64 = Some(data.clone());
                }
                MediaType::Svg(text) => svg = Some(text.clone()),
                MediaType::Plain(text) => plain = Some(text.clone()),
                MediaType::Markdown(text) => plain = Some(text.clone()),
                _ => {}
            }
        }
        let has_image = png.is_some() || svg.is_some();
        // Un Compute acumula su texto y su PNG en el response estructurado.
        let mut is_compute = false;
        let mut show_plot = true;
        if let Some(pid) = pid {
            if let Some(Dest::Compute {
                text,
                plot_base64,
                echo,
                ..
            }) = self.pending.get_mut(pid)
            {
                is_compute = true;
                show_plot = *echo;
                if png_base64.is_some() {
                    *plot_base64 = png_base64;
                }
                if let Some(plain) = &plain {
                    if !has_image {
                        text.push_str(plain);
                        text.push('\n');
                    }
                }
            }
        }
        if show_plot {
            if let Some(png) = png {
                self.plots.add_png(png);
            }
            if let Some(svg) = svg {
                self.plots.add_svg(svg);
            }
        }
        let Some(plain) = plain else { return };
        if has_image {
            return;
        }
        if !is_compute && (echo_plain || !has_image) {
            self.console.append_plain(&plain);
            self.console.append_plain("\n");
        }
    }

    // ---------- pump ----------

    /// Drena kernel/PTY y corre timers. Devuelve true si algo cambió.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;

        let mut events = Vec::new();
        if let Some(rx) = &self.kernel_rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            self.on_kernel_event(ev);
            changed = true;
        }

        let mut lsp_events = Vec::new();
        if let Some(lsp) = &self.lsp {
            while let Ok(ev) = lsp.rx.try_recv() {
                lsp_events.push(ev);
            }
        }
        for ev in lsp_events {
            self.on_lsp_event(ev);
            changed = true;
        }

        let mut dap_events = Vec::new();
        if let Some(dap) = &self.dap {
            while let Ok(ev) = dap.rx.try_recv() {
                dap_events.push(ev);
            }
        }
        for ev in dap_events {
            self.on_dap_event(ev);
            changed = true;
        }

        let mut job_events = Vec::new();
        while let Ok(ev) = self.job_rx.try_recv() {
            job_events.push(ev);
        }
        for ev in job_events {
            self.jobs.apply(ev);
            changed = true;
        }
        changed |= self.jobs.poll();

        for ws in &mut self.workspaces {
            for pane in ws.panes.values_mut() {
                for view in &mut pane.views {
                    if let ViewKind::Terminal(t) = &mut view.kind {
                        changed |= t.pump();
                    }
                }
            }
        }

        let stale: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, d)| match d {
                Dest::Query { kind, started, .. } => started.elapsed() > kind.timeout(),
                // Instalar puede tardar minutos (compilar o bajar de CRAN).
                Dest::Install { started, .. } => started.elapsed() > Duration::from_secs(3600),
                Dest::PlotRerender { started, .. } => {
                    started.elapsed() > Duration::from_secs(60)
                }
                Dest::View { started, .. } => started.elapsed() > Duration::from_secs(30),
                // Una expresión R puede tardar; el corte es solo red de seguridad.
                Dest::Compute { started, .. } => started.elapsed() > Duration::from_secs(300),
                Dest::PlotSelected { started, .. } => {
                    started.elapsed() > Duration::from_secs(60)
                }
                Dest::Console => false,
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale {
            match self.pending.remove(&key) {
                Some(Dest::Query { kind, path, .. }) => self.finish_query(kind, &path, false),
                Some(Dest::Install { path, .. }) => self.finish_install(&path, false),
                Some(Dest::PlotRerender { id, path, .. }) => {
                    self.finish_plot_rerender(id, &path)
                }
                Some(dest @ Dest::Compute { .. }) => self.finish_compute(dest, "timeout"),
                Some(dest @ Dest::PlotSelected { .. }) => {
                    self.finish_plot_selected(dest, "timeout")
                }
                _ => {}
            }
            changed = true;
        }

        if self.dirty_layout && self.last_persist.elapsed() >= Duration::from_secs(1) {
            self.persist();
        }
        if let Some(t) = self.last_edit {
            if t.elapsed() >= Duration::from_secs(2) {
                self.autosave_all();
                self.last_edit = None;
            }
        } else if self.last_autosave.elapsed() >= Duration::from_secs(30) {
            self.autosave_all();
        }

        if changed {
            self.bump();
        }
        changed
    }

    fn ensure_terminals(&mut self, id: u64) {
        let Some(ws_id) = self.clients.get(&id).map(|c| c.active_ws) else {
            return;
        };
        let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) else {
            return;
        };
        for pane in ws.panes.values_mut() {
            let active = pane.active;
            if let Some(view) = pane.views.get_mut(active) {
                if let ViewKind::Terminal(t) = &mut view.kind {
                    t.ensure_started(24, 80);
                }
            }
        }
    }

    // ---------- persistencia ----------

    fn drafts_dir(&self) -> PathBuf {
        self.paths.session_dir.join("drafts")
    }

    fn autosave_all(&mut self) {
        let dir = self.drafts_dir();
        for ws in &self.workspaces {
            for pane in ws.panes.values() {
                for view in &pane.views {
                    if let ViewKind::Editor(ed) = &view.kind {
                        if !ed.dirty || ed.path.as_os_str().is_empty() {
                            continue;
                        }
                        let (mtime, size) = ed.base_stamp();
                        let draft = Draft {
                            path: ed.path.display().to_string(),
                            base_mtime_ns: mtime,
                            base_size: size,
                            text: ed.text(),
                        };
                        let _ = autosave::write_draft(&dir, &draft);
                    }
                }
            }
        }
        self.last_autosave = Instant::now();
    }

    fn persist(&mut self) {
        let sf = self.to_session_file();
        if let Err(e) = sf.save(&self.paths.session_dir) {
            self.status = format!("persist: {e}");
        }
        self.dirty_layout = false;
        self.last_persist = Instant::now();
    }

    fn to_session_file(&self) -> SessionFile {
        let mut cursors: Vec<SavedCursor> = Vec::new();
        for ws in &self.workspaces {
            for pane in ws.panes.values() {
                for view in &pane.views {
                    if let ViewKind::Editor(ed) = &view.kind {
                        let (row, col) = ed.cursor_pos();
                        let path = ed.path.display().to_string();
                        cursors.retain(|c| c.path != path);
                        cursors.push(SavedCursor {
                            path,
                            x: col as u32,
                            y: row as u32,
                            scroll: ed.area.vscroll.offset,
                        });
                    }
                }
            }
        }
        SessionFile {
            version: 1,
            cwd: self.cwd.display().to_string(),
            name: self.session_name.clone(),
            history: self.console.history.clone(),
            cursors,
            breakpoints: self
                .breakpoints
                .iter()
                .map(|(path, lines)| SavedBreakpoint {
                    path: path.display().to_string(),
                    lines: lines.iter().copied().collect(),
                })
                .collect(),
            active_workspace: self.active_workspace,
            next_workspace: self.next_ws,
            workspaces: self
                .workspaces
                .iter()
                .map(|ws| SavedWorkspace {
                    id: ws.id,
                    name: ws.name.clone(),
                    focused_pane: ws.focused,
                    layout: save_layout(&ws.layout),
                    panes: ws
                        .panes
                        .values()
                        .map(|pane| SavedPane {
                            id: pane.id,
                            active: pane.active,
                            views: pane
                                .views
                                .iter()
                                .map(|v| match &v.kind {
                                    ViewKind::Editor(ed) => SavedView {
                                        kind: "editor".into(),
                                        path: Some(ed.path.display().to_string()),
                                        cwd: None,
                                    },
                                    ViewKind::Console => simple_view("console"),
                                    ViewKind::Plots => simple_view("plots"),
                                    ViewKind::Environment => simple_view("environment"),
                                    ViewKind::History => simple_view("history"),
                                    ViewKind::Help => simple_view("help"),
                                    ViewKind::Packages => simple_view("packages"),
                                    ViewKind::DataViewer => simple_view("dataviewer"),
                                    ViewKind::Graveyard => simple_view("graveyard"),
                                    ViewKind::Diagnostics => simple_view("diagnostics"),
                                    ViewKind::Debug => simple_view("debug"),
                                    ViewKind::Jobs => simple_view("jobs"),
                                    ViewKind::Viewer => SavedView {
                                        kind: "viewer".into(),
                                        path: self
                                            .viewer
                                            .source_path
                                            .as_ref()
                                            .map(|p| p.display().to_string()),
                                        cwd: None,
                                    },
                                    ViewKind::Files(f) => SavedView {
                                        kind: "files".into(),
                                        path: None,
                                        cwd: Some(f.cwd.display().to_string()),
                                    },
                                    ViewKind::Terminal(t) => SavedView {
                                        kind: "terminal".into(),
                                        path: None,
                                        cwd: Some(t.cwd.display().to_string()),
                                    },
                                })
                                .collect(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    /// Reconstruye panes, layout y pane enfocado de un `SavedWorkspace`
    /// (usado al restaurar la sesión y por `:layout <nombre>`).
    fn build_workspace_views(
        &mut self,
        saved: &SavedWorkspace,
        cursors: &[SavedCursor],
    ) -> Option<(HashMap<PaneId, Pane>, LayoutNode, PaneId)> {
        let mut panes = HashMap::new();
        for sp in &saved.panes {
            let mut views = Vec::new();
            for sv in &sp.views {
                let kind = match sv.kind.as_str() {
                    "editor" => {
                        let path = sv.path.clone().map(PathBuf::from).unwrap_or_default();
                        match EditorState::open(path.clone()) {
                            Ok(mut ed) => {
                                if let Some(cur) = cursors
                                    .iter()
                                    .find(|c| c.path == path.display().to_string())
                                {
                                    ed.set_cursor_xy(cur.x, cur.y);
                                    ed.area.vscroll.offset = cur.scroll;
                                }
                                if let Some(draft) =
                                    autosave::read_draft(&self.drafts_dir(), &path)
                                {
                                    let stamp = file_stamp(&path).unwrap_or((0, 0));
                                    if draft.base_mtime_ns == stamp.0
                                        && draft.base_size == stamp.1
                                    {
                                        ed.set_text(&draft.text);
                                        ed.dirty = true;
                                    }
                                }
                                self.attach_buffer(&mut ed);
                                ViewKind::Editor(Box::new(ed))
                            }
                            Err(_) => continue,
                        }
                    }
                    "console" => ViewKind::Console,
                    "plots" => ViewKind::Plots,
                    "environment" => ViewKind::Environment,
                    "history" => ViewKind::History,
                    "help" => ViewKind::Help,
                    "packages" => ViewKind::Packages,
                    "dataviewer" => ViewKind::DataViewer,
                    "graveyard" => ViewKind::Graveyard,
                    "diagnostics" => ViewKind::Diagnostics,
                    "debug" => ViewKind::Debug,
                    "jobs" => ViewKind::Jobs,
                    "viewer" => {
                        if let Some(path) = &sv.path {
                            self.viewer.open_file(Path::new(path));
                        }
                        ViewKind::Viewer
                    }
                    "files" => ViewKind::Files(FilesState::new(
                        sv.cwd.clone().map(PathBuf::from).unwrap_or_else(|| self.cwd.clone()),
                    )),
                    "terminal" => ViewKind::Terminal(TerminalState::new(
                        sv.cwd.clone().map(PathBuf::from).unwrap_or_else(|| self.cwd.clone()),
                    )),
                    _ => continue,
                };
                views.push(View {
                    id: self.next_view,
                    kind,
                });
                self.next_view += 1;
            }
            if views.is_empty() {
                continue;
            }
            let active = sp.active.min(views.len() - 1);
            panes.insert(
                sp.id,
                Pane {
                    id: sp.id,
                    views,
                    active,
                },
            );
        }
        if panes.is_empty() {
            return None;
        }
        let layout = restore_layout(&saved.layout);
        let focused = if panes.contains_key(&saved.focused_pane) {
            saved.focused_pane
        } else {
            *panes.keys().next().unwrap()
        };
        Some((panes, layout, focused))
    }

    fn restore(&mut self, sf: SessionFile) -> bool {
        if sf.workspaces.is_empty() {
            return false;
        }
        self.session_name = sf.name.clone();
        self.console.history = sf.history;
        self.breakpoints = sf
            .breakpoints
            .into_iter()
            .map(|b| (PathBuf::from(b.path), b.lines.into_iter().collect()))
            .collect();
        let cursors = sf.cursors.clone();
        let mut workspaces: Vec<Workspace> = Vec::new();
        for saved in &sf.workspaces {
            let Some((panes, layout, focused)) = self.build_workspace_views(saved, &cursors) else {
                continue;
            };
            workspaces.push(Workspace {
                id: saved.id,
                name: saved.name.clone(),
                layout,
                focused,
                panes,
            });
        }
        if workspaces.is_empty() {
            return false;
        }
        self.next_ws = sf.next_workspace.max(
            workspaces.iter().map(|w| w.id).max().unwrap_or(0) + 1,
        );
        self.active_workspace = if workspaces.iter().any(|w| w.id == sf.active_workspace) {
            sf.active_workspace
        } else {
            workspaces[0].id
        };
        self.workspaces = workspaces;
        true
    }

    // ---------- helpers de vistas ----------

    fn with_view<R>(&mut self, id: u64, f: impl FnOnce(&mut ViewKind) -> R) -> Option<R> {
        let ws_id = self.clients.get(&id)?.active_ws;
        let ws = self.workspaces.iter_mut().find(|w| w.id == ws_id)?;
        let pane = ws.panes.get_mut(&ws.focused)?;
        let active = pane.active;
        let view = pane.views.get_mut(active)?;
        Some(f(&mut view.kind))
    }

    fn with_editor<R>(
        &mut self,
        id: u64,
        f: impl FnOnce(&mut EditorState) -> R,
    ) -> Option<R> {
        self.with_view(id, |kind| match kind {
            ViewKind::Editor(ed) => Some(f(ed)),
            _ => None,
        })
        .flatten()
    }

    fn with_terminal<R>(
        &mut self,
        id: u64,
        f: impl FnOnce(&mut TerminalState) -> R,
    ) -> Option<R> {
        self.with_view(id, |kind| match kind {
            ViewKind::Terminal(t) => Some(f(t)),
            _ => None,
        })
        .flatten()
    }

    fn with_files<R>(&mut self, id: u64, f: impl FnOnce(&mut FilesState) -> R) -> Option<R> {
        self.with_view(id, |kind| match kind {
            ViewKind::Files(files) => Some(f(files)),
            _ => None,
        })
        .flatten()
    }

    fn focused_tag(&self, id: u64) -> Option<ViewTag> {
        let client = self.clients.get(&id)?;
        let ws = self.workspaces.iter().find(|w| w.id == client.active_ws)?;
        let pane = ws.panes.get(&ws.focused)?;
        pane.views.get(pane.active).map(|v| v.kind.tag())
    }

    fn focused_editor(&self, id: u64) -> Option<&EditorState> {
        let client = self.clients.get(&id)?;
        let ws = self.workspaces.iter().find(|w| w.id == client.active_ws)?;
        let pane = ws.panes.get(&ws.focused)?;
        match &pane.views.get(pane.active)?.kind {
            ViewKind::Editor(ed) => Some(ed),
            _ => None,
        }
    }

    // ---------- render ----------

    pub fn render_for(&mut self, id: u64) -> Option<FramePatch> {
        let (w, h) = self.clients.get(&id)?.size;
        if w < 2 || h < 3 {
            return None;
        }
        self.ensure_terminals(id);
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).ok()?;
        let mut cursor = None;
        terminal
            .draw(|f| self.draw(f, id, &mut cursor))
            .ok()?;
        if let Some((plot_id, (w, h))) =
            self.plots
                .take_rerender(Instant::now(), Duration::from_millis(250))
        {
            self.request_plot_rerender(plot_id, w, h);
        }
        let new = terminal.backend().buffer().clone();
        let client = self.clients.get_mut(&id)?;
        let full = match &client.last {
            Some(old) => old.area != new.area,
            None => true,
        };
        let runs = if full {
            frame::full_runs(&new)
        } else {
            frame::diff_buffers(client.last.as_ref().unwrap(), &new)
        };
        client.last = Some(new);
        Some(FramePatch {
            width: w,
            height: h,
            full,
            runs,
            cursor,
        })
    }

    fn draw(&mut self, f: &mut Frame, id: u64, cursor: &mut Option<(u16, u16)>) {
        let area = f.area();
        if area.width < 24 || area.height < 6 {
            f.render_widget(Paragraph::new("terminal muy chica"), area);
            return;
        }
        let Some(client) = self.clients.get(&id) else {
            return;
        };
        let active_ws = client.active_ws;
        let mode = client.modal.mode();
        let term = client.term.clone();
        let client_count = self.clients.len();
        let cmdline_active = client.cmdline.active;
        let cmdline_input = client.cmdline.input.clone();
        let cmdline_cursor = client.cmdline.cursor;
        let cmdline_sugg = client.cmdline.suggestion.clone();
        let toolbar_on = client.toolbar && area.width >= 60;
        let last_mouse = client.last_mouse;
        let cell_px = {
            let (w, h) = client.caps.cell_px;
            if w == 0 || h == 0 { (8, 16) } else { (w, h) }
        };

        let theme = Theme::get();
        f.render_widget(
            Block::default().style(TStyle::default().fg(theme.fg.0).bg(theme.bg.0)),
            area,
        );

        let constraints = if toolbar_on {
            vec![
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(3),
                Constraint::Length(1),
            ]
        } else {
            vec![
                Constraint::Length(1),
                Constraint::Min(3),
                Constraint::Length(1),
            ]
        };
        let rows = Layout::vertical(constraints).split(area);
        let (toolbar_rect, body_rect, status_rect) = if toolbar_on {
            (Some(rows[1]), rows[2], rows[3])
        } else {
            (None, rows[1], rows[2])
        };

        // Taskbar.
        let mut spans = vec![Span::styled(
            " mysis ",
            TStyle::default().add_modifier(Modifier::BOLD),
        )];
        for ws in &self.workspaces {
            let style = if ws.id == active_ws {
                TStyle::default()
                    .bg(theme.taskbar_active.0)
                    .add_modifier(Modifier::BOLD)
            } else {
                TStyle::default()
            };
            spans.push(Span::styled(format!(" {}:{} ", ws.id, ws.name), style));
        }
        let (kernel_label, kernel_color) = match self.kernel_state {
            KernelState::Busy | KernelState::InputRequest => {
                (self.kernel_state.label(), theme.warning.0)
            }
            KernelState::Dead => (self.kernel_state.label(), theme.error.0),
            KernelState::Idle => (self.kernel_state.label(), theme.success.0),
            KernelState::Starting => (self.kernel_state.label(), theme.info.0),
            KernelState::Off => (self.kernel_state.label(), theme.muted.0),
        };
        spans.push(Span::styled(
            format!(" kernel:{kernel_label} "),
            TStyle::default().fg(kernel_color),
        ));
        if self.kernel_state == KernelState::InputRequest {
            spans.push(Span::styled(
                " debug: n paso · s entrar · c continuar · Q salir · o expr R ",
                TStyle::default().fg(theme.warning.0),
            ));
        }
        if area.width > 90 && !cmdline_active {
            spans.push(Span::styled(
                " : comandos · Alt+letra vistas ",
                TStyle::default().fg(theme.muted.0),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), rows[0]);

        // Barra de menús.
        let mut toolbar_hits: Vec<(u16, u16, u16, usize)> = Vec::new();
        let open_menu = self.clients.get(&id).and_then(|c| c.menu);
        if let Some(rect) = toolbar_rect {
            let mut spans = Vec::new();
            let mut x = rect.x;
            for (i, (label, _)) in MENUS.iter().enumerate() {
                let text = format!(" {label} ");
                let width = text.chars().count() as u16;
                let hovered = matches!(
                    last_mouse,
                    Some((my, mx)) if my == rect.y && mx >= x && mx < x + width
                );
                let active = open_menu.map(|m| m.index == i).unwrap_or(false);
                let style = if hovered || active {
                    TStyle::default()
                        .fg(Color::Black)
                        .bg(theme.accent.0)
                        .add_modifier(Modifier::BOLD)
                } else {
                    TStyle::default().fg(theme.accent.0)
                };
                spans.push(Span::styled(text, style));
                toolbar_hits.push((rect.y, x, x + width, i));
                x += width;
            }
            f.render_widget(Paragraph::new(Line::from(spans)), rect);
        }
        if let Some(client) = self.clients.get_mut(&id) {
            client.toolbar_hits = toolbar_hits.clone();
        }

        // Body.
        let mut hit_rects: Vec<(PaneId, Rect)> = Vec::new();
        let mut tab_hits: Vec<(PaneId, u16, u16, usize)> = Vec::new();
        let mut view_hits: Vec<(PaneId, u16, u16, ViewAction)> = Vec::new();
        let mut split_hits: Vec<SplitHit> = Vec::new();
        if let Some(ws_idx) = self.workspaces.iter().position(|w| w.id == active_ws) {
            let Session {
                workspaces,
                console,
                plots,
                env,
                help,
                packages,
                history,
                dataviewer,
                viewer,
                graveyard,
                diagnostics,
                diag_selected,
                hover,
                completion,
                breakpoints,
                debug,
                jobs,
                jobs_state,
                ..
            } = self;
            let ws = &mut workspaces[ws_idx];
            let rects = layout_rects(&ws.layout, body_rect);
            hit_rects = rects.clone();
            split_hits.clear();
            collect_splits(&ws.layout, body_rect, &mut Vec::new(), &mut split_hits);
            for (pane_id, rect) in rects {
                let focused = pane_id == ws.focused;
                let Some(pane) = ws.panes.get_mut(&pane_id) else {
                    continue;
                };
                draw_pane(
                    f, pane, rect, focused, console, plots, env, help, packages, history,
                    dataviewer, viewer, graveyard, diagnostics, *diag_selected,
                    hover.as_deref(), completion.as_ref(), breakpoints,
                    debug, &jobs.jobs, jobs_state, cursor, &mut tab_hits, &mut view_hits,
                    cell_px,
                );
            }
        }

        if let Some(client) = self.clients.get_mut(&id) {
            client.rects = hit_rects;
            client.tab_hits = tab_hits;
            client.view_hits = view_hits;
            client.splits = split_hits;
        }

        // Popup del menú abierto.
        let mut menu_rect = None;
        if let Some(menu) = self.clients.get(&id).and_then(|c| c.menu) {
            menu_rect = draw_menu(f, menu, &toolbar_hits, body_rect, theme);
        }
        if let Some(client) = self.clients.get_mut(&id) {
            client.menu_rect = menu_rect;
        }

        // Status (o consola de comandos).
        if cmdline_active {
            let before = &cmdline_input[..cmdline_cursor.min(cmdline_input.len())];
            let after = &cmdline_input[cmdline_cursor.min(cmdline_input.len())..];
            let rest = cmdline_sugg
                .strip_prefix(&cmdline_input)
                .unwrap_or("")
                .to_string();
            let line = Line::from(vec![
                Span::styled(
                    ":",
                    TStyle::default()
                        .fg(theme.accent.0)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(before.to_string()),
                Span::styled(after.to_string(), TStyle::default()),
                Span::styled(rest, TStyle::default().fg(theme.muted.0)),
            ]);
            f.render_widget(Paragraph::new(line), status_rect);
            let x = status_rect.x + 1 + before.chars().count() as u16;
            *cursor = Some((
                x.min(status_rect.right().saturating_sub(1)),
                status_rect.y,
            ));
            return;
        }
        let (mode_label, mode_color) = match mode {
            Mode::Normal => ("NORMAL", theme.mode_normal.0),
            Mode::Insert => ("INSERT", theme.mode_interact.0),
            Mode::Visual => ("VISUAL", theme.mode_visual.0),
        };
        let mut status_spans = vec![Span::styled(
            format!(" {mode_label} "),
            TStyle::default()
                .fg(Color::Black)
                .bg(mode_color)
                .add_modifier(Modifier::BOLD),
        )];
        if let Some(ed) = self.focused_editor(id) {
            let (row, col) = ed.cursor_pos();
            let name = ed
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("editor");
            status_spans.push(Span::raw(format!(
                " {name} {}:{} ",
                row + 1,
                col + 1
            )));
        }
        if self.lsp_started {
            status_spans.push(Span::raw(format!(
                "· lsp:{} · diags:{} ",
                self.lsp_status(),
                self.diagnostic_count()
            )));
        }
        if self.dap_started {
            status_spans.push(Span::raw(format!("· dap:{} ", self.dap_status())));
        }
        if self.debug.stopped {
            status_spans.push(Span::styled(
                format!("· DEBUG {} ", self.debug.reason),
                TStyle::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if !self.jobs.is_empty() {
            status_spans.push(Span::raw(format!(
                "· jobs:{}({}) ",
                self.jobs.len(),
                self.jobs.running()
            )));
        }
        status_spans.push(Span::raw(format!(
            "· kernel:{} · plots:{} · env:{} · {} cliente(s) · {}",
            self.kernel_state.label(),
            self.plots.len(),
            self.env.rows.len(),
            client_count,
            term
        )));
        if !self.status.is_empty() {
            status_spans.push(Span::styled(
                format!(" · {} ", self.status),
                TStyle::default().fg(theme.warning.0),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(status_spans)), status_rect);
    }
}

fn ct_button(b: MouseButton) -> CtMouseButton {
    match b {
        MouseButton::Left => CtMouseButton::Left,
        MouseButton::Right => CtMouseButton::Right,
        MouseButton::Middle => CtMouseButton::Middle,
        MouseButton::Other => CtMouseButton::Left,
    }
}

/// Archivos iniciales de un proyecto (`:newproject`).
fn project_template(name: &str, template: &str) -> Vec<(&'static str, String)> {
    let pkg: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '.' })
        .collect();
    let pkg = if pkg.starts_with(|c: char| c.is_ascii_alphabetic()) {
        pkg
    } else {
        format!("pkg{pkg}")
    };
    let rproj = format!(
        "Version: 1.0\n\nRestoreWorkspace: No\nSaveWorkspace: No\nAlwaysSaveHistory: Default\n\nEnableCodeIndexing: Yes\nUseSpacesForTab: Yes\nNumSpacesForTab: 2\nRnwWeave: knitr\nLaTeX: pdfLaTeX\n"
    );
    let mut out: Vec<(&'static str, String)> = Vec::new();
    match template {
        "r-package" => {
            out.push((
                "DESCRIPTION",
                format!(
                    "Package: {pkg}\nTitle: Lo que hace el paquete\nVersion: 0.0.0.9000\nAuthors@R: person(\"Nombre\", \"Apellido\", email = \"tu@email.com\", role = c(\"aut\", \"cre\"))\nDescription: Una descripción breve del paquete.\nLicense: MIT + file LICENSE\nEncoding: UTF-8\nRoxygenNote: 7.3.2\n"
                ),
            ));
            out.push(("NAMESPACE", "export(hello)\n".into()));
            out.push((
                "R/hello.R",
                "#' Saluda\n#'\n#' @param who Nombre\n#' @export\nhello <- function(who = \"mundo\") {\n  paste(\"Hola,\", who)\n}\n".into(),
            ));
            out.push((
                "tests/testthat.R",
                "library(testthat)\nlibrary(testPackage)\n\ntest_check(\"testPackage\")\n"
                    .replace("testPackage", &pkg),
            ));
            out.push((
                "tests/testthat/test-hello.R",
                "test_that(\"hello saluda\", {\n  expect_equal(hello(\"R\"), \"Hola, R\")\n})\n".into(),
            ));
            out.push(("LICENSE", "YEAR: 2026\nCOPYRIGHT HOLDER: Autor\n".into()));
        }
        "quarto" => {
            out.push((
                "_quarto.yml",
                format!("project:\n  type: default\ntitle: \"{name}\"\n"),
            ));
            out.push((
                "index.qmd",
                "---\ntitle: \"Inicio\"\n---\n\n## Hola\n\n```{r}\n1 + 1\n```\n".into(),
            ));
        }
        "shiny" => {
            out.push((
                "app.R",
                "library(shiny)\n\nui <- fluidPage(\n  titlePanel(\"Hola\"),\n  sliderInput(\"n\", \"Número\", 1, 100, 50),\n  plotOutput(\"hist\")\n)\n\nserver <- function(input, output, session) {\n  output$hist <- renderPlot(hist(rnorm(input$n)))\n}\n\nshinyApp(ui, server)\n".into(),
            ));
        }
        _ => {}
    }
    out.push((Box::leak(format!("{name}.Rproj").into_boxed_str()), rproj));
    out
}

/// ¿Es un nombre R simple (sin operadores)?
fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '.' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

/// `View(iris)` / `utils::View(head(iris))` → `Some("iris")` / `Some("head(iris)")`.
fn view_call_arg(line: &str) -> Option<String> {
    let t = line.trim();
    let t = t.strip_prefix("utils::").unwrap_or(t);
    let rest = t.strip_prefix("View(")?;
    let inner = rest.strip_suffix(')')?.trim();
    if inner.is_empty() {
        None
    } else {
        Some(inner.to_string())
    }
}

/// `str()`, `stats::str`, `` `str` `` → `str`.
fn clean_help_topic(raw: &str) -> String {
    let t = raw.trim().trim_matches('`');
    let t = t.rsplit("::").next().unwrap_or(t);
    let t = t.split('(').next().unwrap_or(t).trim();
    t.trim_end_matches(')').trim().to_string()
}

/// Pedido de ayuda detectado en la consola.
#[derive(Clone, Debug, PartialEq, Eq)]
enum HelpRequest {
    Topic(String),
    Search(String),
}

fn unquote_r_arg(s: &str) -> String {
    let s = s.trim();
    let s = s.trim_matches('`');
    if s.len() >= 2 {
        let bytes = s.as_bytes();
        let (first, last) = (bytes[0], bytes[s.len() - 1]);
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

/// `?tema`, `??tema`, `help(tema)`, `help.search(tema)` → pedido de ayuda.
/// Solo acepta una llamada completa: `x <- help(plot)` no matchea.
fn help_call_arg(line: &str) -> Option<HelpRequest> {
    let t = line.trim();
    if let Some(rest) = t.strip_prefix("??") {
        let topic = clean_help_topic(rest);
        return (!topic.is_empty()).then_some(HelpRequest::Search(topic));
    }
    if let Some(rest) = t.strip_prefix('?') {
        let topic = clean_help_topic(rest);
        return (!topic.is_empty()).then_some(HelpRequest::Topic(topic));
    }
    let t = t
        .strip_prefix("utils::")
        .or_else(|| t.strip_prefix("base::"))
        .or_else(|| t.strip_prefix("tools::"))
        .unwrap_or(t);
    if let Some(rest) = t.strip_prefix("help.search(") {
        let inner = rest.strip_suffix(')')?.trim();
        let topic = clean_help_topic(&unquote_r_arg(inner.split(',').next().unwrap_or("")));
        return (!topic.is_empty()).then_some(HelpRequest::Search(topic));
    }
    if let Some(rest) = t.strip_prefix("help(") {
        let inner = rest.strip_suffix(')')?.trim();
        let first = inner.split(',').next().unwrap_or("").trim();
        if first.starts_with("package") {
            return None;
        }
        let topic = clean_help_topic(&unquote_r_arg(first));
        return (!topic.is_empty()).then_some(HelpRequest::Topic(topic));
    }
    None
}

fn simple_view(kind: &str) -> SavedView {
    SavedView {
        kind: kind.into(),
        path: None,
        cwd: None,
    }
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    if idx == 0 {
        return 0;
    }
    let mut i = idx - 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx + 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Sugerencia (comando completo) para lo escrito en la consola `:`.
fn cmdline_suggestion(input: &str) -> String {
    let trimmed = input.trim_start();
    if let Some((cmd, rest)) = trimmed.split_once(' ') {
        let options: &[&str] = match cmd {
            "ws" => &["next", "prev", "new", "close"],
            "mouse" => &["on", "off"],
            _ => return String::new(),
        };
        let words: Vec<&str> = rest.split_whitespace().collect();
        if words.len() > 1 {
            return String::new();
        }
        let word = words.first().copied().unwrap_or("");
        return match options.iter().find(|o| o.starts_with(word)) {
            Some(opt) => format!("{cmd} {opt}"),
            None => String::new(),
        };
    }
    match COMMANDS.iter().find(|c| c.starts_with(trimmed)) {
        Some(cmd) => (*cmd).to_string(),
        None => String::new(),
    }
}

const KEY_CHEATSHEET: &str = "\
# Atajos

## Globales

- `F5` / `Ctrl+Enter`: correr línea o selección
- `F6` / `Ctrl+Shift+Enter`: correr archivo o chunk
- `Ctrl+S`: guardar · `Ctrl+F`: buscar
- `F1`: ayuda R · `F2`: completion
- `Ctrl+L`: limpiar consola
- `:`: consola de comandos
- `Esc`: cerrar popup / cancelar

## Paneles y vistas

- `Alt+flechas`: mover foco entre paneles
- `Alt+Supr` y luego flecha: vista anterior/siguiente (←/→) o primera/última (↑/↓)
- `Alt+e f o h p v g d j b t H`: Environment, Files, Plots, History, Packages,
  Viewer, Graveyard, Diagnostics, Jobs, Debug, Terminal, Help
- `:mouse on`: click, rueda, arrastre (bordes de pane incluidos), doble click
- En Help: `/` busca, `n/N` salta, `Esc` limpia
- Copiar en vistas: `v` ancla · `j/k` extiende · `y` copia · `Y` todo (OSC 52)
- Consola: `Tab` completa · DataViewer: `f` filtra · `4` estructura · `y` copia

## Editor (modo Normal)

- `h j k l`, `0 $`, `gg G`: moverse
- `w b e`: siguiente/anterior/fin de palabra
- `i a I A o O`: insertar
- `v V`, `Ctrl+A`: visual
- `d y c` + `d/y/c` o `iw`/`ip`: borrar, copiar, cambiar
- `p`: pegar · `u` / `Ctrl+R`: undo/redo · `x`: borrar carácter
- `F9`: breakpoint · `K`: hover · `gd`: definición
- `/`: buscar · `n` / `N`: siguiente/anterior
- `:mouse on` + click/rueda/arrastre/doble click (apagado por defecto)

## Comandos `:`

`:w :wa :q :q! :wq :e <ruta>` · `:sp :vsp :only` · `:restart :interrupt :clear`
`:ws <n|next|prev|new|close> :ls` · `:env :files :plots :term :console :history
:help <tema> :packages :install <pkg> :viewer :graveyard :diag :jobs :debug`
`:data <expr>` · `View(expr)` abre el DataViewer
`:job [archivo] :stopjob` · `:bp :bl :continue :next :stepin :stepout :stop :browser`
`:add <n> <cmd> :del <n> :aliases` · `:layout [save|delete] <n>`
`:enew :undo :redo :find :run :source :paste :clearplots`
`:plot next|prev|goto <id>|save <n>|list`
`:newproject <ruta> [template] [--no-git]`
`:detach :keys :mouse on|off :toolbar on|off :session name <n>`
";

fn parent_id(msg: &JupyterMessage) -> Option<String> {
    msg.parent_header.as_ref().map(|h| h.msg_id.clone())
}

fn to_crossterm(code: KeyCode, mods: Mods) -> Option<CEvent> {
    let ck = match code {
        KeyCode::Char(c) => CKey::Char(c),
        KeyCode::Enter => CKey::Enter,
        KeyCode::Esc => CKey::Esc,
        KeyCode::Tab => CKey::Tab,
        KeyCode::BackTab => CKey::BackTab,
        KeyCode::Backspace => CKey::Backspace,
        KeyCode::Delete => CKey::Delete,
        KeyCode::Insert => CKey::Insert,
        KeyCode::Up => CKey::Up,
        KeyCode::Down => CKey::Down,
        KeyCode::Left => CKey::Left,
        KeyCode::Right => CKey::Right,
        KeyCode::Home => CKey::Home,
        KeyCode::End => CKey::End,
        KeyCode::PageUp => CKey::PageUp,
        KeyCode::PageDown => CKey::PageDown,
        KeyCode::F(n) => CKey::F(n),
    };
    let mut m = CModifiers::NONE;
    if mods.ctrl {
        m |= CModifiers::CONTROL;
    }
    if mods.alt {
        m |= CModifiers::ALT;
    }
    if mods.shift {
        m |= CModifiers::SHIFT;
    }
    Some(CEvent::Key(CKeyEvent::new(ck, m)))
}

fn layout_rects(node: &LayoutNode, area: Rect) -> Vec<(PaneId, Rect)> {
    let mut out = Vec::new();
    fn walk(node: &LayoutNode, area: Rect, out: &mut Vec<(PaneId, Rect)>) {
        match node {
            LayoutNode::Leaf { pane } => out.push((*pane, area)),
            LayoutNode::Split {
                dir,
                ratio,
                first,
                second,
            } => {
                let ratio = (*ratio).clamp(10, 90);
                let chunks = match dir {
                    SplitDir::Vertical => Layout::horizontal([
                        Constraint::Percentage(ratio),
                        Constraint::Percentage(100 - ratio),
                    ])
                    .split(area),
                    SplitDir::Horizontal => Layout::vertical([
                        Constraint::Percentage(ratio),
                        Constraint::Percentage(100 - ratio),
                    ])
                    .split(area),
                };
                walk(first, chunks[0], out);
                walk(second, chunks[1], out);
            }
        }
    }
    walk(node, area, &mut out);
    out
}

/// Reparte `area` según el split (mismo criterio que el render).
fn split_chunks(area: Rect, dir: SplitDir, ratio: u16) -> (Rect, Rect) {
    let ratio = ratio.clamp(10, 90);
    let chunks = match dir {
        SplitDir::Vertical => Layout::horizontal([
            Constraint::Percentage(ratio),
            Constraint::Percentage(100 - ratio),
        ])
        .split(area),
        SplitDir::Horizontal => Layout::vertical([
            Constraint::Percentage(ratio),
            Constraint::Percentage(100 - ratio),
        ])
        .split(area),
    };
    (chunks[0], chunks[1])
}

/// Registra cada split con su área, orientación, ratio y camino en el árbol.
fn collect_splits(
    node: &LayoutNode,
    area: Rect,
    path: &mut Vec<bool>,
    out: &mut Vec<SplitHit>,
) {
    if let LayoutNode::Split {
        dir,
        ratio,
        first,
        second,
    } = node
    {
        out.push(SplitHit {
            path: path.clone(),
            dir: *dir,
            area,
            ratio: *ratio,
        });
        let (a, b) = split_chunks(area, *dir, *ratio);
        path.push(false);
        collect_splits(first, a, path, out);
        path.pop();
        path.push(true);
        collect_splits(second, b, path, out);
        path.pop();
    }
}

fn split_at_mut<'a>(node: &'a mut LayoutNode, path: &[bool]) -> Option<&'a mut LayoutNode> {
    if path.is_empty() {
        return Some(node);
    }
    match node {
        LayoutNode::Split { first, second, .. } => {
            if path[0] {
                split_at_mut(second, &path[1..])
            } else {
                split_at_mut(first, &path[1..])
            }
        }
        _ => None,
    }
}

/// ¿El click cae en el borde de este split?
fn split_boundary_hit(hit: &SplitHit, col: u16, row: u16) -> bool {
    if !hit
        .area
        .contains(ratatui::layout::Position::new(col, row))
    {
        return false;
    }
    let (_, b) = split_chunks(hit.area, hit.dir, hit.ratio);
    match hit.dir {
        SplitDir::Vertical => col == b.x || col + 1 == b.x,
        SplitDir::Horizontal => row == b.y || row + 1 == b.y,
    }
}

fn replace_leaf(node: &mut LayoutNode, target: PaneId, replacement: LayoutNode) -> bool {
    match node {
        LayoutNode::Leaf { pane } if *pane == target => {
            *node = replacement;
            true
        }
        LayoutNode::Leaf { .. } => false,
        LayoutNode::Split { first, second, .. } => {
            replace_leaf(first, target, replacement.clone())
                || replace_leaf(second, target, replacement)
        }
    }
}

fn save_layout(node: &LayoutNode) -> SavedLayout {
    match node {
        LayoutNode::Leaf { pane } => SavedLayout::Leaf { pane: *pane },
        LayoutNode::Split {
            dir,
            ratio,
            first,
            second,
        } => SavedLayout::Split {
            dir: match dir {
                SplitDir::Vertical => "vertical".into(),
                SplitDir::Horizontal => "horizontal".into(),
            },
            ratio: *ratio,
            first: Box::new(save_layout(first)),
            second: Box::new(save_layout(second)),
        },
    }
}

fn restore_layout(node: &SavedLayout) -> LayoutNode {
    match node {
        SavedLayout::Leaf { pane } => LayoutNode::Leaf { pane: *pane },
        SavedLayout::Split {
            dir,
            ratio,
            first,
            second,
        } => LayoutNode::Split {
            dir: if dir == "horizontal" {
                SplitDir::Horizontal
            } else {
                SplitDir::Vertical
            },
            ratio: *ratio,
            first: Box::new(restore_layout(first)),
            second: Box::new(restore_layout(second)),
        },
    }
}

fn default_workspace(
    id: u32,
    name: String,
    cwd: &Path,
    next_view: &mut u64,
) -> Workspace {
    let mut take = || {
        let v = *next_view;
        *next_view += 1;
        v
    };
    let editor = View {
        id: take(),
        kind: ViewKind::Editor(Box::new(
            EditorState::open(cwd.join("scratch.R")).unwrap_or_else(|_| {
                EditorState::open(PathBuf::from("/tmp/mysis-scratch.R")).unwrap()
            }),
        )),
    };
    let files = View {
        id: take(),
        kind: ViewKind::Files(FilesState::new(cwd.to_path_buf())),
    };
    let env = View {
        id: take(),
        kind: ViewKind::Environment,
    };
    let help = View {
        id: take(),
        kind: ViewKind::Help,
    };
    let packages = View {
        id: take(),
        kind: ViewKind::Packages,
    };
    let history = View {
        id: take(),
        kind: ViewKind::History,
    };
    let console = View {
        id: take(),
        kind: ViewKind::Console,
    };
    let plots = View {
        id: take(),
        kind: ViewKind::Plots,
    };
    let terminal = View {
        id: take(),
        kind: ViewKind::Terminal(TerminalState::new(cwd.to_path_buf())),
    };
    let mut panes = HashMap::new();
    // RStudio clásico: Source arriba-izquierda, Console abajo-izquierda,
    // Environment arriba-derecha y Files/Plots/Packages/Help abajo-derecha.
    panes.insert(
        1,
        Pane {
            id: 1,
            views: vec![editor],
            active: 0,
        },
    );
    panes.insert(
        2,
        Pane {
            id: 2,
            views: vec![console, terminal],
            active: 0,
        },
    );
    panes.insert(
        3,
        Pane {
            id: 3,
            views: vec![env, history],
            active: 0,
        },
    );
    panes.insert(
        4,
        Pane {
            id: 4,
            views: vec![files, plots, packages, help],
            active: 0,
        },
    );
    Workspace {
        id,
        name,
        layout: LayoutNode::Split {
            dir: SplitDir::Vertical,
            ratio: 60,
            first: Box::new(LayoutNode::Split {
                dir: SplitDir::Horizontal,
                ratio: 55,
                first: Box::new(LayoutNode::Leaf { pane: 1 }),
                second: Box::new(LayoutNode::Leaf { pane: 2 }),
            }),
            second: Box::new(LayoutNode::Split {
                dir: SplitDir::Horizontal,
                ratio: 50,
                first: Box::new(LayoutNode::Leaf { pane: 3 }),
                second: Box::new(LayoutNode::Leaf { pane: 4 }),
            }),
        },
        focused: 1,
        panes,
    }
}

#[allow(clippy::too_many_arguments)]
/// Dibuja el popup de un menú y devuelve su rect (hit testing).
fn draw_menu(
    f: &mut Frame,
    menu: MenuState,
    toolbar_hits: &[(u16, u16, u16, usize)],
    body_rect: Rect,
    theme: &Theme,
) -> Option<Rect> {
    let (title, entries) = MENUS.get(menu.index)?;
    let x = toolbar_hits
        .iter()
        .find(|(_, _, _, i)| *i == menu.index)
        .map(|(_, x0, _, _)| *x0)
        .unwrap_or(body_rect.x);
    let width = entries
        .iter()
        .map(|(label, _)| label.chars().count())
        .max()
        .unwrap_or(8) as u16
        + 4;
    let height = entries.len() as u16 + 2;
    let area = f.area();
    let rect = Rect::new(
        x.min(area.right().saturating_sub(width)),
        body_rect.y.min(area.bottom().saturating_sub(height)),
        width,
        height,
    );
    f.render_widget(Clear, rect);
    let inner_width = width.saturating_sub(2) as usize;
    let lines: Vec<Line> = entries
        .iter()
        .enumerate()
        .map(|(i, (label, cmd))| {
            let style = if i == menu.selected {
                TStyle::default()
                    .fg(Color::Black)
                    .bg(theme.accent.0)
                    .add_modifier(Modifier::BOLD)
            } else {
                TStyle::default()
            };
            // `»` = abre la consola `:` para completar.
            let mut text = format!(" {label} ");
            if cmd.ends_with(' ') {
                text.push('»');
            }
            let pad = inner_width.saturating_sub(text.chars().count());
            text.push_str(&" ".repeat(pad));
            Line::from(Span::styled(text, style))
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(format!(" {title} "))
                .border_style(TStyle::default().fg(theme.border_focused.0)),
        ),
        rect,
    );
    Some(rect)
}

fn draw_pane(
    f: &mut Frame,
    pane: &mut Pane,
    rect: Rect,
    focused: bool,
    console: &ConsoleState,
    plots: &mut PlotStore,
    env: &EnvState,
    help: &HelpState,
    packages: &PackagesState,
    history: &HistoryState,
    dataviewer: &DataViewerState,
    viewer: &ViewerState,
    graveyard: &GraveyardState,
    diagnostics: &HashMap<PathBuf, Vec<Diagnostic>>,
    diag_selected: usize,
    hover: Option<&[String]>,
    completion: Option<&CompletionPopup>,
    breakpoints: &HashMap<PathBuf, BTreeSet<usize>>,
    debug: &DebugState,
    jobs: &[Job],
    jobs_state: &mut JobsState,
    cursor: &mut Option<(u16, u16)>,
    tab_hits: &mut Vec<(PaneId, u16, u16, usize)>,
    view_hits: &mut Vec<(PaneId, u16, u16, ViewAction)>,
    cell_px: (u16, u16),
) {
    let theme = Theme::get();
    let mut tabs = Vec::new();
    let mut tab_x = rect.x + 1;
    for (i, view) in pane.views.iter().enumerate() {
        if i > 0 {
            tabs.push(Span::styled("│", TStyle::default().fg(theme.border.0)));
            tab_x += 1;
        }
        let style = if i == pane.active {
            TStyle::default()
                .fg(theme.accent.0)
                .add_modifier(Modifier::BOLD)
        } else {
            TStyle::default()
                .fg(theme.muted.0)
                .add_modifier(Modifier::DIM)
        };
        let label = format!(" {} ", view.kind.title());
        let width = label.chars().count() as u16;
        tab_hits.push((pane.id, tab_x, tab_x + width, i));
        tab_x += width;
        tabs.push(Span::styled(label, style));
    }
    let block = Block::bordered()
        .title(Line::from(tabs))
        .border_style(if focused {
            TStyle::default().fg(theme.border_focused.0)
        } else {
            TStyle::default().fg(theme.border.0)
        });
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    if inner.width < 2 || inner.height < 1 {
        return;
    }
    let active = pane.active;
    let Some(view) = pane.views.get_mut(active) else {
        return;
    };
    match &mut view.kind {
        ViewKind::Editor(ed) => {
            ed.sync_from_shared();
            // Gutter de 2 columnas para breakpoints y línea actual de debug.
            let gutter = if inner.width > 12 { 2 } else { 0 };
            let text_rect = Rect {
                x: inner.x + gutter,
                width: inner.width.saturating_sub(gutter),
                ..inner
            };
            let area_widget = TextArea::new()
                .cursor_style(TStyle::default().fg(theme.editor_cursor.0))
                .select_style(TStyle::default().bg(theme.editor_selection.0));
            f.render_stateful_widget(area_widget, text_rect, &mut ed.area);
            if gutter > 0 {
                draw_gutter(f, inner, gutter, ed, breakpoints, debug.current.as_ref());
            }
            draw_editor_extras(f, text_rect, ed, diagnostics, hover, completion);
            if focused {
                if let Some((x, y)) = ed.screen_cursor() {
                    if x >= text_rect.x
                        && x < text_rect.right()
                        && y >= text_rect.y
                        && y < text_rect.bottom()
                    {
                        *cursor = Some((x, y));
                    }
                }
            }
        }
        ViewKind::Console => console.render(f, inner, focused, cursor),
        ViewKind::Plots => {
            let total = plots.len();
            let active = plots.active;
            let id = plots.active_id().unwrap_or(0);
            // Resolución real pedida a R: celdas × píxeles por celda.
            let target = (
                inner.width as u32 * cell_px.0 as u32,
                inner.height.saturating_sub(1) as u32 * cell_px.1 as u32,
            );
            plots.set_target(target);
            let mut header = Vec::new();
            let mut x = inner.x;
            if total > 0 {
                header.push(Span::styled(
                    " ◀ ",
                    TStyle::default()
                        .fg(theme.accent.0)
                        .add_modifier(Modifier::BOLD),
                ));
                view_hits.push((pane.id, x, x + 3, ViewAction::PlotPrev));
                x += 3;
                let label = format!(
                    "{}/{} · plot {id} · {}×{} ",
                    active + 1,
                    total,
                    target.0,
                    target.1
                );
                header.push(Span::styled(
                    label.clone(),
                    TStyle::default().add_modifier(Modifier::BOLD),
                ));
                x += label.chars().count() as u16;
                header.push(Span::styled(
                    " ▶ ",
                    TStyle::default()
                        .fg(theme.accent.0)
                        .add_modifier(Modifier::BOLD),
                ));
                view_hits.push((pane.id, x, x + 3, ViewAction::PlotNext));
            } else {
                header.push(Span::styled(
                    " sin plots ",
                    TStyle::default().add_modifier(Modifier::DIM),
                ));
            }
            let mut lines = vec![Line::from(header)];
            lines.extend(plots.render(inner.width, inner.height.saturating_sub(1)));
            f.render_widget(Paragraph::new(lines), inner);
        }
        ViewKind::Environment => env.render(f, inner),
        ViewKind::History => history.render(f, inner, &console.history),
        ViewKind::Help => help.render(f, inner),
        ViewKind::Packages => packages.render(f, inner),
        ViewKind::DataViewer => dataviewer.render(f, inner),
        ViewKind::Viewer => viewer.render(f, inner),
        ViewKind::Graveyard => graveyard.render(f, inner),
        ViewKind::Diagnostics => diagnostics_view::render(
            f,
            inner,
            &lsp::flatten_diagnostics(diagnostics),
            diag_selected,
        ),
        ViewKind::Debug => debug.render(f, inner),
        ViewKind::Jobs => jobs_state.render(f, inner, jobs),
        ViewKind::Files(files) => files.render(f, inner),
        ViewKind::Terminal(t) => {
            t.resize(inner.height, inner.width);
            t.render(f, inner, focused, cursor);
        }
    }
}

/// Gutter del editor: `●` en breakpoints y `▶` en la línea actual de debug.
fn draw_gutter(
    f: &mut Frame,
    inner: Rect,
    width: u16,
    ed: &EditorState,
    breakpoints: &HashMap<PathBuf, BTreeSet<usize>>,
    debug_current: Option<&(PathBuf, usize)>,
) {
    let first = ed.area.vscroll.offset + ed.area.sub_row_offset as usize;
    let height = inner.height as usize;
    let buf = f.buffer_mut();
    if let Some(lines) = breakpoints.get(&ed.path) {
        for line in lines {
            let Some(row) = line.checked_sub(1) else { continue };
            if row < first || row >= first + height {
                continue;
            }
            let y = inner.y + (row - first) as u16;
            if let Some(cell) = buf.cell_mut((inner.x, y)) {
                cell.set_symbol("●");
                cell.set_fg(Color::Red);
            }
        }
    }
    if let Some((path, line)) = debug_current {
        let Some(row) = line.checked_sub(1) else {
            return;
        };
        if path == &ed.path && row >= first && row < first + height {
            let y = inner.y + (row - first) as u16;
            if let Some(cell) = buf.cell_mut((inner.x + width - 1, y)) {
                cell.set_symbol("▶");
                cell.set_fg(Color::Yellow);
            }
        }
    }
}

/// Subrayado de diagnósticos + popups de hover/completion sobre el editor.
fn draw_editor_extras(
    f: &mut Frame,
    inner: Rect,
    ed: &EditorState,
    diagnostics: &HashMap<PathBuf, Vec<Diagnostic>>,
    hover: Option<&[String]>,
    completion: Option<&CompletionPopup>,
) {
    // Diagnósticos: se aproxima la columna (Ark usa UTF-16; acá chars).
    if let Some(diags) = diagnostics.get(&ed.path) {
        let first = ed.area.vscroll.offset + ed.area.sub_row_offset as usize;
        let height = inner.height as usize;
        let buf = f.buffer_mut();
        for d in diags {
            if d.line < first || d.line >= first + height {
                continue;
            }
            let y = inner.y + (d.line - first) as u16;
            let end = if d.end_line == d.line {
                d.end
            } else {
                inner.width as usize
            };
            let color = match d.severity {
                1 => Color::Red,
                2 => Color::Yellow,
                _ => Color::Cyan,
            };
            for x in d.start..end.max(d.start + 1) {
                if x as u16 >= inner.width {
                    break;
                }
                let cell = &mut buf[(inner.x + x as u16, y)];
                cell.modifier |= Modifier::UNDERLINED;
                cell.fg = color;
            }
        }
    }

    // Resaltado de búsqueda.
    if !ed.search.matches.is_empty() {
        let first = ed.area.vscroll.offset + ed.area.sub_row_offset as usize;
        let height = inner.height as usize;
        let buf = f.buffer_mut();
        for (i, (line, start, end)) in ed.search.matches.iter().enumerate() {
            if *line < first || *line >= first + height {
                continue;
            }
            let y = inner.y + (*line - first) as u16;
            for x in *start..(*end).max(start + 1) {
                if x as u16 >= inner.width {
                    break;
                }
                let cell = &mut buf[(inner.x + x as u16, y)];
                cell.bg = if i == ed.search.selected {
                    Color::LightYellow
                } else {
                    Color::Yellow
                };
                cell.fg = Color::Black;
            }
        }
    }
    if ed.search.active {
        let bar = Rect::new(
            inner.x,
            inner.y + inner.height.saturating_sub(1),
            inner.width,
            1,
        );
        f.render_widget(Clear, bar);
        let style = TStyle::default().fg(Color::Black).bg(Color::Yellow);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" /{}{}  {}", ed.search.query,
                    if ed.search.regex { " (regex)" } else { "" },
                    ed.search.status()),
                style,
            ))),
            bar,
        );
    }

    if let Some(lines) = hover {
        let h = (lines.len() as u16 + 2).min(12).min(inner.height);
        let w = lines
            .iter()
            .map(|l| l.chars().count() as u16)
            .max()
            .unwrap_or(10)
            .saturating_add(4)
            .min(inner.width);
        let rect = popup_rect(inner, h, w);
        f.render_widget(Clear, rect);
        let text: Vec<Line> = lines
            .iter()
            .map(|l| Line::from(l.replace('`', "")))
            .collect();
        f.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .block(Block::bordered().title(" Hover · Esc ")),
            rect,
        );
    }

    if let Some(popup) = completion {
        let h = (popup.items.len() as u16 + 2).min(10).min(inner.height);
        let w = popup
            .items
            .iter()
            .map(|i| (i.label.chars().count() + i.detail.chars().count() + 3) as u16)
            .max()
            .unwrap_or(20)
            .saturating_add(4)
            .min(inner.width);
        let rect = popup_rect(inner, h, w);
        f.render_widget(Clear, rect);
        let height = rect.height.saturating_sub(2) as usize;
        let start = if popup.selected >= height {
            popup.selected + 1 - height
        } else {
            0
        };
        let lines: Vec<Line> = popup
            .items
            .iter()
            .enumerate()
            .skip(start)
            .map(|(i, item)| {
                let style = if i == popup.selected {
                    TStyle::default()
                        .bg(Color::Blue)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else {
                    TStyle::default()
                };
                Line::from(Span::styled(
                    format!(" {:<18} {}", item.label, item.detail),
                    style,
                ))
            })
            .collect();
        f.render_widget(
            Paragraph::new(lines)
                .block(Block::bordered().title(" Completion · Enter acepta · Esc cierra ")),
            rect,
        );
    }
}

fn popup_rect(inner: Rect, h: u16, w: u16) -> Rect {
    let h = h.max(1).min(inner.height);
    let w = w.max(1).min(inner.width);
    Rect::new(inner.x, inner.y + inner.height.saturating_sub(h), w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> InputEvent {
        InputEvent::Key {
            code,
            mods: Mods::default(),
        }
    }

    fn alt(code: KeyCode) -> InputEvent {
        InputEvent::Key {
            code,
            mods: Mods {
                alt: true,
                ..Default::default()
            },
        }
    }

    /// Abre `:` en la vista enfocada, escribe `text` y ejecuta.
    fn cmd(s: &mut Session, id: u64, text: &str) -> Action {
        s.handle_input(id, key(KeyCode::Char(':')));
        for c in text.chars() {
            s.handle_input(id, key(KeyCode::Char(c)));
        }
        s.handle_input(id, key(KeyCode::Enter))
    }

    fn session() -> Session {
        Session::new(PathBuf::from("/tmp"))
    }

    #[test]
    fn default_layout_has_four_panes() {
        let s = session();
        let ws = &s.workspaces[0];
        assert_eq!(ws.panes.len(), 4);
        let rects = layout_rects(&ws.layout, Rect::new(0, 0, 100, 40));
        assert_eq!(rects.len(), 4);
        let total: u32 = rects.iter().map(|(_, r)| r.width as u32 * r.height as u32).sum();
        assert!(total <= 100 * 40);
    }

    #[test]
    fn cmdline_creates_and_switches_workspaces() {
        let mut s = session();
        let (id, _r) = s.add_client(100, 30, "test".into(), Caps::default());
        cmd(&mut s, id, "ws new");
        assert_eq!(s.workspaces.len(), 2);
        assert_eq!(s.clients[&id].active_ws, 2);
        cmd(&mut s, id, "ws 1");
        assert_eq!(s.clients[&id].active_ws, 1);
    }

    #[test]
    fn cmdline_detaches() {
        let mut s = session();
        let (id, _r) = s.add_client(100, 30, "test".into(), Caps::default());
        let action = cmd(&mut s, id, "detach");
        assert!(matches!(action, Action::Detach));
    }

    #[test]
    fn normal_operators_and_insert_motions() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        temp_editor(&mut s, id, "ops.R", "uno dos\ntres\n");
        let _ = s.render_for(id);

        // `yy` copia la línea; `dd` borra la primera.
        s.handle_input(id, key(KeyCode::Char('y')));
        s.handle_input(id, key(KeyCode::Char('y')));
        assert_eq!(s.register, "uno dos");
        s.handle_input(id, key(KeyCode::Char('d')));
        s.handle_input(id, key(KeyCode::Char('d')));
        assert_eq!(s.focused_editor(id).unwrap().text(), "tres\n");

        // `ciw`: cambia la palabra y entra a Insert.
        s.handle_input(id, key(KeyCode::Char('c')));
        s.handle_input(id, key(KeyCode::Char('i')));
        s.handle_input(id, key(KeyCode::Char('w')));
        assert_eq!(s.mode(id), Mode::Insert);
        for c in "cuatro".chars() {
            s.handle_input(id, key(KeyCode::Char(c)));
        }
        s.handle_input(id, key(KeyCode::Esc));
        assert_eq!(s.focused_editor(id).unwrap().text(), "cuatro\n");

        // `A` agrega al final; `I` al principio.
        s.handle_input(id, key(KeyCode::Char('A')));
        s.handle_input(id, key(KeyCode::Char('X')));
        s.handle_input(id, key(KeyCode::Esc));
        s.handle_input(id, key(KeyCode::Char('I')));
        s.handle_input(id, key(KeyCode::Char('Y')));
        s.handle_input(id, key(KeyCode::Esc));
        assert_eq!(s.focused_editor(id).unwrap().text(), "YcuatroX\n");
    }

    #[test]
    fn mouse_click_focuses_pane_and_moves_cursor() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        temp_editor(&mut s, id, "mouse.R", "uno\ndos\ntres\n");
        let _ = s.render_for(id);
        let rects = s.clients[&id].rects.clone();
        let (editor_id, editor_rect) = rects.iter().find(|(pid, _)| *pid == 1).copied().unwrap();

        // Click cerca del fondo del editor: mueve el cursor a una línea > 0.
        let row = editor_rect.bottom() - 2;
        let col = editor_rect.x + 3;
        s.handle_input(
            id,
            InputEvent::Mouse {
                action: MouseAction::Down(MouseButton::Left),
                row,
                col,
                mods: Mods::default(),
            },
        );
        assert_eq!(s.workspaces[0].focused, editor_id);
        assert!(s.focused_editor(id).unwrap().cursor_pos().0 >= 1);

        // Click en otro pane le da el foco.
        let (other_id, other_rect) =
            rects.iter().find(|(pid, _)| *pid != editor_id).copied().unwrap();
        s.handle_input(
            id,
            InputEvent::Mouse {
                action: MouseAction::Down(MouseButton::Left),
                row: other_rect.y + 2,
                col: other_rect.x + 2,
                mods: Mods::default(),
            },
        );
        assert_eq!(s.workspaces[0].focused, other_id);
    }

    #[test]
    fn undo_and_redo() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        temp_editor(&mut s, id, "redo.R", "abc\n");
        let _ = s.render_for(id);
        s.handle_input(id, key(KeyCode::Char('A')));
        s.handle_input(id, key(KeyCode::Char('Z')));
        s.handle_input(id, key(KeyCode::Esc));
        assert_eq!(s.focused_editor(id).unwrap().text(), "abcZ\n");
        s.handle_input(id, key(KeyCode::Char('u')));
        assert_eq!(s.focused_editor(id).unwrap().text(), "abc\n");
        s.handle_input(
            id,
            InputEvent::Key {
                code: KeyCode::Char('r'),
                mods: Mods { ctrl: true, ..Default::default() },
            },
        );
        assert_eq!(s.focused_editor(id).unwrap().text(), "abcZ\n");
    }

    fn temp_commands(s: &mut Session, name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mysis-cmds-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        s.commands_path = dir.join("commands.toml");
        s.commands = CommandsFile::default();
        dir
    }

    #[test]
    fn alias_expands_and_persists() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let dir = temp_commands(&mut s, "alias");

        cmd(&mut s, id, "add dbg jobs");
        assert_eq!(s.commands.aliases.get("dbg").map(String::as_str), Some("jobs"));
        cmd(&mut s, id, "dbg");
        assert_eq!(s.focused_tag(id), Some(ViewTag::Jobs));

        // Persistió en commands.toml.
        let saved = CommandsFile::load(&s.commands_path);
        assert_eq!(saved.aliases.get("dbg").map(String::as_str), Some("jobs"));

        cmd(&mut s, id, "del dbg");
        assert!(s.commands.aliases.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn alias_recursion_is_capped() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let dir = temp_commands(&mut s, "rec");
        cmd(&mut s, id, "add a a");
        cmd(&mut s, id, "a");
        assert!(s.status.contains("recursión"), "status: {}", s.status);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn layout_save_apply_and_delete() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let dir = temp_commands(&mut s, "layout");
        cmd(&mut s, id, "vsp");
        assert_eq!(s.workspaces[0].panes.len(), 5);
        cmd(&mut s, id, "layout save cinco");
        cmd(&mut s, id, "only");
        assert_eq!(s.workspaces[0].panes.len(), 1);
        cmd(&mut s, id, "layout cinco");
        assert_eq!(s.workspaces[0].panes.len(), 5);
        cmd(&mut s, id, "layout delete cinco");
        assert!(!s.commands.layouts.contains_key("cinco"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn new_project_writes_template() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let dir = std::env::temp_dir().join(format!("mysis-proj-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        cmd(
            &mut s,
            id,
            &format!("newproject {} r-package --no-git", dir.display()),
        );
        assert!(dir.join("DESCRIPTION").exists());
        assert!(dir.join("NAMESPACE").exists());
        assert!(dir.join("R/hello.R").exists());
        assert!(dir.join("tests/testthat/test-hello.R").exists());
        assert!(dir.join(".gitignore").exists());
        assert!(!dir.join(".git").exists());
        assert!(s.status.starts_with("proyecto creado"), "status: {}", s.status);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn enew_opens_scratch_editor() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.cwd = std::env::temp_dir().join(format!("mysis-scratch-{}", std::process::id()));
        std::fs::create_dir_all(&s.cwd).unwrap();
        cmd(&mut s, id, "enew");
        let ed = s.focused_editor(id).unwrap();
        assert!(ed.path.ends_with("scratch-1.R"), "path: {:?}", ed.path);
        std::fs::remove_dir_all(&s.cwd).ok();
    }

    #[test]
    fn insert_key_enters_insert_mode() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        temp_editor(&mut s, id, "insert.R", "abc\n");
        let _ = s.render_for(id);
        s.handle_input(id, key(KeyCode::Insert));
        assert_eq!(s.mode(id), Mode::Insert);
        s.handle_input(id, key(KeyCode::Esc));
        assert_eq!(s.mode(id), Mode::Normal);
    }

    #[test]
    fn session_name_persists() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        cmd(&mut s, id, "session name mi-proyecto");
        assert_eq!(s.session_name.as_deref(), Some("mi-proyecto"));
        cmd(&mut s, id, "name otro");
        assert_eq!(s.session_name.as_deref(), Some("otro"));
        cmd(&mut s, id, "session name mi-proyecto");
        assert_eq!(s.session_info(None).name.as_deref(), Some("mi-proyecto"));
        let saved = s.to_session_file();
        let mut other = session();
        assert!(other.restore(saved));
        assert_eq!(other.session_name.as_deref(), Some("mi-proyecto"));
    }

    #[test]
    fn window_client_ws_new_opens_a_window() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.set_window(id, true);
        let before = s.clients[&id].active_ws;
        cmd(&mut s, id, "ws new");
        assert_eq!(s.clients[&id].active_ws, before);
        let out = s.take_outbox(id);
        assert!(
            matches!(out.first(), Some(Response::OpenWindow(_))),
            "outbox: {out:?}"
        );

        // Sin modo ventana cambia de workspace en la misma terminal.
        s.set_window(id, false);
        cmd(&mut s, id, "ws new");
        assert_ne!(s.clients[&id].active_ws, before);
    }

    #[test]
    fn mouse_click_switches_pane_tab() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let _ = s.render_for(id);
        let (pane, x0, _, _) = *s.clients[&id]
            .tab_hits
            .iter()
            .find(|(p, _, _, i)| *p == 4 && *i == 1)
            .expect("pestaña Plots del pane 4");
        let y = s.clients[&id]
            .rects
            .iter()
            .find(|(p, _)| *p == pane)
            .map(|(_, r)| r.y)
            .unwrap();
        s.handle_input(
            id,
            InputEvent::Mouse {
                action: MouseAction::Down(MouseButton::Left),
                row: y,
                col: x0 + 1,
                mods: Mods::default(),
            },
        );
        assert_eq!(s.workspaces[0].focused, pane);
        assert_eq!(s.focused_tag(id), Some(ViewTag::Plots));
    }

    #[test]
    fn plot_commands_navigate_and_save() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.plots.add_png(b"PNG1".to_vec());
        s.plots.add_png(b"PNG2".to_vec());
        assert_eq!(s.plots.active_id(), Some(2));
        cmd(&mut s, id, "plot prev");
        assert_eq!(s.plots.active_id(), Some(1));
        cmd(&mut s, id, "plot goto 2");
        assert_eq!(s.plots.active_id(), Some(2));

        let dir = std::env::temp_dir().join(format!("mysis-plot-cmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        s.cwd = dir.clone();
        cmd(&mut s, id, "plot goto 1 save miplot");
        assert!(dir.join("miplot.png").exists());
        assert_eq!(std::fs::read(dir.join("miplot.png")).unwrap(), b"PNG1");

        cmd(&mut s, id, "plot goto 99");
        assert!(s.status.contains("no existe"), "status: {}", s.status);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn mouse_drag_resizes_split() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let _ = s.render_for(id);
        let hit = s.clients[&id]
            .splits
            .iter()
            .find(|h| h.path.is_empty())
            .cloned()
            .expect("split raíz");
        let (a, b) = split_chunks(hit.area, hit.dir, hit.ratio);
        let (col, row) = match hit.dir {
            SplitDir::Vertical => (b.x, a.y + 2),
            SplitDir::Horizontal => (a.x + 2, b.y),
        };
        s.handle_input(
            id,
            InputEvent::Mouse {
                action: MouseAction::Down(MouseButton::Left),
                row,
                col,
                mods: Mods::default(),
            },
        );
        assert!(s.clients[&id].drag_split.is_some());
        let (col2, row2) = match hit.dir {
            SplitDir::Vertical => (hit.area.x + hit.area.width / 2, row),
            SplitDir::Horizontal => (col, hit.area.y + hit.area.height / 2),
        };
        s.handle_input(
            id,
            InputEvent::Mouse {
                action: MouseAction::Drag(MouseButton::Left),
                row: row2,
                col: col2,
                mods: Mods::default(),
            },
        );
        let ratio = match &s.workspaces[0].layout {
            LayoutNode::Split { ratio, .. } => *ratio,
            _ => 0,
        };
        assert_eq!(ratio, 50);
        s.handle_input(
            id,
            InputEvent::Mouse {
                action: MouseAction::Up(MouseButton::Left),
                row: row2,
                col: col2,
                mods: Mods::default(),
            },
        );
        assert!(s.clients[&id].drag_split.is_none());
    }

    #[test]
    fn plot_target_uses_cell_pixels() {
        let mut s = session();
        let caps = Caps {
            images: false,
            cell_px: (2, 4),
            protocol: String::new(),
        };
        let (id, _r) = s.add_client(120, 40, "test".into(), caps);
        s.plots.add_png(b"PNG".to_vec());
        s.handle_input(id, alt(KeyCode::Char('o')));
        let _ = s.render_for(id);
        let (tw, th) = s.plots.target.expect("target");
        // Es celdas × cell_px, no el tamaño del terminal.
        assert!(tw >= 80 && th >= 40, "target: {tw}x{th}");
        assert_eq!(tw % 2, 0);
        assert_eq!(th % 4, 0);
    }

    #[test]
    fn plot_rerender_reads_file() {
        let mut s = session();
        s.plots.add_png(b"PNG".to_vec());
        let id = s.plots.active_id().unwrap();
        let dir = std::env::temp_dir().join(format!("mysis-rerender-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plot.png");
        let png = vec![7u8; 200];
        std::fs::write(&path, &png).unwrap();
        s.finish_plot_rerender(id, &path);
        assert_eq!(s.plots.items[0].png, png);
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn plot_arrows_are_clickable() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.plots.add_png(b"PNG1".to_vec());
        s.plots.add_png(b"PNG2".to_vec());
        s.handle_input(id, alt(KeyCode::Char('o')));
        let _ = s.render_for(id);
        let (pane, x0, _, _) = *s.clients[&id]
            .view_hits
            .iter()
            .find(|(_, _, _, a)| *a == ViewAction::PlotNext)
            .expect("flecha ▶");
        let y = s.clients[&id]
            .rects
            .iter()
            .find(|(p, _)| *p == pane)
            .map(|(_, r)| r.y + 1)
            .unwrap();
        let before = s.plots.active;
        s.handle_input(
            id,
            InputEvent::Mouse {
                action: MouseAction::Down(MouseButton::Left),
                row: y,
                col: x0 + 1,
                mods: Mods::default(),
            },
        );
        assert_ne!(s.plots.active, before);
    }

    #[test]
    fn toolbar_click_and_toggle() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.clients.get_mut(&id).unwrap().toolbar = true;
        let _ = s.render_for(id);

        // Click en el menú File y elegir "Abrir archivo" con hotkey.
        let (y, x0, _, _) = *s.clients[&id]
            .toolbar_hits
            .iter()
            .find(|h| h.3 == 0)
            .expect("menú File");
        s.handle_input(
            id,
            InputEvent::Mouse {
                action: MouseAction::Down(MouseButton::Left),
                row: y,
                col: x0 + 1,
                mods: Mods::default(),
            },
        );
        assert!(s.clients[&id].menu.is_some());
        let _ = s.render_for(id);
        assert!(s.clients[&id].menu_rect.is_some());
        // Hotkey 'a' = "Abrir archivo".
        s.handle_input(id, key(KeyCode::Char('a')));
        assert_eq!(s.clients[&id].menu.unwrap().selected, 1);
        s.handle_input(id, key(KeyCode::Enter));
        assert!(s.clients[&id].cmdline.active);
        assert_eq!(s.clients[&id].cmdline.input, "e ");

        s.handle_input(id, key(KeyCode::Esc));
        cmd(&mut s, id, "toolbar off");
        let _ = s.render_for(id);
        assert!(s.clients[&id].toolbar_hits.is_empty());
    }

    #[test]
    fn view_call_and_data_open_dataviewer() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.workspaces[0].focused = 2; // consola

        // `View(iris)` se intercepta: no va al kernel.
        s.console.insert_str("View(iris)");
        s.handle_input(id, key(KeyCode::Enter));
        assert_eq!(s.focused_tag(id), Some(ViewTag::DataViewer));
        assert_eq!(s.dataviewer.source, "iris");

        // Y también por comando.
        cmd(&mut s, id, "data mtcars");
        assert_eq!(s.dataviewer.source, "mtcars");
    }

    #[test]
    fn help_topic_is_normalized() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.workspaces[0].focused = 2; // consola
        for raw in ["str()", "stats::str", "`str`"] {
            s.help.topic = None;
            // Tras cada consulta el foco queda en Help: volver a la consola.
            s.focus_console(id);
            s.console.insert_str(&format!("?{raw}"));
            s.handle_input(id, key(KeyCode::Enter));
            assert_eq!(s.help.topic.as_deref(), Some("str"), "tema {raw:?}");
        }
    }

    #[test]
    fn tab_completes_console_from_commands() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.workspaces[0].focused = 2; // consola
        s.handle_input(id, key(KeyCode::Char('i')));
        s.console.insert_str(":w");
        s.handle_input(id, key(KeyCode::Tab));
        let items = &s.console.completion.as_ref().expect("popup").items;
        assert!(items.contains(&":w".to_string()));
        assert!(items.contains(&":ws".to_string()));
        // Enter acepta el seleccionado.
        s.handle_input(id, key(KeyCode::Enter));
        assert!(s.console.input.starts_with(":w"));
        assert!(s.console.completion.is_none());
    }

    #[test]
    fn help_requests_route_to_help_view() {
        assert_eq!(
            help_call_arg("?plot"),
            Some(HelpRequest::Topic("plot".into()))
        );
        assert_eq!(
            help_call_arg("??plot"),
            Some(HelpRequest::Search("plot".into()))
        );
        assert_eq!(
            help_call_arg("help(plot)"),
            Some(HelpRequest::Topic("plot".into()))
        );
        assert_eq!(
            help_call_arg("utils::help(\"plot\")"),
            Some(HelpRequest::Topic("plot".into()))
        );
        assert_eq!(
            help_call_arg("help.search('plot')"),
            Some(HelpRequest::Search("plot".into()))
        );
        // Solo una llamada completa, no código embebido.
        assert_eq!(help_call_arg("x <- help(plot)"), None);
        assert_eq!(help_call_arg("help(package = \"graphics\")"), None);
    }

    #[test]
    fn copies_help_view_to_clipboard() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.handle_input(id, alt(KeyCode::Char('H')));
        s.help.finish("linea uno\nlinea dos\nlinea tres");
        s.help.scroll = 1;
        // v ancla en la línea visible, j baja, y copia el rango.
        s.handle_input(id, key(KeyCode::Char('v')));
        s.handle_input(id, key(KeyCode::Char('j')));
        s.handle_input(id, key(KeyCode::Char('y')));
        let out = s.take_outbox(id);
        assert!(
            matches!(out.first(), Some(Response::Clipboard(t)) if t == "linea dos\nlinea tres"),
            "outbox: {out:?}"
        );
        assert_eq!(s.register, "linea dos\nlinea tres");

        // Y copia todo.
        s.handle_input(id, key(KeyCode::Char('Y')));
        let out = s.take_outbox(id);
        assert!(
            matches!(out.first(), Some(Response::Clipboard(t)) if t == "linea uno\nlinea dos\nlinea tres"),
            "outbox: {out:?}"
        );
    }

    #[test]
    fn cmdline_quit_bang_detaches() {
        let mut s = session();
        let (id, _r) = s.add_client(100, 30, "test".into(), Caps::default());
        assert!(matches!(cmd(&mut s, id, "q!"), Action::Detach));
        assert!(matches!(cmd(&mut s, id, "qa!"), Action::Detach));
        assert!(matches!(cmd(&mut s, id, "qa"), Action::Detach));
    }

    #[test]
    fn cmdline_opens_completes_and_closes() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.handle_input(id, key(KeyCode::Char(':')));
        assert!(s.clients[&id].cmdline.active);
        for c in "ws ".chars() {
            s.handle_input(id, key(KeyCode::Char(c)));
        }
        assert_eq!(s.clients[&id].cmdline.suggestion, "ws next");
        s.handle_input(id, key(KeyCode::Tab));
        assert_eq!(s.clients[&id].cmdline.input, "ws next");
        s.handle_input(id, key(KeyCode::Esc));
        assert!(!s.clients[&id].cmdline.active);
    }

    #[test]
    fn cmdline_history_navigates() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        cmd(&mut s, id, "ws 1");
        s.handle_input(id, key(KeyCode::Char(':')));
        s.handle_input(id, key(KeyCode::Up));
        assert_eq!(s.clients[&id].cmdline.input, "ws 1");
        s.handle_input(id, key(KeyCode::Down));
        assert!(s.clients[&id].cmdline.input.is_empty());
        s.handle_input(id, key(KeyCode::Esc));
    }

    #[test]
    fn alt_supr_chord_switches_view() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        // Pane 4 tiene varias vistas (Files/Plots/Packages/Help).
        s.workspaces[0].focused = 4;
        let before = s.focused_tag(id);
        s.handle_input(id, alt(KeyCode::Delete));
        assert!(s.clients[&id].tab_pending);
        s.handle_input(id, key(KeyCode::Right));
        assert_ne!(s.focused_tag(id), before);
        assert!(!s.clients[&id].tab_pending);
    }

    #[test]
    fn cmdline_split_and_only() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        cmd(&mut s, id, "vsp");
        assert_eq!(s.workspaces[0].panes.len(), 5);
        cmd(&mut s, id, "only");
        assert_eq!(s.workspaces[0].panes.len(), 1);
    }

    #[test]
    fn colon_in_console_depends_on_mode() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.workspaces[0].focused = 2;
        // En Normal, `:` abre la consola de comandos.
        s.handle_input(id, key(KeyCode::Char(':')));
        assert!(s.clients[&id].cmdline.active);
        s.handle_input(id, key(KeyCode::Esc));
        // En Insert es texto de R.
        s.handle_input(id, key(KeyCode::Char('i')));
        s.handle_input(id, key(KeyCode::Char(':')));
        assert!(!s.clients[&id].cmdline.active);
        assert_eq!(s.console.input, ":");
    }

    #[test]
    fn cmdline_edit_opens_file() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let dir = std::env::temp_dir().join(format!("mysis-e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("abrir.R");
        std::fs::write(&path, "1\n").unwrap();
        cmd(&mut s, id, &format!("e {}", path.display()));
        assert_eq!(s.focused_tag(id), Some(ViewTag::Editor));
        assert_eq!(s.focused_editor(id).unwrap().path, path);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn render_produces_full_then_diff() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let first = s.render_for(id).unwrap();
        assert!(first.full);
        let second = s.render_for(id).unwrap();
        assert!(!second.full);
        assert!(second.runs.is_empty());
    }

    #[test]
    fn render_after_edit_has_runs() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let _ = s.render_for(id).unwrap();
        s.handle_input(id, key(KeyCode::Char('i')));
        s.handle_input(id, key(KeyCode::Char('Z')));
        let patch = s.render_for(id).unwrap();
        assert!(!patch.full);
        assert!(!patch.runs.is_empty());
    }

    #[test]
    fn typing_edits_focused_editor() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.handle_input(id, key(KeyCode::Char('i')));
        s.handle_input(id, key(KeyCode::Char('X')));
        let text = s.focused_editor(id).unwrap().text();
        assert!(text.starts_with('X'));
    }

    #[test]
    fn alt_arrow_moves_focus() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        assert_eq!(s.workspaces[0].focused, 1);
        s.handle_input(id, alt(KeyCode::Right));
        assert_ne!(s.workspaces[0].focused, 1);
        s.handle_input(id, alt(KeyCode::Left));
        assert_eq!(s.workspaces[0].focused, 1);
    }

    #[test]
    fn alt_letter_opens_views() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        for (c, tag) in [
            ('h', ViewTag::History),
            ('H', ViewTag::Help),
            ('p', ViewTag::Packages),
            ('g', ViewTag::Graveyard),
            ('j', ViewTag::Jobs),
        ] {
            s.handle_input(id, alt(KeyCode::Char(c)));
            assert_eq!(s.focused_tag(id), Some(tag), "tecla {c}");
        }
    }

    #[test]
    fn history_enter_fills_console_input() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.console.history.push("x <- 1".into());
        s.console.history.push("print(x)".into());
        s.handle_input(id, alt(KeyCode::Char('h')));
        s.handle_input(id, key(KeyCode::Enter));
        assert_eq!(s.console.input, "print(x)");
        assert_eq!(s.focused_tag(id), Some(ViewTag::Console));
    }

    #[test]
    fn console_question_mark_opens_help() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        // Enfocar la consola: el pane 2 del layout default.
        s.workspaces[0].focused = 2;
        s.console.insert_str("?mean");
        s.handle_input(id, key(KeyCode::Enter));
        assert_eq!(s.help.topic.as_deref(), Some("mean"));
        assert_eq!(s.focused_tag(id), Some(ViewTag::Help));
        assert!(s.console.input.is_empty());
    }

    #[test]
    fn history_persists_in_session_file() {
        let mut s = session();
        s.console.history.push("uno".into());
        s.console.history.push("dos".into());
        let saved = s.to_session_file();
        assert_eq!(saved.history, vec!["uno", "dos"]);
        let mut other = session();
        assert!(other.restore(saved));
        assert_eq!(other.console.history, vec!["uno", "dos"]);
    }

    #[test]
    fn packages_install_input_opens_and_cancels() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.handle_input(id, alt(KeyCode::Char('p')));
        s.handle_input(id, key(KeyCode::Char('i')));
        assert!(s.packages.input.is_some());
        s.handle_input(id, key(KeyCode::Char('x')));
        assert_eq!(s.packages.input.as_deref(), Some("x"));
        s.handle_input(id, key(KeyCode::Esc));
        assert!(s.packages.input.is_none());
    }

    #[test]
    fn packages_install_rejects_bad_name() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.handle_input(id, alt(KeyCode::Char('p')));
        s.handle_input(id, key(KeyCode::Char('i')));
        for c in "a;b".chars() {
            s.handle_input(id, key(KeyCode::Char(c)));
        }
        s.handle_input(id, key(KeyCode::Enter));
        // No se dispara nada: el input sigue abierto con el error.
        assert!(s.packages.input.is_some());
        assert_eq!(s.packages.last_result.as_ref().map(|r| r.1), Some(false));
    }

    #[test]
    fn views_share_buffer_text_across_workspaces() {
        let dir = std::env::temp_dir().join(format!("mysis-share-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("share.R");
        std::fs::write(&path, "x <- 1\n").unwrap();
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.open_file(id, path.clone());
        // Segundo workspace: abrir el mismo archivo crea otra vista del buffer.
        cmd(&mut s, id, "ws new");
        s.open_file(id, path.clone());
        // Editar en el segundo workspace.
        s.handle_input(id, key(KeyCode::Char('i')));
        s.handle_input(id, key(KeyCode::Char('Y')));
        s.handle_input(id, key(KeyCode::Esc));
        // Volver al primero y forzar sync con una tecla.
        cmd(&mut s, id, "ws 1");
        s.handle_input(id, key(KeyCode::Left));
        let text = s.focused_editor(id).unwrap().text();
        assert!(text.starts_with('Y'), "texto: {text:?}");
        // Y al revés: editar en el primero se ve en el segundo.
        s.handle_input(id, key(KeyCode::Char('i')));
        s.handle_input(id, key(KeyCode::Char('Z')));
        s.handle_input(id, key(KeyCode::Esc));
        cmd(&mut s, id, "ws 2");
        s.handle_input(id, key(KeyCode::Left));
        let text = s.focused_editor(id).unwrap().text();
        assert!(text.contains('Z'), "texto: {text:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    fn temp_editor(s: &mut Session, id: u64, name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mysis-session-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        s.open_file(id, path.clone());
        path
    }

    #[test]
    fn visual_yank_delete_and_paste() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let path = temp_editor(&mut s, id, "visual.R", "hola mundo\n");
        // `v i w` selecciona "hola"; `y` copia y sale.
        s.handle_input(id, key(KeyCode::Char('v')));
        s.handle_input(id, key(KeyCode::Char('i')));
        s.handle_input(id, key(KeyCode::Char('w')));
        s.handle_input(id, key(KeyCode::Char('y')));
        assert_eq!(s.register, "hola");
        assert_eq!(s.focused_editor(id).unwrap().text(), "hola mundo\n");
        // `G` al final y `p` pega.
        s.handle_input(id, key(KeyCode::Char('G')));
        s.handle_input(id, key(KeyCode::Char('p')));
        let text = s.focused_editor(id).unwrap().text();
        assert_eq!(text.matches("hola").count(), 2, "texto: {text:?}");
        // `0` + `dw` borra la primera palabra.
        s.handle_input(id, key(KeyCode::Char('g')));
        s.handle_input(id, key(KeyCode::Char('g')));
        s.handle_input(id, key(KeyCode::Char('0')));
        s.handle_input(id, key(KeyCode::Char('d')));
        s.handle_input(id, key(KeyCode::Char('w')));
        let text = s.focused_editor(id).unwrap().text();
        assert_eq!(text.lines().next().unwrap().trim(), "mundo", "texto: {text:?}");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn visual_paragraph_object() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let path = temp_editor(&mut s, id, "para.R", "uno\ndos\n\ntres\n");
        s.handle_input(id, key(KeyCode::Char('v')));
        s.handle_input(id, key(KeyCode::Char('i')));
        s.handle_input(id, key(KeyCode::Char('p')));
        assert_eq!(
            s.focused_editor(id).unwrap().selected_text().as_deref(),
            Some("uno\ndos")
        );
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn graveyard_lists_and_discards_drafts() {
        use crate::core::autosave::Draft;
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let path = PathBuf::from("/tmp/mysis-grave-test.R");
        autosave::write_draft(
            &s.drafts_dir(),
            &Draft {
                path: path.display().to_string(),
                base_mtime_ns: 0,
                base_size: 0,
                text: "x <- 1\n".into(),
            },
        )
        .unwrap();
        s.handle_input(id, alt(KeyCode::Char('g')));
        assert_eq!(s.focused_tag(id), Some(ViewTag::Graveyard));
        assert_eq!(s.graveyard.entries.len(), 1);
        s.handle_input(id, key(KeyCode::Char('x')));
        assert!(s.graveyard.entries.is_empty());
        assert!(autosave::read_draft(&s.drafts_dir(), &path).is_none());
    }

    #[test]
    fn diagnostics_panel_navigates_and_opens() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let path = temp_editor(&mut s, id, "diag.R", "x <- 1\n");
        s.diagnostics.insert(
            path,
            vec![Diagnostic {
                line: 0,
                start: 2,
                end_line: 0,
                end: 5,
                severity: 1,
                message: "boom".into(),
            }],
        );
        s.handle_input(id, alt(KeyCode::Char('d')));
        assert_eq!(s.focused_tag(id), Some(ViewTag::Diagnostics));
        s.handle_input(id, key(KeyCode::Enter));
        assert_eq!(s.focused_tag(id), Some(ViewTag::Editor));
        assert_eq!(s.focused_editor(id).unwrap().cursor_pos(), (0, 2));
    }

    #[test]
    fn gd_without_lsp_reports_status() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.handle_input(id, key(KeyCode::Char('g')));
        s.handle_input(id, key(KeyCode::Char('d')));
        assert!(s.status.contains("LSP"), "status: {}", s.status);
    }

    #[test]
    fn gg_goes_to_start() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        s.handle_input(id, key(KeyCode::Char('G')));
        s.handle_input(id, key(KeyCode::Char('g')));
        s.handle_input(id, key(KeyCode::Char('g')));
        let (row, col) = s.focused_editor(id).unwrap().cursor_pos();
        assert_eq!((row, col), (0, 0));
    }

    #[test]
    fn session_file_roundtrip_in_memory() {
        let s = session();
        let saved = s.to_session_file();
        assert_eq!(saved.workspaces.len(), 1);
        let mut other = session();
        assert!(other.restore(saved));
        assert_eq!(other.workspaces.len(), 1);
    }

    #[test]
    fn b_toggles_breakpoint_and_persists() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let path = temp_editor(&mut s, id, "bp.R", "x <- 1\ny <- 2\n");
        // El layout del TextArea se calcula al renderizar; sin esto Down no mueve.
        let _ = s.render_for(id);
        s.handle_input(id, key(KeyCode::F(9)));
        assert!(s.breakpoints[&path].contains(&1));
        s.handle_input(id, key(KeyCode::Down));
        s.handle_input(id, key(KeyCode::F(9)));
        assert!(s.breakpoints[&path].contains(&2));
        s.handle_input(id, key(KeyCode::F(9)));
        assert!(!s.breakpoints[&path].contains(&2));
        let saved = s.to_session_file();
        assert_eq!(saved.breakpoints.len(), 1);
        assert_eq!(saved.breakpoints[0].lines, vec![1]);
        // Restaurar en otra sesión.
        let mut other = session();
        assert!(other.restore(saved));
        assert_eq!(other.breakpoints[&path], BTreeSet::from([1]));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn debug_command_replies_to_prompt_or_executes() {
        let mut s = session();
        s.console.input_request = Some("Browse[1]> ".into());
        s.debug_console_command("n");
        assert!(s.console.input_request.is_none());
        // Sin prompt de stdin (stop de DAP) se ejecuta como código de consola.
        s.debug_console_command(".mysis_debug_marker <- TRUE");
        let rendered: String = s
            .console
            .lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains(".mysis_debug_marker <- TRUE"), "consola: {rendered}");
    }

    #[test]
    fn dap_comm_execute_is_parsed() {
        let mut s = session();
        s.dap_comm_id = Some("mysis-dap-x".into());
        s.console.input_request = Some("Browse[1]> ".into());
        let data = serde_json::json!({
            "msg_type": "execute",
            "content": {"command": "s"}
        });
        let map = data.as_object().unwrap().clone();
        s.on_dap_comm(&map);
        assert!(s.console.input_request.is_none());
        // Forma RPC alternativa: sin prompt se ejecuta en la consola.
        let data = serde_json::json!({"method": "execute", "params": {"command": ".mysis_rpc_marker <- 1"}});
        s.on_dap_comm(data.as_object().unwrap());
        let rendered: String = s
            .console
            .lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains(".mysis_rpc_marker <- 1"), "consola: {rendered}");
    }

    #[test]
    fn jobs_view_runs_and_collects_output() {
        let mut s = session();
        let (id, _r) = s.add_client(120, 40, "test".into(), Caps::default());
        let tx = s.job_tx.clone();
        s.jobs
            .spawn(
                tx,
                "sh",
                &["-c".into(), "printf 'job-line\\n'".into()],
                Path::new("t.sh"),
                Path::new("/tmp"),
            )
            .unwrap();
        s.handle_input(id, alt(KeyCode::Char('j')));
        assert_eq!(s.focused_tag(id), Some(ViewTag::Jobs));
        let start = Instant::now();
        while s.jobs.get(0).map(|j| j.status.running()).unwrap_or(false)
            && start.elapsed() < Duration::from_secs(5)
        {
            s.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        // Drenar las últimas líneas.
        s.pump();
        let job = s.jobs.get(0).unwrap();
        assert!(!job.status.running());
        assert!(
            job.lines.iter().any(|l| l == "job-line"),
            "líneas: {:?}",
            job.lines
        );
    }
}
