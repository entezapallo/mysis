# Configuración y estado

## Archivo de configuración

Rutas posibles, en orden de precedencia (gana la primera que exista):

1. `$MYSIS_CONFIG` (ruta explícita a un `.toml`)
2. `$XDG_CONFIG_HOME/mysis/config.toml` o `~/.config/mysis/config.toml`
3. `$MYSIS_STATE_DIR/config.toml` o `~/.local/mysis/config.toml`

Es opcional: sin archivo se usan los defaults. Los campos que falten también
usan su default, y las claves desconocidas se ignoran.

## Ejemplo

```toml
# ~/.config/mysis/config.toml
ark = "/home/jcaro/mysis/ark"   # binario de Ark (kernel R)
rscript = "Rscript"            # jobs
shell = "/bin/dash"            # terminal embebida (default: $SHELL)

[mouse]
enabled = false                # true equivale a arrancar con :mouse on

[window]
font_size = 15.0               # modo --window
ligatures = true               # Fira Code
width = 1180
height = 760

[editor]
tab_width = 2                  # espacios que inserta Tab en la consola

[ui]
toolbar = true                 # barra de herramientas clickeable

[aliases]
dbg = "debug"                  # luego :dbg ejecuta :debug
rr = "w"
```

## Claves

| Clave | Tipo | Default | Qué hace |
|---|---|---|---|
| `ark` | ruta | — | Binario de Ark |
| `rscript` | string | `Rscript` | Intérprete de jobs |
| `shell` | string | `$SHELL` o `dash` | Shell de la terminal embebida |
| `mouse.enabled` | bool | `false` | Captura de ratón al iniciar |
| `window.font_size` | float | `15.0` | Tamaño de fuente en `--window` |
| `window.ligatures` | bool | `true` | Ligaduras de Fira Code |
| `window.width` | float | `1180` | Ancho inicial de la ventana |
| `window.height` | float | `760` | Alto inicial |
| `editor.tab_width` | int | `2` | Espacios de Tab en la consola |
| `ui.toolbar` | bool | `true` | Barra de herramientas |
| `aliases` | tabla | — | Alias iniciales (`[aliases]`) |

## Tema de colores (`theme.toml`)

Archivo aparte, opcional, con la misma búsqueda que `config.toml`
(`$MYSIS_THEME`, `$XDG_CONFIG_HOME/mysis/theme.toml`, `~/.config/mysis/theme.toml`,
`$MYSIS_STATE_DIR/theme.toml`). Los colores aceptan `#rrggbb` o nombres ANSI
(`default`, `black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `gray`,
`darkgray`, `lightred`, `lightgreen`, `lightyellow`, `lightblue`, `lightmagenta`,
`lightcyan`, `white`).

```toml
# ~/.config/mysis/theme.toml
fg = "default"
bg = "default"
accent = "#e5c07b"
border = "#5f5f5f"
border_focused = "#61afef"
muted = "#808080"

mode_normal = "#2450c0"
mode_interact = "#1f8a3a"
mode_visual = "#8a2fa0"

taskbar_active = "#303030"
error = "#ff5f5f"
warning = "#e5c07b"
success = "#4ec9b0"
info = "#61afef"

prompt = "#8bd450"
editor_cursor = "default"
editor_selection = "#3a5a8a"
```

| Rol | Default | Dónde se usa |
|---|---|---|
| `fg` / `bg` | `default` | Fondo y texto base de la pantalla |
| `accent` | `yellow` | Pestaña activa, prompt `:` |
| `border` / `border_focused` | `darkgray` / `yellow` | Bordes de paneles |
| `muted` | `darkgray` | Texto secundario y pistas |
| `mode_normal` / `mode_interact` / `mode_visual` | `blue` / `green` / `magenta` | Etiqueta de modo |
| `taskbar_active` | `darkgray` | Fondo del workspace activo |
| `error` / `warning` / `success` / `info` | `lightred` / `yellow` / `lightgreen` / `lightcyan` | Estados del kernel y mensajes |
| `prompt` | `lightgreen` | Prompt de la consola R |
| `string` / `number` / `constant` | `lightgreen` / `lightcyan` / `lightmagenta` | Coloreo de código R |
| `keyword` / `comment` / `date` / `na` | `yellow` / `darkgray` / `lightmagenta` / `darkgray` | Coloreo de código R |
| `editor_cursor` / `editor_selection` | `default` / `darkgray` | Cursor y selección del editor |

## Alias y layouts de usuario

Se guardan en `$MYSIS_STATE_DIR/commands.toml` (escrito por la app):

- `:add <nombre> <comando...>` define un alias; `:del <nombre>` lo borra y
  `:aliases` los lista. Si escribes `:<nombre>`, se expande el comando guardado
  (con tus argumentos al final). Límite de 5 niveles de recursión.
- `:layout` lista, `:layout save <nombre>` guarda el workspace actual
  (panes, vistas, disposición y pane activo), `:layout <nombre>` lo aplica al
  workspace actual y `:layout delete <nombre>` lo borra.
- Los `[aliases]` de `config.toml` son valores iniciales: si el alias ya existe
  en `commands.toml`, gana el guardado.

## Variables de entorno

Ganan sobre el archivo de configuración:

| Variable | Efecto |
|---|---|
| `MYSIS_CONFIG` | Ruta alternativa del `config.toml` |
| `MYSIS_STATE_DIR` | Raíz del estado (default `~/.local/mysis`) |
| `MYSIS_ARK` | Binario de Ark (también se puede fijar al compilar: `MYSIS_ARK=/ruta/ark cargo build`) |
| `MYSIS_RSCRIPT` | Intérprete de jobs |
| `MYSIS_WINDOW_LIGATURES=0` | Apaga ligaduras en `--window` |
| `MYSIS_THEME` | Ruta alternativa del `theme.toml` |
| `MYSIS_WINDOW_FOREGROUND=1` | No desprende la ventana de `--window` (debug) |

Las variables internas `MYSIS_WINDOW` y `MYSIS_START_WS` las usa el modo
ventana para abrir una ventana nueva en un workspace (`:ws new`).

## Estado de sesión (distinto de la configuración)

- `$MYSIS_STATE_DIR/run/<hash>.sock`: socket del daemon de cada sesión.
- `$MYSIS_STATE_DIR/sessions/<hash>/session.toml`: historial de consola,
  cursor/scroll por archivo, breakpoints, workspaces con layout y panes/vistas.
- `$MYSIS_STATE_DIR/sessions/<hash>/drafts/`: borradores del Graveyard.

`session.toml` lo escribe la app automáticamente; no es configuración pensada
para editar a mano. Se restaura al abrir la sesión del mismo directorio.

Para empezar de cero una sesión: `mysis kill <dir> --force` y, si además se
quiere perder el estado guardado, borrar `sessions/<hash>/` con la app cerrada.
