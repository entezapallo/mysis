# Consola de comandos `:`

Se abre con `:` y reemplaza la barra de estado mientras está activa.

| Tecla | Acción |
|---|---|
| `←/→`, `Home/End` | Mover el cursor |
| `Backspace` / `Delete` | Borrar |
| `↑/↓` | Historial de comandos |
| `Tab` | Completar la sugerencia |
| `Enter` | Ejecutar |
| `Esc` | Cancelar |

## Comandos

| Área | Comando | Qué hace |
|---|---|---|
| Archivo | `:w` | Guardar |
| | `:wa` | Guardar todo |
| | `:q` | Cerrar la vista activa |
| | `:q!` `:qa` `:qa!` | Salir de la app (detach) |
| | `:wq` | Guardar y cerrar la vista |
| | `:e <ruta>` | Abrir archivo |
| Layout | `:sp` | Split horizontal |
| | `:vsp` | Split vertical |
| | `:only` | Dejar solo el pane enfocado |
| Kernel | `:restart` | Reiniciar Ark |
| | `:interrupt` | Interrumpir la ejecución |
| | `:clear` | Limpiar la consola |
| Workspaces | `:ws <n>` | Ir al workspace n |
| | `:ws next` / `:ws prev` | Siguiente / anterior |
| | `:ws new` | Crear workspace (en `--window`: abre ventana nueva) |
| | `:ws close` | Cerrar el workspace actual |
| | `:ls` | Listar workspaces |
| Vistas | `:env` `:files` `:plots` `:term` `:console` `:history` | Abrir/enfocar esa vista |
| | `:help [tema]` | Help (con tema R opcional) |
| | `:packages` | Packages |
| | `:install <pkg...>` | Instalar desde CRAN |
| | `:viewer` | Viewer |
| | `:graveyard` | Graveyard |
| | `:diag` | Diagnostics |
| | `:jobs` | Jobs |
| | `:debug` | Debug |
| Jobs | `:job [archivo]` | Lanzar job (archivo del editor si se omite) |
| | `:stopjob` | Detener el job seleccionado |
| Debug | `:bp` | Breakpoint en la línea del cursor |
| | `:bl` | Listar breakpoints |
| | `:continue` | Continuar |
| | `:next` | Paso a paso |
| | `:stepin` | Entrar |
| | `:stepout` | Salir |
| | `:stop` | Desconectar el DAP |
| | `:browser` | Ejecutar `browser()` |
| Sesión | `:detach` | Salir del cliente (la sesión sigue) |
| | `:keys` | Cheatsheet de atajos |
| | `:mouse on` / `:mouse off` | Activar/desactivar el ratón (apagado por defecto) |

---
