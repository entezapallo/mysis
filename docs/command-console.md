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
| Archivo | `:enew` | Editor scratch nuevo (`scratch-N.R`) |
| | `:w` | Guardar |
| | `:wa` | Guardar todo |
| | `:q` | Cerrar la vista activa |
| | `:q!` `:qa` `:qa!` | Salir de la app (detach) |
| | `:wq` | Guardar y cerrar la vista |
| | `:e <ruta>` | Abrir archivo |
| Layout | `:sp` | Split horizontal |
| | `:vsp` | Split vertical |
| | `:only` | Dejar solo el pane enfocado |
| | `:layout` | Listar layouts guardados |
| | `:layout save <n>` | Guardar el workspace actual como layout |
| | `:layout <n>` | Aplicar un layout al workspace actual |
| | `:layout delete <n>` | Borrar un layout |
| | `:toolbar on\|off` | Mostrar/ocultar la barra de herramientas |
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
| | `:data <nombre\|expr>` | Abre el DataViewer (`iris`, `head(mtcars)`) |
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
| Sesión | `:session name <n>` / `:name <n>` | Nombrar la sesión (se ve en `mysis ls`) |
| Edición | `:undo` `:redo` | Deshacer / rehacer |
| | `:find` | Buscar en el editor |
| | `:paste` | Pegar el registro interno |
| Código | `:run` `:source` | Correr línea/selección o archivo/chunk |
| | `:compute <expr>` | Ejecuta R y muestra texto, data frame y plot del resultado |
| | `:plotselected <obj> [w h]` | Re-renderiza un objeto R a PNG del tamaño pedido |
| Plots | `:plot next\|prev` | Siguiente / anterior plot |
| | `:plot goto <id>` | Ir al plot por correlativo |
| | `:plot save <nombre> [id]` | Guardar el plot presente (o el id) |
| | `:plot list` | Listar ids de la sesión |
| | `:clearplots` | Limpiar todos los plots |
| Proyecto | `:newproject <ruta> [empty\|r-package\|quarto\|shiny] [--no-git]` | Crear proyecto con template y `git init` |
| Alias | `:add <n> <cmd>` | Definir alias |
| | `:del <n>` | Borrar alias |
| | `:aliases` | Listar alias |
| Sesión | `:detach` | Salir del cliente (la sesión sigue) |
| | `:keys` | Cheatsheet de atajos |
| | `:mouse on` / `:mouse off` | Activar/desactivar el ratón (apagado por defecto) |

---
