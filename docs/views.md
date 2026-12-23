# Vistas

Navegación común: `j/k` o `↓/↑` mover, `g`/`G` primero/último. El texto largo
se envuelve (no se corta).

**Copiar** (Help, Viewer, Jobs y Consola en modo Normal):

| Tecla | Acción |
|---|---|
| `v` | Ancla la selección en la línea visible |
| `j` / `k` | Extiende la selección |
| `y` | Copia el rango (registro interno + portapapeles OSC 52) |
| `Y` | Copia toda la vista |
| `Esc` | Cancela |

## Environment

| Tecla | Acción |
|---|---|
| `v` | Abrir DataViewer (datos) |
| `m` | DataViewer (describe) |
| `f` | DataViewer (frecuencia) |
| `Enter` | `str(objeto)` en la consola |
| `d` (dos veces) | Borrar objeto |
| `r` | Refrescar |

## Files

| Tecla | Acción |
|---|---|
| `j/k` | Mover |
| `h` / `Backspace` | Subir de directorio |
| `Enter` | Abrir archivo |
| `r` | Recargar |
| `.` | Mostrar/ocultar ocultos |
| `t` | Abrir Terminal aquí |
| `J` | Lanzar job sobre `.R`/`.Rmd` |

## Plots

Cabecera `◀ 3/7 · plot 12 · 640×400 ▶` (clickeable): posición, `id` correlativo de la
sesión y resolución real pedida a R. El cliente informa `cell_px` (píxeles por celda) y
R re-renderiza el plot a `celdas × cell_px` (con debounce al redimensionar). La pantalla
TUI sigue mostrando halfblocks; el PNG guardado es el real.

| Tecla | Acción |
|---|---|
| `n` / `→`, `p` / `←` | Siguiente / anterior |
| `z` | Zoom |
| `e` | Exportar |
| `d` | Borrar el plot |
| `c` | Limpiar todos |

## History

| Tecla | Acción |
|---|---|
| `Enter` | Reusar la entrada |
| `d` | Borrar la entrada |

## Help

`j/k`, `PageUp/PageDown`, `g/G`, `r` (recargar). Markdown inline renderizado
(`**bold**`, `*itálica*`, `~~tachado~~`, `` `código` ``).

| Tecla | Acción |
|---|---|
| `/` | Buscar (filtra líneas mientras escribes) |
| `Enter` | Cierra la búsqueda |
| `n` / `N` | Siguiente / anterior coincidencia |
| `Esc` | Limpia la búsqueda |

## Packages

| Tecla | Acción |
|---|---|
| `Enter` | `library()` / `detach()` del paquete |
| `i` | Instalar (input: texto, `Backspace`, `Enter`, `Esc`) |
| `r` | Recargar |

## Viewer

`j/k`, `PageUp/PageDown`, `Espacio`, `g/G`, `n/N` (chunk anterior/siguiente),
`Enter` (correr chunk).

## DataViewer

La tabla calcula el ancho de cada columna según el contenido, alinea a la derecha
las columnas numéricas y colorea las celdas por tipo (número, string, `NA`, lógico).

| Tecla | Acción |
|---|---|
| `h/l` o `←/→`, `0` | Scroll horizontal / inicio |
| `n/p` o `PageDown/PageUp` | Página siguiente/anterior |
| `s` / `S` | Ordenar por columna / cambiar dirección |
| `1` / `2` / `3` / `4` | Datos / describe / frecuencia / estructura (`str`) |
| `f` o `/` | Filtrar filas (texto; `Enter` aplica, `Esc` limpia) |
| `y` / `Y` | Copiar la fila seleccionada / toda la página (OSC 52) |

## Graveyard

`Enter` reabrir, `x`/`d` descartar, `r` recargar.

## Diagnostics

`j/k`, `g/G`, `Enter` (abrir en la posición).

## Debug

| Tecla | Acción |
|---|---|
| `j/k`, `g/G` | Navegar frames |
| `Enter` | Abrir frame |
| `n` / `s` / `o` / `c` | Next / step in / step out / continue |
| `Q` | Salir del debug |

## Jobs

| Tecla | Acción |
|---|---|
| `j/k`, `g/G` | Seleccionar |
| `u` / `d` o `PageUp/PageDown` | Scroll de salida |
| `x` | Detener job |
| `c` | Limpiar terminados |
| `r` | Relanzar |
| `Enter` | Abrir el script |

---
