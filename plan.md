# Mysis — Plan de ejecución (v0.2 + v0.3 + UX)

> Estado: v0.2 y v0.3 aplicados y verificados hasta el Sprint 14 (teclado sin prefijo, pseudo-vim, ratón), más el modo ventana `--window`.
> Objetivo: un corte vertical usable, no el v1 completo.
> Ark verificado en esta máquina: **0.1.252** (`/home/jcaro/mysis/ark`).
> R verificado: **4.6.2**. Shell del usuario: **dash**.

---

## 0. Resumen ejecutivo

Este one-shot implementa **v0.2**: el loop diario mínimo de RStudio en TUI. La extensión **v0.3** (LSP, History/Help/Packages, búsqueda, DataViewer, Viewer, debugger) está en §11 y ya está aplicada hasta el Sprint 14. Los Sprints 12–14 (consola `:` sin prefijo, pseudo-vim alineado y ratón) quedaron aplicados y verificados; el mapa final está en §11.10.

Incluye:

1. Ark real por Jupyter/ZMQ: ejecutar, consola, interrupción, restart, plots, Environment.
2. Editor real sobre archivos con `rat-text`, guardar, dirty, correr línea/selección/chunk.
3. Layout 2x2 con panes, tabs y foco; workspaces concurrentes.
4. Terminal PTY con `vt100` + `tui-term` y `dash`.
5. Persistencia de sesión (`session.toml`) y autosave de drafts.
6. Multi-cliente: dos terminales/ventanas sobre la misma sesión.

**No entra en v0.2** (queda para v0.3): LSP, debugger/DAP, Rmd→MD/Viewer, DataViewer, Help, Packages, History, Dashboard, Connections, búsqueda, text objects, jobs. En v0.3 ya están LSP, History, Help, Packages (consulta), Viewer, DataViewer, búsqueda, `browser()` y selección; siguen pendientes instalar de CRAN, C2 (buffer compartido), graveyard, operaciones de Visual y los extras de §11.7.

### Definición de terminado

1. `mysis` abre el layout 2x2, Ark arranca y `1+1` imprime `[1] 2`.
2. `plot(1:10)` aparece en Plots y sobrevive a detach/attach.
3. `x <- 42` aparece en Environment; `Enter` imprime `str(x)`.
4. Abrir `script.R`, editar, `Ctrl+S`, dirty se limpia; reabrir muestra el cambio.
5. Terminal `dash`: `echo HOLA` visible; resize funciona.
6. Dos clientes: uno edita, el otro ve consola/plots; workspaces independientes.
7. Detach/reattach restaura layout, archivos y drafts; `ls`/`kill` correctos.
8. `cargo test` verde; `MYSIS_IT=1 cargo test --test ark` verde; `scripts/smoke.sh` verde.

---

## 1. Preflight

```sh
cd /home/jcaro/mysis
./ark --version
R --version | head -1
cargo test
```

Esperado:

```text
Ark 0.1.252
R version 4.6.2 ...
test result: ok. 32 passed
```

Si Ark no arranca, **detenerse acá**. No construir UI sobre un kernel roto.

Variable de trabajo:

```sh
export MYSIS_ARK=/home/jcaro/mysis/ark
```

Orden de detección de Ark:

1. `$MYSIS_ARK`
2. `./ark`
3. `vendor/ark`
4. `ark` en `PATH`

Error claro si no aparece:

```text
ark no encontrado. Instalá Ark o seteá MYSIS_ARK=/ruta/a/ark
```

---

## 2. Dependencias

Editar `Cargo.toml`.

```toml
[dependencies]
ratatui = "0.30"
rat-text = "4.0.2"
tui-term = "0.3.4"
portable-pty = "0.9"
jupyter-zmq-client = "3.0.1"
jupyter-protocol = "2.0.4"
tokio = { version = "1", features = ["rt-multi-thread", "macros", "time", "process", "sync"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
toml = "1"
uuid = { version = "1", features = ["v4"] }
base64 = "0.22"
image = { version = "0.25", default-features = false, features = ["png"] }
anyhow = "1"
sha2 = "0.10"
libc = "0.2"
```

Sin protocolos de imagen de terminal (Kitty/Ghostty/iTerm): Mysis es standalone
y los plots van siempre por halfblocks. No agregar `ratatui-image`.

Notas:

- `tui-term 0.3.4` usa `vt100 0.16.2`; usar `tui_term::vt100`, **no** agregar `vt100` directo.
- `rat-text 4` y `tui-term 0.3` usan `ratatui-core 0.1`, compatible con `ratatui 0.30`.
- `jupyter-zmq-client` trae `zeromq`, `tokio` y `ring`; no agregar ZMQ a mano.
- `image` solo PNG; SVG se guarda como texto para exportar.

---

## 3. Arquitectura target

```text
┌──────────────────────────────┐
│ cliente TUI (una por ventana)│
│  TTY, teclas, frames diff    │
└──────────────┬───────────────┘
               │ Unix socket (postcard)
┌──────────────▼───────────────┐
│ server mysisd                │
│  Session                     │
│   ├─ Workspaces              │
│   │   ├─ Panes (layout tree) │
│   │   └─ Views               │
│   ├─ KernelHandle ── Ark ZMQ │
│   ├─ PTY readers ── dash     │
│   ├─ Plots / Env / Files     │
│   └─ session.toml + drafts   │
└──────────────────────────────┘
```

Reglas:

- Server = único dueño del estado mutable.
- Cliente = TTY, decode de input, escritura de frames.
- Kernel y PTY corren en tareas/hilos y mandan eventos al server.
- El server renderiza **solo** el workspace activo de cada cliente.
- Dos clientes en el mismo workspace comparten foco/cursor; workspaces distintos son independientes.

---

## 4. Mapa de archivos

### Nuevos

| Archivo | Responsabilidad |
|---|---|
| `src/core/kernel.rs` | Ark: connection file, ZMQ, comandos, eventos, restart |
| `src/core/ansi.rs` | Parser SGR/ANSI a spans de ratatui |
| `src/core/plot.rs` | Store PNG/SVG y render halfblocks |
| `src/core/pty.rs` | PTY, reader thread, resize, input encode |
| `src/core/input_encode.rs` | Teclas → bytes para PTY |
| `src/core/editor.rs` | `EditorState`, piece table + `rat-text`, save/run |
| `src/core/session_file.rs` | `session.toml` load/save atómico |
| `src/core/autosave.rs` | Drafts atómicos |
| `src/server/views/mod.rs` | Dispatch de views |
| `src/server/views/console.rs` | Consola R |
| `src/server/views/env.rs` | Environment |
| `src/server/views/files.rs` | Files |
| `src/server/views/plots.rs` | Plots |
| `src/server/views/terminal.rs` | Terminal |
| `examples/ark_ping.rs` | Ping mínimo a Ark: `1+1` |
| `tests/ark.rs` | E2E con Ark real |
| `tests/pty.rs` | E2E terminal |
| `tests/smoke.rs` | Smoke del TUI real en PTY |
| `tests/editor.rs` | E2E editar/guardar |
| `scripts/smoke.sh` | Smoke del TUI en PTY (sin tmux) |

### Modificados

| Archivo | Cambio |
|---|---|
| `Cargo.toml` | Dependencias |
| `src/core/mod.rs` | Nuevos módulos |
| `src/server/mod.rs` | Nuevo módulo `views` |
| `src/server/protocol.rs` | Protocolo v2 |
| `src/server/session.rs` | Reescritura: Session/Workspace/Pane/View/layout/dispatch |
| `src/server/daemon.rs` | Pumps de kernel/PTY, timer de persistencia/autosave |
| `src/client/mod.rs` | Caps, cursor, frames, imágenes opcional |
| `src/cli.rs` | `--file`, `ls` extendido, `open` opcional |
| `tests/e2e.rs` | Adaptar a protocolo v2 |

---

## 5. Bloques de ejecución

Solo `cargo check` después de cada bloque. Tests completos al final.

### Bloque 0 — Preflight

- Verificar Ark/R/cargo.
- Guardar `MYSIS_ARK`.
- `cargo test` actual.

**Check:** `cargo test` verde.

---

### Bloque 1 — Dependencias + protocolo v2

#### 1.1 Cargo

Agregar dependencias de §2. Compilar stubs vacíos si hace falta.

#### 1.2 `protocol.rs`

Subir `PROTO_VERSION` a `2`.

Agregar:

```rust
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caps {
    pub images: bool,
    pub cell_px: (u16, u16),
    pub protocol: String,
}
```

`Hello`:

```rust
Request::Hello {
    proto_version: u32,
    width: u16,
    height: u16,
    term: String,
    caps: Caps,
}
```

Requests nuevos:

```rust
Request::Run { code: String }
Request::Interrupt
Request::RestartKernel
Request::OpenFile { path: String }
Request::SaveFile
Request::OpenTerminal
Request::QueryEnv
```

`SessionInfo` extendido:

```rust
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub cwd: String,
    pub clients: u32,
    pub workspaces: Vec<WorkspaceInfo>,
    pub kernel: String,
    pub busy: bool,
    pub plots: usize,
    pub env_rows: usize,
    pub open_files: Vec<String>,
}
```

`Response::Image` (imagen nativa por terminal) queda descartado: Mysis es
standalone. `Caps.images`/`cell_px`/`protocol` quedan en el struct por
compatibilidad pero no se usan.

**Check:** `cargo check && cargo test --lib`.

---

### Bloque 2 — Kernel Ark

#### 2.1 `core/kernel.rs`

Tipos:

```rust
pub enum KernelCmd {
    Execute {
        id: String,
        code: String,
        silent: bool,
        store_history: bool,
        allow_stdin: bool,
    },
    Interrupt,
    InputReply(String),
    Shutdown,
    Restart,
}

pub enum KernelEvent {
    Ready { version: String },
    IoPub(JupyterMessage),
    Shell(JupyterMessage),
    Died { status: Option<i32>, log: String },
    Error(String),
}

pub struct KernelHandle {
    tx: tokio::sync::mpsc::UnboundedSender<KernelCmd>,
}
```

`spawn_kernel`:

1. `peek_ports_with_listeners(127.0.0.1, 5)`.
2. Crear `ConnectionInfo`:

```rust
ConnectionInfo {
    ip: "127.0.0.1".into(),
    transport: Transport::TCP,
    shell_port: ports[0],
    iopub_port: ports[1],
    stdin_port: ports[2],
    control_port: ports[3],
    hb_port: ports[4],
    key: Uuid::new_v4().simple().to_string(),
    signature_scheme: "hmac-sha256".into(),
    kernel_name: Some("ark".into()),
}
```

3. Escribir `<session_dir>/kernel.json`.
4. Soltar listeners.
5. Spawn:

```sh
$MYSIS_ARK --connection_file <kernel.json> \
  --session-mode notebook \
  --log <session_dir>/logs/ark.log
```

6. `current_dir(cwd)`, stdout/stderr null, `RUST_LOG=warn`.
7. Conexiones con identidad compartida:

```rust
let identity = peer_identity_for_session(&session_id)?;
let shell = create_client_shell_connection_with_identity(&info, &session_id, identity.clone()).await?;
let stdin = create_client_stdin_connection_with_identity(&info, &session_id, identity).await?;
let iopub = create_client_iopub_connection(&info, "", &session_id).await?;
let control = create_client_control_connection(&info, &session_id).await?;
```

8. Split de shell/stdin/control; tasks lectoras → `KernelEvent`.
9. Heartbeat cada 5 s.
10. Task `child.wait()` → `Died`.
11. Loop de comandos con los halves de envío.
12. `kernel_info_request`; esperar reply con timeout 15 s; emitir `Ready`.

`Execute`:

- Crear `ExecuteRequest`.
- Asignar `msg.header.msg_id = id`.
- `allow_stdin = true` para consola.
- `silent = false`.
- `store_history` según destino.

`Interrupt`: `InterruptRequest {}` por control.

`InputReply`: `InputReply { value, .. }` por stdin.

`Shutdown`: `ShutdownRequest { restart: false }`, esperar 2 s, matar.

`Restart`: salir del loop, matar, repetir spawn/conexión, emitir `Ready`.

Si `JupyterMessage` no es `Send` para el canal:

- Fallback: serializar a `serde_json::Value` y reconstruir con `JupyterMessage::from_value`.

#### 2.2 `examples/ark_ping.rs`

Programa mínimo:

1. Spawn Ark con connection file temporal.
2. Enviar `1+1`.
3. Imprimir `stream` y `execute_reply`.
4. Salir con código 0 si aparece `2`.

**Check:**

```sh
MYSIS_ARK=/home/jcaro/mysis/ark cargo run --example ark_ping
```

Debe imprimir algo equivalente a `[1] 2`. Si falla, no seguir.

#### 2.3 Integración en Session

Campos:

```rust
kernel: Option<KernelHandle>,
kernel_state: KernelState,       // Starting | Idle | Busy | InputRequest | Dead
kernel_version: Option<String>,
pending: HashMap<String, Dest>,  // msg_id -> Console | EnvQuery
```

```rust
enum Dest {
    Console,
    EnvQuery { nonce: String, buf: String },
}
```

`Session::execute(code, dest)`:

1. Si no hay kernel: consola `kernel no disponible`.
2. Generar `id = Uuid::new_v4().to_string()`.
3. `pending.insert(id, dest)`.
4. Enviar `KernelCmd::Execute`.
5. Si es consola, eco `> code`.

`on_kernel_event`:

- `Status(Busy/Idle)` → estado; al pasar a Idle, `refresh_env()` si no hay query en vuelo.
- `StreamContent` → buscar `parent_header.msg_id`; consola o buffer de query.
- `DisplayData` / `ExecuteResult` → extraer `image/png` y `image/svg+xml`; agregar a plots; texto plano a consola.
- `ErrorOutput` → traceback a consola.
- `InputRequest` → estado `InputRequest`, prompt a consola.
- `ExecuteReply` → quitar pending; si query, finalizar parseo.
- `Died` → estado Dead, banner con ruta del log.

**Check:** `cargo check`.

---

### Bloque 3 — Consola + ANSI

#### 3.1 `core/ansi.rs`

```rust
pub fn parse_ansi(input: &str, base: Style) -> Vec<Span<'static>>;
```

Soportar:

- `0` reset, `1` bold, `2` dim, `3` italic, `4` underline, `7` reverse.
- `22/23/24/27` apagados.
- `30..37`, `39`, `40..47`, `49`.
- `90..97`, `100..107`.
- `38;5;n`, `48;5;n`.
- `38;2;r;g;b`, `48;2;r;g;b`.
- `\r` reinicia la línea actual.
- `\n` nueva línea.
- CSI/OSC desconocidos se descartan sin romper.

#### 3.2 `ConsoleState`

```rust
pub struct ConsoleState {
    pub lines: Vec<Line<'static>>,
    pub input: String,
    pub history: Vec<String>,
    pub hist_idx: Option<usize>,
    pub prompt: String,   // "> " o "+ "
    pub busy: bool,
}
```

- Cap 5.000 líneas.
- `append_stream(name, text)`: stderr en rojo; stdout normal.
- `append_error(ename, evalue, traceback)`.
- Enter: ejecutar input; guardar en history; limpiar.
- Up/Down: historial.
- `Ctrl+L`: clear.
- `Esc` en busy: `Interrupt`.

#### 3.3 Render

- Bloque `Console`.
- Salida con scroll al final.
- Última línea: prompt + input + cursor si enfocada.
- Título: `Console` o `Console · busy`.

**Check:** `cargo check`.

---

### Bloque 4 — Layout + editor + Files

#### 4.1 Modelo

```rust
pub type PaneId = u32;
pub type ViewId = u64;

pub struct Workspace {
    pub id: u32,
    pub name: String,
    pub layout: LayoutNode,
    pub focused: PaneId,
    pub panes: HashMap<PaneId, Pane>,
}

pub struct Pane {
    pub id: PaneId,
    pub views: Vec<View>,
    pub active: usize,
}

pub struct View {
    pub id: ViewId,
    pub kind: ViewKind,
}

pub enum ViewKind {
    Editor(EditorState),
    Console(ConsoleState),
    Plots(PlotsState),
    Environment(EnvState),
    Files(FilesState),
    Terminal(TerminalState),
}

pub enum LayoutNode {
    Leaf { pane: PaneId },
    Split {
        dir: SplitDir,
        ratio: u16,
        first: Box<LayoutNode>,
        second: Box<LayoutNode>,
    },
}
```

Default `main`:

- Split vertical 62/38.
- Izquierda: Editor + Files.
- Derecha arriba 55%: Environment.
- Derecha abajo 45%: Console + Plots + Terminal.

Foco inicial: editor.
Modo inicial: Normal.

#### 4.2 Render

`Session::render_for(id)`:

1. Obtener cliente y workspace activo.
2. `TestBackend` del tamaño del cliente.
3. `draw_workspace(f, area, ws, client)`.
4. Cada pane: `Block::bordered()` con tabs en el título; borde amarillo si enfocado.
5. Renderizar la view activa.
6. Cursor:
   - Editor: `area.pos_to_screen(area.cursor())`.
   - Consola: input.
   - Terminal: `parser.screen().cursor_position()`.
7. Diff de celdas contra el último buffer del cliente (ya existe).

Tabs:

```text
 Editor* │ Files
```

Activa en reverso; `*` si dirty.

#### 4.3 Editor

`core/editor.rs`:

```rust
pub struct EditorState {
    pub path: PathBuf,
    pub doc: PieceTable,
    pub area: TextAreaState,
    pub dirty: bool,
    pub base_mtime: Option<SystemTime>,
    pub base_size: u64,
}
```

Abrir:

1. Leer bytes.
2. `PieceTable::from_bytes`.
3. `area.value.set_string(&text)`.
4. `area.set_cursor(TextPosition::new(0, 0), false)`.

Interact:

1. Convertir `InputEvent` a `crossterm::event::Event`.
2. `rat_text::text_area::handle_events(&mut area, true, &event)`.
3. Comparar `area.value.string()` con `doc.to_string()`.
4. Aplicar diff mínimo con `doc.replace`.
5. Marcar dirty.

Guardar `Ctrl+S`:

1. `temp` + `fsync` + `rename`.
2. Actualizar `base_mtime`/`base_size`.
3. `dirty = false`.
4. Borrar draft.

Ejecutar:

- `Ctrl+Enter`: selección si hay; si no, línea actual.
- `.Rmd`: extraer chunk ```{r} ... ```.
- `Ctrl+Shift+Enter`: archivo entero (`.R`) o chunk (`.Rmd`).
- Enviar a consola y ejecutar.

Normal:

- `hjkl`, `0/$`, `gg/G` mueven `TextAreaState`.
- `i/a/o` entran a Interact.
- Prefijo de sesión: eliminado en el Sprint 12 (Alt+flechas/letra y `:`).

#### 4.4 Files

```rust
pub struct FilesState {
    pub cwd: PathBuf,
    pub entries: Vec<DirEntry>,
    pub selected: usize,
    pub show_hidden: bool,
}
```

- `Enter`: `.R/.Rmd/.md` → editor; otros → consola `file.info`.
- `h`/Backspace: subir.
- `r`: recargar.
- `t`: terminal en ese cwd.
- `.`: toggle ocultos.

**Check:** `cargo check`.

---

### Bloque 5 — Plots + Environment

#### 5.1 Plots

```rust
pub struct PlotStore {
    pub items: Vec<PlotItem>,
    pub active: usize,
    pub zoom: bool,
}

pub struct PlotItem {
    pub id: u64,
    pub png: Vec<u8>,
    pub svg: Option<String>,
    pub title: String,
}
```

Render v0.2: halfblocks universal.

1. `image::load_from_memory(png)`.
2. Resize a `(cols, rows * 2)`.
3. Cada celda: `▀`, fg = pixel superior, bg = inferior.
4. Cache por `(plot_id, cols, rows)`.

Teclas:

- `n/p`: navegar.
- `z`: zoom al workspace.
- `e`: exportar bytes originales a `plots/plot-N.png`.
- `d`: borrar.
- `c`: clear.

Plots siempre por halfblocks (`render_halfblocks`). Sin `ratatui-image` ni
protocolos de imagen por terminal.

#### 5.2 Environment

```rust
pub struct EnvState {
    pub rows: Vec<EnvRow>,
    pub selected: usize,
    pub loading: bool,
}

pub struct EnvRow {
    pub name: String,
    pub class: String,
    pub length: String,
    pub preview: String,
}
```

Query con nonce:

```r
local({
  cat("@@MYSIS1\t<nonce>\tenv\tv=1\n")
  for (n in ls(envir = .GlobalEnv)) {
    x <- get(n, envir = .GlobalEnv)
    cls <- paste(class(x), collapse = ",")
    len <- tryCatch(length(x), error = function(e) NA)
    prev <- tryCatch({
      out <- utils::capture.output(utils::str(x, max.level = 0, give.attr = FALSE))
      gsub("[\t\r\n]", " ", paste(utils::head(out, 1), collapse = " "))
    }, error = function(e) "")
    cat("@@OBJ\t", n, "\t", cls, "\t", len, "\t", prev, "\n", sep = "")
  }
  cat("@@MYSIS-END\t<nonce>\tenv\tOK\n")
})
```

- `silent=false`, `store_history=false`, `allow_stdin=false`.
- El router no muestra la query en consola.
- Tabla: nombre, clase, length, preview.
- `j/k`, `g/G`.
- `Enter`: consola `str(nombre)`.
- `r`: refresh.
- `d`: `rm(nombre)` con confirmación simple en status.

**Check:** `cargo check`.

---

### Bloque 6 — Terminal PTY

#### 6.1 `core/pty.rs`

```rust
pub struct PtyHandle {
    pub parser: tui_term::vt100::Parser,
    pub writer: Box<dyn Write + Send>,
    pub master: Box<dyn MasterPty + Send>,
    pub child: Box<dyn Child + Send + Sync>,
}
```

Spawn:

```rust
let pty = native_pty_system();
let pair = pty.openpty(PtySize {
    rows,
    cols,
    pixel_width: 0,
    pixel_height: 0,
})?;
let mut cmd = CommandBuilder::new(shell); // $SHELL o dash
cmd.cwd(cwd);
cmd.env("TERM", "xterm-256color");
let child = pair.slave.spawn_command(cmd)?;
drop(pair.slave);
let reader = pair.master.try_clone_reader()?;
let writer = pair.master.take_writer()?;
```

- Reader thread → `PtyEvent::Data(view_id, bytes)`.
- `Session::on_pty_event`: `parser.process(&bytes)`.
- Render: `tui_term::widget::PseudoTerminal::new(parser.screen())`.
- Input: encoder propio.
- Resize: `parser.set_size(rows, cols)` + `master.resize`.
- Scrollback: 5.000 líneas; `set_scrollback` en Normal.
- En Terminal Interact las Alt+letras van al PTY (readline); los paneles se mueven con Alt+flechas, que además devuelven el modo a Normal.
- `Esc` en Terminal va al PTY; se sale de Interact con Alt+flechas o cambiando de vista con Alt+Supr. Luego `:` abre la consola de comandos.

#### 6.2 `core/input_encode.rs`

```rust
pub fn encode_key(code: KeyCode, mods: Mods) -> Vec<u8>;
```

Soportar:

- UTF-8.
- `\r`, backspace `0x7f`, tab, Esc.
- Ctrl+letras → `0x01..0x1a`.
- Ctrl+C/D/Z.
- Flechas `CSI`/`SS3`.
- Home/End/Del/Ins/PgUp/PgDn.
- F1–F12.
- Paste raw.

**Check:** `cargo check`.

---

### Bloque 7 — Persistencia + autosave + CLI

#### 7.1 `session.toml`

```toml
version = 1
cwd = "/home/jcaro/proyecto"
active_workspace = 1
next_workspace = 2

[[workspaces]]
id = 1
name = "main"
focused_pane = 1

[workspaces.layout]
type = "split"
dir = "vertical"
ratio = 62
[workspaces.layout.first]
type = "leaf"
pane = 1
[workspaces.layout.second]
type = "split"
dir = "horizontal"
ratio = 55
[workspaces.layout.second.first]
type = "leaf"
pane = 2
[workspaces.layout.second.second]
type = "leaf"
pane = 3

[[workspaces.panes]]
id = 1
active = 0
[[workspaces.panes.views]]
kind = "editor"
path = "script.R"
[[workspaces.panes.views]]
kind = "files"

[[workspaces.panes]]
id = 2
active = 0
[[workspaces.panes.views]]
kind = "environment"

[[workspaces.panes]]
id = 3
active = 0
[[workspaces.panes.views]]
kind = "console"
[[workspaces.panes.views]]
kind = "plots"
[[workspaces.panes.views]]
kind = "terminal"
```

Guardar atómico: temp + fsync + rename.
Timer cada 1 s si `dirty_layout`.

Restaurar:

- Reabrir editores por ruta; si falta, warning y no crear.
- Recrear terminal con shell nuevo en el cwd guardado.
- Console/Plots/Environment/Files singletons.
- No restaurar cursor/scroll en v0.2.

#### 7.2 Autosave

`drafts/<sha256(path)>.json`:

```json
{
  "path": "/home/jcaro/proyecto/script.R",
  "base_mtime_ns": 123,
  "base_size": 456,
  "text": "..."
}
```

- Debounce 2 s tras editar.
- Cada 30 s.
- Al detach.
- Al abrir: si `mtime`/`size` coinciden, cargar draft y marcar dirty.
- Si no coinciden, ignorar y dejar el archivo real.
- Borrar al guardar o cerrar limpio.

#### 7.3 CLI

- `mysis attach [DIR] [-w WS] [--file FILE]`
- `mysis launch [DIR] [-w WS] [--preset P] [--title T] [--terminal CMD] [--file FILE]`
- `mysis ls [--json]` muestra kernel, plots, env.
- `mysis kill [DIR] [--force]`.
- `mysis help`, `--version`.
- Interno: `mysis --server`.

`--file` envía `Request::OpenFile` después del `Welcome`.

**Check:** `cargo check`.

---

### Bloque 8 — Tests + smoke

#### 8.1 Unitarios

- ANSI: reset, bold, 256, truecolor, `\r`.
- `session_file`: roundtrip TOML.
- Layout: splits, ratios, foco, pane mínimo.
- Env parser: `@@OBJ`.
- Plot halfblocks: 2x2 → una celda.
- Editor diff: texto viejo/nuevo → piece table correcto.
- Input encode: Ctrl+C, flechas, UTF-8.
- Protocolo v2 roundtrip.

#### 8.2 E2E Ark

```sh
MYSIS_IT=1 MYSIS_ARK=/home/jcaro/mysis/ark cargo test --test ark -- --nocapture
```

Casos:

1. `1+1` → frame contiene `2`; `SessionInfo.busy == false`.
2. `x <- 42` → `env_rows > 0` y `x` visible.
3. `plot(1:10)` → `plots >= 1`.
4. `Sys.sleep(30)` + `Request::Interrupt` → vuelve a Idle.
5. `Request::RestartKernel` → nuevo `Ready`, `1+1` sigue funcionando.

#### 8.3 E2E terminal

```sh
cargo test --test pty
```

- `OpenTerminal`, input `echo HOLA\n`, frame contiene `HOLA`.
- Resize no rompe.

#### 8.4 E2E editor

```sh
cargo test --test editor
```

- `OpenFile` de archivo temporal.
- `i`, escribir, `Ctrl+S`, disco actualizado.
- Reabrir y ver contenido.

#### 8.5 Smoke en PTY

`scripts/smoke.sh` ya no depende de tmux: lanza `cargo test --test smoke`, que
abre una PTY propia (`portable-pty`), ejecuta el binario real de `mysis`,
escribe secuencias de teclas crudas y verifica la pantalla con `vt100`.

Cubre: consola `:`, workspaces, Alt+letra, chord Alt+Supr+flecha, cheatsheet
`:keys` y la Terminal embebida. La integración con Ark vive en `tests/ark.rs`.

**Check:** `sh scripts/smoke.sh` termina 0.

---

## 6. Protocolo v2 — resumen

```rust
pub const PROTO_VERSION: u32 = 2;

pub struct Caps {
    pub images: bool,
    pub cell_px: (u16, u16),
    pub protocol: String,
}

pub enum Request {
    Hello { proto_version, width, height, term, caps },
    Input(InputEvent),
    Resize { width, height },
    SelectWorkspace { ws },
    EnsureWorkspace { name, preset },
    Run { code },
    Interrupt,
    RestartKernel,
    OpenFile { path },
    SaveFile,
    OpenTerminal,
    QueryEnv,
    Detach,
    Kill { force },
    List,
}

pub enum Response {
    Welcome { proto_version, session, workspaces, active_workspace },
    Patch(FramePatch),
    WorkspaceSelected { workspace, created },
    SessionInfo(SessionInfo),
    Image { plot_id, png, x, y, width, height },
    Error(String),
    Bye,
}
```

Mantener framing actual: `u32 LE` + postcard.
JSONL solo con `--trace-jsonl`.

---

## 7. Persistencia — estructura en disco

```text
~/.local/mysis/
  run/<sha256(pwd)>.sock
  sessions/<sha256(pwd)>/
    session.toml
    kernel.json
    drafts/<sha256(path)>.json
    index/                 # v0.3
    logs/ark.log
    plots/plot-N.png
```

Nada dentro del proyecto (`.mysis/` prohibido).

---

## 8. Orden de ejecución

| # | Bloque | Check |
|---|---|---|
| 0 | Preflight Ark/R | `cargo test` |
| 1 | Cargo + protocolo v2 | `cargo check` |
| 2 | Kernel + `ark_ping` | `cargo run --example ark_ping` |
| 3 | Session + consola + ANSI | `cargo check` |
| 4 | Layout + editor + Files | `cargo check` |
| 5 | Plots + Environment | `cargo check` |
| 6 | PTY + terminal | `cargo check` |
| 7 | Persistencia + autosave + CLI | `cargo check` |
| 8 | Tests + smoke + fixes | todo verde |

Regla: no testear cada bloque; solo `cargo check`. Tests completos al final, como pediste.

---

## 9. Fallbacks

| Si falla | Fallback |
|---|---|
| `jupyter-zmq-client` no compila con Ark | Usar `zeromq` + `jupyter-protocol` y `RawMessage` del crate como referencia |
| Ark no responde `kernel_info` | Probar `--session-mode console`; revisar `logs/ark.log`; timeout 15 s con error claro |
| `rat-text` pelea con `Frame`/piece table | `TextAreaState` canónico; piece table solo para guardar/cargar; recortar motions |
| Plots halfblocks lentos | Cache por tamaño; render solo plot activo; placeholder + export |
| PTY/tui-term conflicto de versiones | Usar `tui_term::vt100`; último recurso: PTY a texto plano en consola |
| Persistencia compleja | Guardar solo nombres de workspace y rutas de editores; terminal se recrea |
| Se propone imagen nativa por terminal | Descartado: Mysis es standalone; halfblocks siempre |

---

## 10. Riesgos

| # | Riesgo | Mitigación |
|---|---|---|
| R1 | Ark tarda en arrancar o no responde | Timeout 15 s, log visible, `ark_ping` antes de UI |
| R2 | `rat-text` no sincroniza bien con piece table | Diff mínimo + tests de edición; fallback a `TextAreaState` canónico |
| R3 | PTY reader bloquea el server | Reader thread + canal de eventos, nunca lock del server en el reader |
| R4 | Plots grandes congelan render | Cache + resize único + halfblocks |
| R5 | Multi-cliente con tamaños distintos | Layout por cliente; PTY al tamaño del cliente activo; documentar límite |
| R6 | Pérdida de drafts | Escritura atómica + timer + detach |
| R7 | Restart de Ark deja mensajes viejos | `epoch` por kernel + limpiar `pending` |
| R8 | Protocolo v2 rompe clientes viejos | `proto_version` en handshake; auto-spawn usa el mismo binario |

---

## 11. v0.3 — plan de ejecución

### 11.0 Objetivo y principio

v0.3 convierte v0.2 en un IDE usable sin romper lo que ya anda. Reglas heredadas: sin HTML/Shiny; Rmd se renderiza a Markdown; terminal `vt100`+`tui-term`; sin modo headless; protocolo postcard. Los tests se corren al final de cada sprint, no por bloque.

**Estado (2026-12-21).** Sprints 0–11 aplicados y verificados: History, Help (con fallback `help.search`), Packages (consulta, `library()`/`detach()`, instalar de CRAN con `pak`/`install.packages`), LSP de Ark (diagnostics, hover, completion, `gd`), panel de Diagnostics, búsqueda `Ctrl+F`, DataViewer (clase, orden), Viewer Markdown/Rmd (placeholder de imágenes, Enter corre chunk), `browser()` con ayuda de comandos, multi-view con buffer compartido, graveyard, selección y operaciones de Visual (`y/d/p/c`, `ip`/`iw`), cursor/scroll persistido y drafts al cerrar, DAP de Ark (breakpoints con gutter, panel Debug, step/continue) y jobs en background con su vista. Los Sprints 12–14 están aplicados. El prefijo `Ctrl+B` fue reemplazado por el mapa de §11.10; donde §11.1–§11.5 todavía lo mencione, vale el mapa nuevo.

El trabajo se divide en cinco frentes de costo muy distinto:

| Frente | Qué es | Costo | Depende de |
|---|---|---|---|
| A | Vistas nuevas (History, Help, Packages + CRAN, Viewer, DataViewer) | Bajo–medio | nada |
| B | LSP de Ark | Alto (el mayor valor) | spike de 30 min |
| C | Editor: búsqueda, multi-view, persistencia | Medio | nada |
| D | Debugger `browser()` | Medio | spike corto |
| E | Jobs (Sprint 11), chunk index (post-v1) | Bajo | nada |

### 11.1 Bloque A — vistas nuevas

Todas reusan el patrón ya probado de Environment: variante en `ViewKind`/`SavedView` (`views/mod.rs`, `session.rs`), tecla en el handler de foco, `render`, y datos vía snippet R que escribe a archivo temporal en `session_dir` (Ark desordena iopub respecto del `execute_reply`; el archivo está completo al responder). No requieren tocar el protocolo salvo que se expongan por CLI.

**A1. History** (`views/history.rs`) — aplicado
- Datos: `ConsoleState.history`, persistido en `session.toml` como `history: Vec<String>` (límite 500, como R).
- Render: lista numerada; Enter reinserta la entrada en el input de consola y enfoca consola; `d` borra una entrada; `j/k/g/G`.
- Tecla: `Ctrl+B h`.

**A2. Help** (`views/help.rs`) — aplicado
- Datos: `utils::help(topic)` → `tools::Rd2txt(utils:::.getHelpFile(h))` escrito a archivo.
- `F1` sobre la palabra bajo el cursor del editor o de la consola; también comando `?topic` en consola; `Ctrl+B ?`.
- Render: texto con scroll (`j/k`/PgUp/PgDn, `g/G`), título = topic; `r` repite la consulta.
- Si el tema no existe se cae a `help.search(topic)` y se listan coincidencias (Package/Topic/Title).

**A3. Packages** (`views/packages.rs`) — aplicado
- Datos: `installed.packages()` + `search()` a TSV; `j/k/g/G` navegan; Enter hace `library(pkg)` / `detach("package:pkg", unload=TRUE)`; `r` refresca.
- **Instalar desde CRAN (`i`)** — aplicado:
  - Input al pie de la vista; acepta `dplyr` o `dplyr, ggplot2`; validar `^[A-Za-z][A-Za-z0-9.]*$` por paquete.
  - Snippet R: si `requireNamespace("pak", quietly = TRUE)` → `pak::pkg_install(pkgs)`; si no → `utils::install.packages(pkgs, dependencies = NA, quiet = TRUE)` con `repos` de `getOption("repos")` y fallback `https://cloud.r-project.org` si es `@CRAN@` o está vacío; `Ncpus` = `parallel::detectCores()`.
  - Marcador `ok|fail` en `session_dir` al terminar; `Dest::Install { path, started }` que en `execute_reply` lee el marcador, actualiza estado y refresca Packages. Stale de 1 h; `allow_stdin = false` para no colgarse si R pregunta.
  - Timeouts por consulta (`QueryKind::timeout`): Env 5 s, Help 15 s, DataViewer 30 s, Packages 60 s (`installed.packages()` puede tardar). Sin eso, Packages se descartaba por el timeout viejo de 5 s.
  - Filas ordenadas por nombre.
  - Salida real a consola; `Ctrl+B k` interrumpe; estados `instalando…` / `instalado` / `falló: …` / `interrumpido`.
  - Arreglar de paso la fuga de `Dest::Console` en `pending` (hoy nunca se remueve en `execute_reply`).
- Fuera de v1: `update.packages`, remover paquetes y catálogo/búsqueda CRAN (`available.packages()` es pesado).

**A4. Viewer Rmd→MD** (`views/viewer.rs`, `core/markdown.rs`) — aplicado
- Parser Markdown propio mínimo: encabezados, párrafos, listas, bloques de código, inline (`**bold**`, `*italic*`, `` `code` ``, links), citas, tablas y reglas; sin HTML.
- Render a `Line<'_>` con estilos de `ratatui`; `Ctrl+B v` renderiza el editor enfocado; scroll `j/k`/PgUp/PgDn/`g/G`.
- Conversión Rmd→MD: parser mínimo de chunks ```` ```{r} ```` e inline `` `r expr` `` (decisión 2); los chunks se muestran como código, no se ejecutan.
- `![alt](ruta)` se dibuja como caja con alt+ruta (nunca gráficos de terminal). `n/N` recorre los chunks y `Enter` corre el chunk actual en la consola.

**A5. DataViewer** (`views/dataviewer.rs`) — aplicado
- Paginado (100 filas); snippet `write.table(utils::head(x, n), sep="\t")` a archivo; cabecera con nombre, modo, página, filas y dimensiones.
- Teclas: en Environment `v` (data), `m` (describe), `f` (frequency); en la vista `1/2/3` cambia modo, `n/p` página, `h/l` scroll, `g/G`.
- Sólo lectura en v1 (decisión 4). La cabecera muestra la clase del objeto; `s` rota la columna de orden y `S` invierte.

### 11.2 Bloque B — LSP

**B1. Spike** — resuelto
- Ark 0.1.252 abre el LSP con el comm `lsp` y `{"ip_address": "127.0.0.1"}` (versiones nuevas usan `client_address`); responde `server_started` con el puerto por iopub y el handshake JSON-RPC funciona. No hace falta el fallback `languageserver`.

**B2. Cliente LSP** (`core/lsp.rs`) — aplicado
- Framing `Content-Length` propio, sin `lsp-types`; lector en hilo aparte que manda `LspEvent` por canal; el `Session` no se bloquea.
- Ciclo de vida: se abre el comm al recibir `Ready`, se conecta al puerto y se cierra en shutdown/restart.
- Se responden los requests del server (`workspace/configuration`, `workspace/applyEdit`, resto `null`): si quedan sin reply, Ark se bloquea.

**B3. Features** — v1 aplicado
1. **Diagnostics**: subrayado por severidad en el editor + contador en status bar y `SessionInfo.diagnostics`.
2. **Hover**: panel con `K` en modo Normal; Esc cierra.
3. **Completion**: popup con `F2`, navegable, Tab/Enter acepta, Esc cierra.

`gd` va a la definición y `Ctrl+B e` abre el panel de Diagnostics (navegable, Enter salta a la posición). Después: signature help y rename.

**B4. Integración en Session/editor** — aplicado
- `didOpen`/`didChange`/`didSave`/`didClose` desde el editor; ruteo por vista enfocada; sin bloquear el render.
- Al hacer C2, el `didOpen`/`didChange` pasa a ser por buffer (una versión por archivo), no por vista.

### 11.3 Bloque C — editor

**C1. Búsqueda** (`Ctrl+F`) — aplicado
- Incremental, literal y regex opcional (`Alt+r`), resaltado, siguiente/anterior (`Enter`/`Shift+Enter`), Esc cierra; columnas en chars (UTF-8). Reemplazo queda para después.

**C2. Multi-view del mismo buffer** — aplicado (Sprint 7)
- Decisión: buffer compartido por path + **sync lazy**.
- `SharedDoc` (texto, `version`, dirty) compartido en `Session.buffers: HashMap<PathBuf, Rc<RefCell<SharedDoc>>>`; cada vista conserva su `TextAreaState` (cursor/scroll/undo) y su `PieceTable`.
- Al editar se actualiza el buffer y sube `version`; al enfocar otra vista del mismo buffer se sincroniza su `TextAreaState` con `set_text` sólo si cambió la versión, preservando cursor/scroll (clamp).
- Guardar/correr/autosave/draft leen del buffer; LSP `didOpen` una vez por buffer y `didClose` al cerrar la última vista.
- Trade-off aceptado: el undo de la vista sincronizada se resetea; undo por buffer queda para otra iteración.

**C3. Persistencia de cursor/scroll y graveyard** — aplicado
- Cursor/scroll por archivo persistidos en `session.toml` (`cursors: Vec<SavedCursor>`): aplicado.
- Drafts al cerrar un editor sucio: aplicado (se restauran al reabrir si el archivo no cambió).
- Graveyard con UI (`Ctrl+B g`): lista drafts (path, líneas, bytes), Enter reabre y `x` descarta; `r` recarga.

**C4. Selección por palabra/línea/bloque** — aplicado
- Sin vim-mode (decisión 3). Aplicado: `w` palabra, `V` línea, `A` todo, movimiento en Visual y Esc.
- En Visual: `ip`/`iw` seleccionan párrafo/palabra; `y` copia, `d`/`x` borra, `p` pega, `c` cambia (portapapeles interno). `p` también pega en Normal. OSC52 quedó fuera (opcional).
- `text objects` vim (`ciw`, `di(`) quedan fuera de v0.3 salvo que se pida vim-mode.

### 11.4 Bloque D — debugger

**D1. `browser()`** — aplicado
- El prompt de debug (`Browse[n]>`) llega por `stdin`, se muestra en la consola y se responde con el `InputReply` existente; la línea de estado recuerda `n/s/c/Q` o una expresión R. E2E entra con `browser()` y sale con `c`.

**D2. DAP** — aplicado (Sprint 11)
- Ark registra el server comm `ark_dap`; se abre como el LSP (`CommOpen` con `{"ip_address":"127.0.0.1"}`) y responde `server_started` con el puerto TCP.
- `src/core/dap.rs`: cliente TCP con framing `Content-Length` y lector en hilo (`DapEvent::{Response, Event, Closed}`); initialize/attach/setBreakpoints/continue/next/stepIn/stepOut/stackTrace/scopes/variables/evaluate/disconnect.
- `kernel.rs`: `KernelEvent::LspStarted { port }` pasa a `ServerStarted { comm_id, port }`; el `comm_id` (`mysis-lsp-*` / `mysis-dap-*`) distingue LSP de DAP.
- Breakpoints: `b` en modo Normal togglea la línea, punto en el gutter y `setBreakpoints` del archivo; se persisten por archivo en `session.toml`.
- Al parar: `stopped` → `stackTrace` → abre el archivo en la línea y muestra el panel **Debug** (frames + variables del frame superior).
- Panel Debug: `j/k` frames, `Enter` abre la ubicación, `n` next, `s` step in, `o` step out, `c` continue, `Q` stop.
- Ark manda `execute`/`restart` por el comm; se responden por el stdin existente (con cola si el `InputRequest` todavía no llegó), reusando el flujo de `browser()`/`InputReply`.
- E2E con Ark: archivo con función, breakpoint, `source()`, verificar `stopped`, `c` y vuelta a idle. Pasa de forma estable.

Notas de implementación:
- Breakpoint: `b` en Normal (o `:bp` más adelante); gutter de 2 columnas con `●` y `▶` en la línea actual. Se persisten en `session.toml` (`breakpoints`).
- El stop de DAP **no** usa stdin: el comando `execute` que manda Ark por el comm se ejecuta como `execute_request` en la consola (`> c`). Esto sólo funciona en `--session-mode console`, así que **Ark ahora arranca en modo `console`** (antes `notebook`); el prompt de `browser()` se responde igual desde la consola y el E2E se adaptó.

### 11.5 Bloque E — jobs (Sprint 11) y chunk index (post-v1)

Sin integración con Kitty/Ghostty ni protocolos de imagen por terminal: Mysis es
standalone y los plots van siempre por halfblocks. No se agrega
`ratatui-image` ni se cambia `FramePatch` para gráficos.

**E1. Jobs** — aplicado (Sprint 11)
- Proceso R aparte: `Rscript --vanilla <script>` (binario configurable con `MYSIS_RSCRIPT`), cwd de la sesión, stdout/stderr por hilos lectores y canal que el server drena en `pump()`.
- Tope de 2000 líneas por job, ANSI limpiado, `kill` y estados `running / exit(0) / exit(n) / killed`.
- Vista **Jobs**: lista arriba y salida del job seleccionado abajo; `j/k`, `Enter`, `r` relanzar, `x` detener, `c` limpiar terminados, rueda. Accesible con `Alt+j` o `:jobs`.
- Lanzar: `J` sobre un `.R`/`.Rmd` en Files o `:job [archivo]`.
- Sobreviven al detach; se matan al apagar el server; no se persisten en `session.toml`.
- Tests: máquina de estados (arranque, líneas, tope, kill, exit) y render; E2E con R (`MYSIS_IT=1`) con un script que imprime y sale 0.

**E2. Chunk index >100 MiB y sidecar** — post-v1; sólo si aparece un archivo real de ese tamaño.

### 11.6 Decisiones

| # | Decisión | Resolución |
|---|---|---|
| 1 | LSP: `positron.lsp` primario; fallback `languageserver` | Resuelto: el comm `lsp` de Ark funciona; no se usa `languageserver` |
| 2 | Rmd→MD: `knitr` o parser mínimo | Resuelto: parser mínimo; chunks se muestran como código, no se ejecutan |
| 3 | Text objects: vim-mode o selección normal | Resuelto: pseudo-vim alineado en el Sprint 13 (`w/b/e`, `I/A/o/O`, `dd/yy`, `ciw`, `/`, `n/N`); sin counts ni macros |
| 4 | DataViewer: sólo lectura | Resuelto: sólo lectura |
| 5 | Instalar desde CRAN | Resuelto: vista Packages con `i`; `pak` si está instalado, si no `install.packages` |
| 6 | Multi-view del mismo buffer | Resuelto: buffer compartido por path + sync lazy al enfocar |
| 7 | Prefijo de sesión `Ctrl+B` | Resuelto (Sprint 12): Alt+flechas paneles, Alt+letra vistas, Alt+Supr+flechas tabs y `:` para el resto |
| 8 | Paleta de acciones | Resuelto: consola `:` estilo vim con historial, Tab y sugerencias; sin overlay flotante |
| 9 | Ratón | Resuelto: apagado por defecto; `:mouse on` habilita capture (protocolo v3) |
| 10 | Debugger | Resuelto: DAP de Ark (`ark_dap`) con breakpoints y panel Debug; `browser()` queda como fallback |
| 11 | Jobs | Resuelto: `Rscript` en proceso aparte con salida en la vista Jobs |
| 12 | Modo de sesión de Ark | Resuelto: `console` (no `notebook`); el prompt de browser y los comandos DAP se atienden por la consola |

### 11.7 Orden de ejecución

1. **Sprint 0 (hecho):** History + Help + Packages (consulta); spike LSP.
2. **Sprint 1 (hecho):** LSP v1 — diagnostics, hover, completion.
3. **Sprint 2 (hecho):** búsqueda en editor.
4. **Sprint 3 (hecho):** DataViewer + Viewer.
5. **Sprint 4 (hecho):** cursor/scroll persistido y drafts.
6. **Sprint 5 (hecho):** `browser()` con ayuda en la barra de estado.
7. **Sprint 6 (hecho):** instalar desde CRAN en Packages; timeouts por consulta.
8. **Sprint 7 (hecho):** C2 buffer compartido + sync lazy.
9. **Sprint 8 (hecho):** graveyard con UI + operaciones de Visual (bloque, `y/d/p`).
10. **Sprint 9 (hecho):** LSP `gd` + panel de diagnósticos.
11. **Sprint 10 (hecho):** extras de Viewer (placeholder de imágenes, `Enter` corre chunk), Help fallback `help.search`, clase/orden en DataViewer, ayuda CLI y E2E (búsqueda, Viewer, Help con Ark).
12. **Sprint 11 (hecho):** DAP (`ark_dap`, breakpoints, panel Debug) + jobs (`Rscript` en background).
13. **Sprint 12 (hecho):** consola `:` y fin del prefijo; Alt+flechas/letra/Supr, `:ws`, `:detach`, `:mouse` con `Response::SetMouse`; `mysis help`, `scripts/smoke.sh` en PTY y tests actualizados.
14. **Sprint 13 (hecho):** pseudo-vim alineado (`w/b/e`, `I/A/o/O`, `dd/yy/cc`/`dw`/`diw`/`ciw`, `/`, `n/N`, `Ctrl+R`); breakpoint pasa a `F9` y seleccionar todo a `Ctrl+A`.
15. **Sprint 14 (hecho):** ratón apagado por defecto, `:mouse on` con `Response::SetMouse`, click/rueda/arrastre/doble click en editor y rueda en vistas, protocolo v3 con `InputEvent::Mouse`.

### 11.8 Verificación al final de v0.3

- `cargo check --all-targets` sin warnings.
- Unitarios nuevos: markdown, parsers de Help/Packages/DataViewer, búsqueda, selección, framing LSP, validación de nombres de paquetes y snippet de instalación.
- E2E por protocolo: búsqueda y Viewer agregados; History/Packages tienen tests internos y Packages E2E con Ark; Help E2E con Ark.
- E2E con Ark (`MYSIS_IT=1`): LSP diagnostics/hover/completion; DataViewer; `browser()`; DAP (breakpoint → stopped → continue); instalación offline con un `.tar.gz` local si se agrega el caso.
- E2E de jobs (`MYSIS_IT=1`, `tests/jobs.rs`): `Rscript` real, salida capturada y código de salida.
- Unitarios nuevos (Sprint 11): framing DAP contra un server TCP falso, parseo de frames/scopes/variables/stopped, máquina de estados de jobs, breakpoints y comandos de debug en la sesión.
- Smoke en PTY (`tests/smoke.rs`, sin tmux): consola `:`, workspaces, Alt+letra, chord Alt+Supr, `:keys`, Terminal embebida y ratón (`:mouse on` + click).
- Suite completa (`cargo test`, `--test ark`, `--test pty`, `--test editor`) y `scripts/smoke.sh` verdes.
- Sin commits hasta que el usuario lo pida.

### 11.9 Riesgos v0.3

| # | Riesgo | Mitigación |
|---|---|---|
| R9 | Ark 0.1.252 no expone `positron.lsp` o pide pairing | Resuelto: comm `lsp` + `server_started` funcionan; fallback `languageserver` descartado |
| R10 | Comm LSP compite con iopub del kernel | Hilo lector propio y canal separado; nunca bloquear el `Session` |
| R11 | `lsp-types` agrega dep pesada | JSON manual; el framing es lo único obligatorio |
| R12 | Comportamiento de `browser()` cambia entre versiones de Ark | Spike D1 con Ark local antes de diseñar el panel |
| R13 | Refactor multi-view rompe autosave/drafts | Hacerlo al final del editor, con tests de editor como red |
| R14 | Pedido de imágenes nativas por terminal | Descartado: Mysis es standalone; halfblocks siempre, sin tocar `FramePatch` |
| R15 | `install.packages`/`pak` con red lenta o prompts | `allow_stdin = false`, marcador de fin, `Ctrl+B k`, stale de 1 h |
| R16 | Sync lazy resetea el undo de la vista sincronizada | Aceptado; undo por buffer queda para otra iteración |
| R17 | `Dest::Console` deja entradas en `pending` | Limpiar en `execute_reply` antes de agregar `Dest::Install` |
| R18 | El E2E de DAP con Ark es frágil (timing de `stopped`) | Resuelto: el test espera la respuesta de `setBreakpoints` antes de `source()`; estable en modo `console` |
| R19 | `Rscript` de jobs no está en PATH o tarda en arrancar | `MYSIS_RSCRIPT` configurable; error legible en la vista Jobs; kill al apagar el server |
| R20 | Ark en modo `notebook` bloquea los comandos de debug (el shell queda ocupado en el browser) | Resuelto cambiando a `--session-mode console` |
| R21 | `Alt+letra` choca con AltGr en teclados ES | Se intercepta sólo `alt && !ctrl`; AltGr manda `ctrl+alt` y pasa de largo |
| R22 | `Alt+Supr+flechas` no llega en algunas terminales | `:` es el fallback universal; la tecla se documenta como atajo opcional |

### 11.10 Teclado y consola `:` (Sprints 12–14)

**Decisión: se elimina el prefijo `Ctrl+B`.** Todo lo que colgaba de él pasa a `:`
(comandos), Alt+letra (vistas), Alt+flechas (paneles) y Alt+Supr+flechas (tabs).
Ventaja: deja de chocar con tmux/screen y no depende de combos que la terminal no entrega.

**Global (sin prefijo)**

| Tecla | Acción |
|---|---|
| `F5` / `Ctrl+Enter` | correr línea o selección |
| `F6` / `Ctrl+Shift+Enter` | correr archivo o chunk |
| `Ctrl+S` | guardar |
| `Ctrl+F` o `/` (Normal) | buscar |
| `F1` / `F2` | ayuda R del símbolo / completion |
| `Ctrl+L` | limpiar consola |
| `Ctrl+C` | interrumpir si el kernel está ocupado; si no, limpiar el input |
| `:` | consola de comandos (en Normal) |
| `Esc` | cerrar popup / cancelar |
| `Alt+←↑→↓` | foco entre paneles |
| `Alt+Supr+←/→` | vista anterior/siguiente dentro del panel |
| `Alt+Supr+↑/↓` | primera/última vista del panel |
| `Alt+e f o h p v g d j b t H` | Environment, Files, Plots, History, Packages, Viewer, Graveyard, Diagnostics, Jobs, Debug, Terminal, Help |

`Alt+letra` se intercepta sólo con `alt && !ctrl` (AltGr manda `ctrl+alt`). Excepción:
con foco en **Terminal**, Alt+letra va al PTY (readline usa `Alt+b/f/d`); para cambiar
de vista ahí se usa `:` o Alt+Supr.

**Editor Normal (pseudo-vim alineado, Sprint 13)**

- Moverse: `h/j/k/l`, `w/b/e`, `0/$`, `gg/G`.
- Insertar: `i/a/I/A/o/O`.
- Visual: `v/V` + motions, `y/d/c/p/P`, `u`/`Ctrl+R`.
- `b` breakpoint, `K` hover, `gd`, `F2`, `:` y `/`; `n/N` repiten búsqueda.
- Sin counts, marks ni macros.

**Vistas (unificado)**

`j/k`, `g/G`, `Ctrl+D/U`, `Enter` (acción principal), `r` refrescar, `d` borrar/descartar,
`x` detener (Jobs), `c` limpiar (Plots/Consola), `q` cerrar vista, `/` filtrar (después).
`s/S` sólo en DataViewer (ordenar). **Debug**: `j/k` frames, `Enter` abrir, `n/s/o/c/Q`.

**Comandos `:`**

| Área | Comandos |
|---|---|
| Archivo | `:w` `:wa` `:q` `:q!` `:qa` `:qa!` `:wq` `:e <ruta>` |
| Layout | `:sp` `:vsp` `:only` |
| Kernel | `:restart` `:interrupt` `:clear` |
| Workspaces | `:ws <n>` `:ws next` `:ws prev` `:ws new` `:ws close` `:ls` |
| Vistas | `:env` `:files` `:plots` `:term` `:console` `:history` `:help <tema>` `:packages` `:install <pkg>` `:viewer` `:graveyard` `:diag` `:jobs` `:debug` |
| Jobs | `:job [archivo]` `:stopjob` |
| Debug | `:bp` `:bl` `:continue` `:next` `:stepin` `:stepout` `:stop` `:browser` |
| Sesión | `:detach` `:keys` `:mouse on/off` |

La consola `:` reemplaza la barra de estado mientras está abierta: historial `↑/↓`,
Tab para completar y sugerencia en gris; `Esc` cancela. `:mouse on/off` manda
`Response::SetMouse(bool)` al cliente, que activa la captura del TTY; con el ratón
capturado el cliente envía `InputEvent::Mouse` (protocolo v3) con click, rueda,
arrastre y doble click. El ratón arranca **apagado**.

### 11.11 Modo ventana `--window` (aplicado)

**Objetivo.** Que Mysis sea una app con ventana propia, sin depender de un
terminal externo, manteniendo la TUI intacta.

- `mysis` sigue siendo la TUI normal en el terminal actual.
- `mysis --window [DIR]` abre una ventana (`eframe`/`egui`) con un emulador de
  terminal embebido: PTY (`portable-pty`) + parser (`vt100`) + render de celdas.
  Dentro del PTY corre el mismo binario `mysis` (TUI) contra el daemon de `DIR`.
- Una ventana por proceso; varias ventanas = varios clientes de la misma
  sesión, cada una con su workspace activo. La gestión de workspaces es dentro
  de la ventana con `:ws`, `:ls`, etc. (sin flags de lanzamiento).
- Teclado, paste, ratón SGR y resize de la ventana se traducen a bytes del PTY.
- Al cerrar la ventana se mata el PTY hijo; la sesión queda viva para reattach.
- `:q!`/`:qa!` cierran la TUI y con ella la ventana.
- En modo ventana `:ws new` abre una **ventana nueva** para el workspace creado
  (el host marca `MYSIS_WINDOW=1` y la ventana nueva arranca con `-w <id>` vía
  `MYSIS_START_WS`); en TUI normal sigue cambiando de workspace en la misma
  terminal. `:ws <n>` cambia qué workspace muestra una ventana.
- `src/window/{mod,term,app}.rs`; `TerminalHost` es testeable sin GUI
  (`tests/window.rs`).

**Layout default.** Ahora imita a RStudio clásico con 4 panes: Source
arriba-izquierda, Console/Terminal abajo-izquierda, Environment/History
arriba-derecha y Files/Plots/Packages/Help abajo-derecha. Sigue siendo
configurable con `:sp`/`:vsp`/`:only` y persistente por workspace.

**Salida.** `:q!`, `:qa` y `:qa!` hacen detach (salir de la app) como en vim.

---

## 12. Checklist final

- [ ] `cargo check` en bloques 1–7.
- [ ] `examples/ark_ping` imprime `2`.
- [ ] `cargo test` verde.
- [ ] `MYSIS_IT=1 MYSIS_ARK=... cargo test --test ark` verde.
- [ ] `cargo test --test pty` verde.
- [ ] `cargo test --test editor` verde.
- [ ] `scripts/smoke.sh` verde.
- [ ] `mysis ls --json` muestra `kernel`, `plots`, `env_rows`, `diagnostics`.
- [ ] Detach/reattach restaura layout y archivos.
- [ ] Dos clientes comparten Ark y consola.
- [x] Packages instala desde CRAN (`pak` o `install.packages`) y refresca (unitarios + E2E de listado; instalación real manual).
- [x] El mismo archivo abierto en dos panes/workspaces comparte texto (C2).
- [x] E2E de búsqueda y Viewer; Help y Packages con Ark.
- [ ] `mysis kill --force` apaga Ark/PTY y deja drafts.

### Sprints 11–14

- [x] DAP: `b` togglea breakpoint, gutter, `stopped` abre el archivo y el panel Debug.
- [x] DAP: `n/s/o/c/Q` en el panel Debug; `execute`/`restart` del comm ejecutados en la consola.
- [x] Jobs: `J` en Files, vista Jobs con estado, salida y kill; tope de 2000 líneas.
- [ ] Consola `:` con historial, Tab y sugerencias; `:w/:q/:e/:sp/:vsp/:only/:ws/:detach/:mouse`.
- [ ] Sin prefijo: Alt+flechas paneles, Alt+Supr+flechas tabs, Alt+letra vistas.
- [ ] Pseudo-vim: `w/b/e`, `I/A/o/O`, `dd/yy`, `ciw`, `/`, `n/N`, `Ctrl+R`.
- [ ] Ratón apagado por defecto; `:mouse on` habilita click/rueda/arrastre (protocolo v3).
- [ ] `mysis help` y `scripts/smoke.sh` actualizados al mapa de §11.10.

---

*Fin del plan v0.2. Estado v0.3 en §11: Sprints 0–14 aplicados y verificados, más el modo ventana de §11.11; el mapa de teclado final está en §11.10.*
