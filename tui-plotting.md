# tui-plotting.md: fallback TUI de plotting con `txtplot`

## Decisión

El fallback TUI de plotting usa **`txtplot`** (CRAN, versión 1.0-5) como único backend.

- **`--window`**: la imagen PNG nativa sigue siendo el camino principal.
- **Terminal externo**: `txtplot` es el fallback de plotting; no se usan halfblocks.
- **No** se implementa renderer TUI propio, braille, `savvy`/`extendr`/`hellorust` ni protocolos de imagen de terminal.
- El PNG de R sigue siendo la fuente de verdad para `--window` y para exportar (`:plot save` / `e`).

Este documento es la referencia de arquitectura que desbloquea el fallback TUI mencionado en `brigde.md`.

## Qué es `txtplot`

Paquete de R puro (sin compilación) que genera gráficos ASCII en la terminal. Depende de `Matrix`; licencia LGPL.

Funciones disponibles en 1.0-5:

- `txtplot(x, y = NULL, pch = "*", width, height, xlab, ylab, xlim, ylim)`
- `txtcurve(expr, from, to, n, pch, width, height, xlab, ylab)`
- `txtdensity(x, pch, width, height, xlab, ylab)`
- `txtacf(x, pch, lag.max, type, na.action, demean, width, height, xlab, ylab)`
- `txtbarchart(x, pch, width, height, ylab)`
- `txtboxplot(..., range, legend, xlab, width)`
- `txtimage(z, width, height, yaxis, transpose, legend, na.char, alphabet, Lanczos)`

`txtplot` imprime con `cat` y usa `width`/`height` en celdas. Requiere un ancho efectivo de plot ≥ 6 caracteres y alto efectivo ≥ 6 filas (el margen inferior consume 2 filas sin `xlab` y 3 con `xlab`).

## Scope

### Soportado (v1)

Solo base graphics, una serie, orientado a `plot`:

- `plot(x)` con `x` numérico.
- `plot(x, y)` con `x`/`y` numéricos de igual largo.
- `plot(y ~ x)` con fórmula simple entre dos vectores numéricos (si la resolución falla, se marca `unsupported`).
- Argumentos: `xlab`, `ylab`, `xlim`, `ylim`, `pch` (un carácter).
- `main`/`sub` no son de `txtplot`: Mysis muestra `main` en el header de la vista y puede incluir `sub` como línea extra.
- `type = "p"` (default) o ausente.
- `NA`/`NaN`: se descartan igual que hace `txtplot`.

### No soportado (fallback)

- `type` distinto de `"p"` (líneas, barras, pasos, etc.).
- Overlays: `points()`, `lines()`, `abline()`, `legend()`, `text()`, `polygon()`, etc.
- Escalas logarítmicas, `asp`, `axes`, `ann`, `par`, colores/múltiples series.
- `hist`, `barplot`, `boxplot`, `image`, `pairs`, etc. (`txtplot` tiene funciones equivalentes, pero no entran en el scope inicial).
- `ggplot2` y cualquier grid/ggplot graphics.
- Objetos no numéricos, data frames, modelos, funciones.

En `--window`, un plot no soportado usa la imagen PNG nativa. En terminal externo, muestra un mensaje explícito y deja disponible exportar el PNG; nunca cae a halfblocks.

## Arquitectura

### 1. Captura shadow en R

Mysis inyecta un helper R chico desde `rbridge` (por ejemplo `src/rbridge/txtplot.R`) al preparar el kernel o antes de ejecutar una expresión.

- El helper instala un wrapper de `plot` en el entorno global que:
  1. registra un `TxtPlotSpec` solo si la llamada es soportada;
  2. delega siempre en `graphics::plot(...)` original, sin suprimir el dibujo base.
- El dibujo original sigue generando el PNG que Ark/Mysis ya capturan; así no se pierde la fuente de verdad ni el fallback de imagen.
- Si la llamada no es soportada, el wrapper no falla: registra `unsupported` (o no registra spec) y deja seguir el plot original.
- Para cada plot capturado escribe un RDS/JSON mínimo en un sidecar:
  - `session_dir/rbridge/<exec_id>/<n>.rds` (o formato equivalente);
  - incluye `kind`, `x`, `y`, `xlab`, `ylab`, `xlim`, `ylim`, `pch`, `main`, `sub`, `supported`.
- El sidecar se empareja por orden con los plots/PNG de la misma ejecución; se limpia al cerrar la ejecución o borrar el plot.
- El wrapper debe estar activo solo durante ejecuciones de Mysis y no debe imprimir nada en consola ni en el output del usuario.
- Limitación conocida v1: llamadas explícitas `graphics::plot(...)` o métodos S3 desde otros namespaces pueden no pasar por el wrapper; quedan `unsupported`.

### 2. Render on-demand al tamaño del panel

El texto de `txtplot` depende de `width`/`height`, así que no se genera a un tamaño fijo al capturar.

- El server pide render al R del kernel con `Request::PlotText { plot_id, cols, rows }`.
- R carga el spec correspondiente, calcula el tamaño disponible descontando el header de la vista y ejecuta:
  ```r
  capture.output(txtplot(x, y, pch = ..., width = cols, height = rows,
                         xlab = ..., ylab = ..., xlim = ..., ylim = ...))
  ```
- El resultado se escribe a un archivo temporal de texto (una línea por fila) y se devuelve `PlotTextResult { plot_id, generation, lines, cols, rows }`.
- Si el panel no cumple los mínimos de `txtplot`, se devuelve `too-small` sin invocar el render.
- `capture.output` garantiza que el texto no se duplique en la consola/iopub.
- Cachear por `(plot_id, cols, rows)`; usar debounce de resize igual que para el PNG y no re-renderizar en cada frame.

### 3. Almacenamiento en el server

`PlotItem` en `PlotStore` conserva:

- `png: Vec<u8>` (fuente de verdad/export).
- `spec_path: Option<PathBuf>` o spec ya parseado.
- cache de texto `txt: Option<(u16 cols, u16 rows, Vec<String>)>` y `txt_generation`.
- `txt_status`: `ready`, `unsupported`, `too-small`, `missing-txtplot`, `error`.

Al borrar un plot, limpiar plots o terminar la sesión se borran el PNG asociado, el spec y los temporales de render de texto.

### 4. Vista Plots

- **`--window` (`caps.images = true`)**: se dibuja la imagen nativa como camino principal. `txtplot` solo se usa si la imagen no está disponible o falla el camino nativo.
- **Terminal externo (`caps.images = false`)**: se dibuja el texto de `txtplot` en un `Paragraph` monoespaciado dentro del pane Plots. El header de la vista muestra `plot N`, título/`main` y tamaño de celdas. No se invoca `render_halfblocks`.
- **Estados de error**:
  - `txtplot` no instalado en el R del kernel: mensaje claro y sugerencia de instalarlo desde Packages o con `install.packages("txtplot")`; no se instala silenciosamente.
  - spec `unsupported`: mensaje indicando que el fallback TUI solo cubre `plot` numérico; ofrecer exportar PNG.
  - `too-small`: mensaje para agrandar el pane.
- Al cambiar de plot, vista, layout o limpiar plots se invalida la cache y se recorta/limpia el texto mostrado.

### 5. Dependencia `txtplot`

- Al iniciar/estar listo el kernel, `rbridge` consulta `requireNamespace("txtplot", quietly = TRUE)` y cachea el resultado.
- Si falta, el fallback TUI se marca como no disponible; la vista Plots lo informa y ofrece `:plot save` para el PNG.
- La instalación se hace por el flujo normal de Packages/CRAN; no hay vendorizado ni auto-instalación implícita en v1.
- `txtplot` es R puro (sin compilación) y solo trae `Matrix` como dependencia.

## Ciclo de vida y limpieza

- Resize del pane: recalcular `(cols, rows)`, pedir `PlotText` con nuevo `generation` si cambió el tamaño; debounce.
- Cambio de plot activo: usar cache si existe o pedir render; descartar texto viejo.
- `:plot clear`/`d`/`c`: liberar cache de texto, spec y borrar temporales.
- Salida de la vista o cierre del workspace: no dejar requests pendientes; un timeout de `PlotText` marca error y conserva el último texto válido o el mensaje de error.
- Restart/kernel muerto: marcar todos los `PlotText` pendientes como fallidos, limpiar archivos temporales y resetear estado.

## Tests

### R / `rbridge`

- Captura de `plot(x, y)`, `plot(x)`, `plot(y ~ x)`, `xlim`/`ylim`/`xlab`/`ylab`/`pch`.
- Plot no soportado (`type = "l"`, `plot(lm(...))`, ggplot) no rompe la ejecución y queda `unsupported`.
- `capture.output` no contamina la consola ni el `text` de la ejecución.
- Render a distintos `width`/`height`; mínimos de `txtplot`; `NA`/`NaN`; texto de una línea o vacío.
- Kernel sin `txtplot` instalado devuelve estado claro sin error fatal.

### Server / TUI

- `PlotTextResult` serializa y actualiza cache por `(plot_id, cols, rows)`.
- Emparejamiento por orden de PNG y spec en una ejecución con múltiples plots.
- `PlotItem` limpia spec/cache al borrar/clear; timeout y restart limpian pendientes.
- Terminal externo renderiza `Paragraph` con txtplot y no llama `render_halfblocks`.
- `--window` sigue usando imagen nativa cuando está disponible; fallback txtplot solo si la imagen falla.
- Plot no soportado/muy chico/txtplot ausente muestra el mensaje correcto y no cae a halfblocks.

### E2E con Ark

- `plot(cars)` en terminal externo produce PNG + spec y muestra txtplot al tamaño del panel.
- Resize del pane re-renderiza txtplot con nuevas dimensiones.
- `:plot save` sigue exportando el PNG original aunque se muestre txtplot.
- `--window` muestra la imagen nativa sin halfblocks.
