# Mysis <img src="docs/.media/logobla.png" align="right" height="220" />

Clon TUI de RStudio clásico en Rust, con kernel [Ark](https://github.com/posit-dev/ark)
para R. Corre en cualquier terminal moderno, o en su propia ventana.

## Qué incluye

- **Editor** con rat-text: modos Normal/Interact/Visual, búsqueda, multi-vista del
  mismo buffer, drafts y persistencia de cursor.
- **Consola R** conectada a Ark (Jupyter/ZMQ): ejecutar, interrumpir, reiniciar,
  historial, `?tema`, `browser()`.
- **LSP** de Ark: diagnósticos, hover, completion, ir a definición.
- **DAP** de Ark: breakpoints, panel Debug, `next`/`step in`/`step out`/`continue`.
- **Vistas**: Environment, Files, Plots, History, Help, Packages (con instalación
  desde CRAN), Viewer (Markdown/Rmd), DataViewer, Graveyard, Diagnostics, Jobs,
  Debug, Terminal embebida.
- **Workspaces**: varios layouts por sesión, configurables con `:sp`/`:vsp`/`:only`,
  guardables con nombre (`:layout save`) y persistidos.
- **Alias de comandos** (`:add`/`:del`) y **barra de herramientas** clickeable
  (`:toolbar on|off`).
- **Multi-cliente**: varias ventanas/terminales sobre la misma sesión, con Ark y
  buffers compartidos.
- **Jobs** en background con `Rscript` y su vista con salida.

## Requisitos

- Linux, Rust 1.85+.
- Para el kernel R: R instalado y el binario `ark` (se puede apuntar con
  `MYSIS_ARK`).
- Opcional para jobs: `Rscript` en PATH (`MYSIS_RSCRIPT` para otro).

## Compilar e instalar

```sh
cargo build --release
# binario: target/release/mysis

# o instalarlo con cargo:
cargo install --path .

# man page (opcional):
install -Dm644 man/mysis.1 ~/.local/share/man/man1/mysis.1
man mysis
```

## Uso

```sh
mysis                     # TUI en el terminal actual (por defecto, cwd)
mysis --window            # TUI en su propia ventana (emulador embebido)
mysis --window ~/proyecto # ídem, en otro directorio
mysis attach [DIR] [-w WS] [-f FILE]
mysis launch [DIR]        # asegura la sesión y abre una ventana nueva
mysis ls [--json]         # sesiones vivas
mysis kill [DIR] [--force]
mysis help
```

Dentro de la TUI: `:` abre la consola de comandos, `Alt+flechas` mueve el foco
entre paneles, `Alt+letra` abre vistas, `Alt+Supr` + flechas cambia de pestaña.
`:q!` sale; `:detach` deja la sesión viva.

La referencia completa de teclas, comandos y configuración está en [docs/](docs/index.md).

## Sesiones y ventanas

Cada directorio tiene su sesión (daemon + socket Unix). Cada terminal o ventana
es un cliente de esa sesión: comparten Ark, buffers y breakpoints, pero cada una
tiene su foco, cursor, modo y workspace activo.

En modo `--window` cada proceso abre una ventana. `:ws new` abre una ventana
nueva con un workspace nuevo; `:ws <n>` cambia qué workspace muestra una ventana.

## Tests

```sh
cargo test                              # unitarios + e2e + smoke en PTY
sh scripts/smoke.sh                     # smoke del TUI real en PTY
MYSIS_IT=1 MYSIS_ARK=./ark cargo test --test ark   # E2E con Ark real
MYSIS_IT=1 cargo test --test jobs                  # E2E de jobs con Rscript
```

## Estructura

```
src/
  cli.rs            CLI de control (attach/launch/ls/kill)
  client/           cliente fino: TTY, teclado, frames
  core/             editor, kernel Ark, LSP, DAP, jobs, sesión persistida
  engine/           motor modal, protocolo de frames (diff de celdas)
  server/           daemon, sesión, vistas, protocolo postcard
  window/           modo --window (eframe/egui + PTY embebido)
tests/              e2e por protocolo, Ark, PTY, editor, jobs, ventana, smoke
scripts/smoke.sh    smoke del TUI en PTY
man/mysis.1         man page
docs/               referencia de teclas, comandos y configuración
plan.md             plan y decisiones de diseño
```

No entra: HTML/Shiny, protocolos de imagen de terminal (los plots van por
halfblocks), modo headless.
