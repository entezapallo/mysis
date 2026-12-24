# Plan: saneamiento R↔Rust y plotting por imagen

## Alcance

Este plan cubre:

1. Eliminar los estados indefinidos, carreras y fugas en la interacción R↔Rust (Ark/Jupyter/ZMQ ↔ server Mysis ↔ cliente TUI).
2. Dejar el **PNG generado por R como fuente de verdad** de los plots y renderizarlo como **imagen nativa** en `--window`, con tamaño físico exacto (incluido HiDPI).
3. Usar **`txtplot` (CRAN) como backend único del fallback TUI de plotting** en terminales sin imagen nativa (scope inicial: base `plot` numérico, una serie; sin ggplot). La arquitectura está en `tui-plotting.md`.
4. Reemplazar/completar el protocolo cliente↔server y el transporte interno de `--window` para imágenes, además del flujo de captura spec/render de `txtplot`.
5. Tests unitarios, E2E con Ark real y criterios de aceptación.

### Fallback TUI plotting: `txtplot`

El fallback TUI usa `txtplot` (CRAN 1.0-5); su arquitectura completa está en `tui-plotting.md`.

- `txtplot` es R puro (depende de `Matrix`, licencia LGPL) y produce gráficos ASCII en celdas; expone `txtplot`, `txtcurve`, `txtdensity`, `txtacf`, `txtbarchart`, `txtboxplot` y `txtimage`.
- Scope inicial: base `plot(x)`, `plot(x, y)` y `plot(y ~ x)` numéricos, una serie, `type = "p"`, con `xlab`/`ylab`/`xlim`/`ylim`/`pch`. No incluye `ggplot2`, overlays (`points`/`lines`/`abline`) ni `type` distinto de puntos.
- `--window` sigue usando la imagen PNG nativa como camino principal; `txtplot` se usa solo si la imagen no está disponible o falla.
- En terminales externos se muestra el texto de `txtplot` renderizado al tamaño del pane; `render_halfblocks` deja de usarse en la vista Plots.
- Plots no soportados, `txtplot` ausente o pane demasiado chico: mensaje explícito y exportar PNG (`:plot save`/`e`). No se cae a halfblocks.
- Si falta el paquete en el R del kernel se informa y se ofrece instalarlo desde Packages/CRAN; no se auto-instala en silencio.
- `tui-plotting.md` es la referencia de diseño/implementación; no se lee en runtime.

No hace falta mantener compatibilidad interna: se permite refactorizar `Dest`, protocolo, helpers R y la vista Plots. Subir `PROTO_VERSION` cuando cambie el protocolo binario.

## Principios

- Un request R = una `Execution` explícita, con dueño único de sus temporales y cierre idempotente.
- Ningún evento tardío/desconocido puede mutar consola, plots, vistas ni estado global.
- Todo código R generado desde Rust pasa por `rbridge` y por un único escape de literales.
- La metadata de una ejecución se escribe completa o se reporta error; nunca se interpreta un archivo parcial como éxito.
- Los plots se validan antes de aceptarse; el PNG exacto manda sobre cualquier PNG de Ark.
- La imagen nativa manda en `--window`; el fallback TUI es `txtplot`, nunca halfblocks.
- El server no sabe cómo se dibuja: entrega PNG + rectángulo para imagen y texto ya renderizado para `txtplot`. En `--window` el host egui muestra la textura.

---

## Fase 1 — Refactor de ejecución y protocolo R↔Rust

Archivos: `src/server/session.rs`, `src/server/protocol.rs`, `src/server/daemon.rs`, `src/rbridge/mod.rs`.

### 1.1 Modelo de ejecución explícito

- Reemplazar `Dest` + flags sueltos (`replied`, `idle_seen`, `errored`) por una estructura `Execution` con:
  - `msg_id`, `client`, `kind` (`Console`, `Compute`, `PlotSelected`, `PlotRerender`, `Query(Env|Help|Packages|DataViewer)`, `View`, `Install`),
  - `started_at`, `deadline`,
  - `reply_seen`, `idle_seen`, `error`,
  - `text`, `plot_base64`, `plot_path`, `meta_path`, `error_text`,
  - estado de cierre (`Running`/`Finishing`/`Done`) y resultado final.
- `finish_execution(execution, outcome)` debe:
  - ejecutarse una sola vez (guardar `Done`);
  - emitir exactamente una respuesta/actualización de vista;
  - borrar todos los temporales;
  - eliminar el `msg_id` del mapa `pending`.
- Centralizar cleanup en un helper/RAII para que ningún camino (éxito, error, timeout, restart, kernel muerto, disconnect) deje archivos huérfanos.

### 1.2 Correlación estricta de eventos

- `pending` sigue indexado por `msg_id`, pero todo evento de iopub/shell debe verificar `parent_header.msg_id` y el tipo de `Execution` esperado antes de tocar estado.
- Eventos con `parent_id` desconocido o ya cerrado: loguear y descartar. Nunca agregar texto a la consola actual, nunca agregar plots, nunca cambiar `kernel_state` si corresponden a una ejecución terminada.
- `Busy`/`Idle` deben asociarse a la ejecución activa; no usar estado global para decidir si un `Compute` terminó.
- `Compute` cierra solo cuando tiene `ExecuteReply` **e** `Idle` en cualquier orden, con el `ErrorOutput` ya procesado.
- `Console` también debe pasar por `Execution` para cleanup y correlación, aunque mantenga streaming y `allow_stdin = true`.
- `send_to_client` debe verificar que el cliente siga conectado; si no, descartar respuesta sin panic.

### 1.3 Ciclo de vida del kernel y timeouts

- `KernelEvent::Died`: recorrer todos los `pending`, finalizarlos con `kernel-died`, limpiar temporales y resetear flags `loading` de todas las vistas; notificar a clientes.
- `restart_kernel` / `shutdown`: cerrar pendientes con `restarted`/`shutdown` antes de limpiar el mapa; no hacer `pending.clear()` mudo.
- Interrupción: el `Compute`/query pendiente debe terminar como `interrupted` cuando llegue el cierre del kernel; no quedar colgado hasta timeout.
- Timeouts por tipo de ejecución con cleanup y respuesta determinista; `loading` siempre se resetea.
- `execute()` sin kernel debe responder/finalizar el request correspondiente (no solo imprimir en consola).
- Un `msg_id` no puede recibir dos respuestas; guardar contra doble cierre.

### 1.4 Protocolo y versión

- Refactorizar `Request`/`Response`/`Dest` sin miedo; subir `PROTO_VERSION`.
- Al `Hello`, si `proto_version` no coincide, cerrar con error claro y no dejar estado a medias.
- Añadir/depurar respuestas estructuradas para plots (ver Fase 4) y estados de error de ejecución.

---

## Fase 2 — Código R, escape y metadata robusta

Archivos: `src/rbridge/mod.rs`, todos los `src/server/views/*.rs` que generan R (`env`, `help`, `packages`, `dataviewer`, `install`).

### 2.1 Un único constructor/escape

- Toda generación de R desde Rust debe vivir en `rbridge` o usar helpers exportados por `rbridge`.
- Eliminar helpers duplicados de escape en vistas y usar una sola función de literal R (escapa `\`, `"`, `\n`, `\r`, `\t`, Unicode seguro).
- Prohibir `format!` que interpole datos de usuario directamente dentro de código R; solo plantillas con placeholders y literales escapados.
- Tests con comillas, backslashes, multiline, tabs, Unicode, asignaciones con `<\-`, `->`, fórmulas, `$`, `%>%`, `\` en strings y expresiones maliciosas.

### 2.2 Metadata sin ambigüedad

- Reemplazar el parseo por líneas ambiguo por un formato enmarcado (header con longitudes o JSON mínimo; body de texto separado con longitud/conteo, sin depender de que el texto no empiece con líneas raras).
- R debe escribir la metadata siempre desde `on.exit`, incluso ante error, y hacer flush/close antes de terminar.
- No silenciar errores de escritura (`tryCatch(..., error=...)` actual): si falla la escritura, marcar error detectable por Rust y no devolver `ok`.
- `status = error` ⇒ `info = error`; nunca `ok` con texto parcial.
- Definir exactamente qué entra en `text`: stdout, mensajes/warnings y error; evitar duplicación entre iopub y archivo. El archivo manda si existe y es válido; iopub es solo fallback explícito.
- `parse_meta` debe tolerar archivo vacío, `NA`, error y texto multilínea, con tests.

### 2.3 `df_name` y expresiones

- Detectar `df_name` analizando el AST de `parse(text=...)` (`<-`, `=`, `->`, `assign` simple) y el valor evaluado, no con `deparse` + regex sobre texto.
- Solo aceptar identificadores R válidos; si hay ambigüedad, `None`.
- Mantener `withVisible`/`eval(parse(...), envir=globalenv())` y capturar el output de forma determinista.

---

## Fase 3 — Ejecución, plots y device guard

Archivos: `src/rbridge/mod.rs`, `src/core/plot.rs`, `src/server/session.rs`.

### 3.1 Device guard

- En `compute_code`, registrar el device abierto por `png()` y cerrarlo por ID (`dev.off(which=...)`) en `on.exit`; no asumir que el device actual es el nuestro.
- Si `png()` falla, o la expresión falla, cerrar el device igual y borrar el PNG temporal.
- Evitar que `png()`/`dev.off()` o el replay de plots contaminen `text`/consola.

### 3.2 Validación y fuente única de plots

- Antes de aceptar un PNG (de `plot_path` o de iopub): validar firma PNG, dimensiones reales, tamaño mínimo y que no esté vacío/truncado.
- Si el PNG de tamaño exacto es válido, manda; si no, usar el PNG de Ark solo si es válido; si ninguno es válido, resultado `invalid-plot` y sin reemplazar el plot anterior.
- Crear una única función de ingesta de plot usada por consola, `Compute`, `PlotSelected`, `PlotRerender` y consultas: valida, decide si guardar en `PlotStore` (según el modo/canal), empareja el PNG con su `TxtPlotSpec` de la misma ejecución (si existe) y notifica al cliente. Evitar que dos caminos guarden distinto.

### 3.3 Re-render seguro

- `rerender_code` con `recordPlot`/`replayPlot`, fallback a `dev.copy`, siempre `invisible(NULL)`.
- Verificar que el PNG resultante corresponde al `plot_id` y dimensiones pedidas; si falla, conservar el PNG anterior.
- Debounce de resize en server; cerrar/borrar temporales de re-render en todos los caminos (incluido timeout).

---

## Fase 4 — Plotting por imagen como camino principal + fallback `txtplot`

Archivos: `src/server/protocol.rs`, `src/core/plot.rs`, `src/rbridge/txtplot.R` (nuevo), `src/rbridge/mod.rs`, `src/server/session.rs`, `src/server/views/plots.rs`, `src/client/mod.rs`, `src/client/window_gfx.rs` (nuevo), `src/window/{mod,term,app}.rs`.

### 4.1 Contrato server↔cliente

- `PlotStore` sigue siendo el dueño de los PNG y del `plot_id`.
- La TUI anuncia capacidad en `Hello`: `caps.images = true`, `caps.protocol = "window-image"` cuando corre en `--window`; en terminal externo `caps.images = false`.
- Agregar respuestas de imagen:
  - `Response::PlotImage { plot_id, generation, x, y, cols, rows, width_px, height_px, png_base64 }`
  - `Response::PlotImageClear { plot_id? / all }`
- Enviar imagen solo cuando cambie el plot activo, cambie el layout/rect, haya resize o se refresque el re-render; no en cada frame.
- El server calcula el rectángulo de celdas del pane Plots y el tamaño físico a pedirle a R:
  - `target_px = (cols * cell_px.0, rows_plot * cell_px.1)` (incluyendo factor de escala/HiDPI reportado por el cliente).
  - El header de la vista no es parte del rectángulo de imagen.
- El PNG se re-renderiza a ese tamaño exacto; no se estira un PNG viejo.

### 4.2 `--window`: transporte privado TUI ↔ host egui

Se mantiene `--window` como emulador TTY a medida para texto/input/terminal, y se agrega un canal gráfico privado (sin Kitty, sin OSC de terminal, sin base64 por el PTY):

1. El proceso host de `--window` crea un Unix socket local (permisos 0600, en runtime/session dir) y pasa su path al proceso TUI hijo por env (`MYSIS_WINDOW_GFX_SOCK`).
2. La TUI cliente, al iniciar, se conecta y envía un handshake; si falla, reporta error de imagen (no fallback TUI).
3. Frame binario simple (longitud + postcard/bytes crudos) con mensajes:
   - `Put { plot_id, generation, x, y, cols, rows, width_px, height_px, png: Vec<u8> }`
   - `Delete { plot_id }`
   - `Clear`
4. El host (`window/term.rs` o módulo nuevo) lee el socket en thread, mantiene comandos pendientes; `window/app.rs`:
   - decodifica PNG con `image` una sola vez por `(plot_id, generation)`,
   - crea `egui::TextureHandle` y la cachea,
   - dibuja la textura como overlay en el rectángulo de celdas del pane Plots, después de las celdas de texto,
   - borra/reemplaza texturas en resize, cambio de plot/vista/layout, `Clear`, desconexión o cierre.
5. En resize/zoom/HiDPI, el host actualiza el tamaño físico del PTY/egui y notifica a la TUI; el server re-renderiza el PNG al nuevo tamaño y manda nueva `generation`.
6. Al desconectarse la TUI o cerrar la ventana, el host hace `Clear` y libera texturas.

No se usa el device X11 de R ni se intenta embeber una ventana X11: Ark sigue produciendo el PNG headless y egui lo muestra nativo. El resultado es nítido en X11 y Wayland.

### 4.3 Fallback TUI con `txtplot`

Implementa `tui-plotting.md`. El fallback TUI es `txtplot`; no hay renderer TUI propio ni halfblocks.

- **Captura shadow en R** (`src/rbridge/txtplot.R` inyectado por `rbridge`):
  - wrapper de `plot` en globalenv que registra un `TxtPlotSpec` solo para llamadas soportadas y delega siempre en `graphics::plot(...)` original (el PNG de Ark se sigue generando).
  - soportado v1: `plot(x)`, `plot(x, y)` y `plot(y ~ x)` numéricos, una serie, `type = "p"`, `xlab`/`ylab`/`xlim`/`ylim`/`pch`; `main`/`sub` se muestran en la vista.
  - no soportado (`type` distinto de `"p"`, overlays, `ggplot2`, objetos no numéricos, etc.) se marca `unsupported` sin romper la ejecución.
  - el spec se escribe como RDS/JSON mínimo en `session_dir/rbridge/<exec_id>/<n>.rds`; el server lo empareja por orden con los plots de la ejecución y limpia el directorio al cerrar.
- **Render on-demand**:
  - `Request::PlotText { plot_id, cols, rows }` → R carga el spec y ejecuta `capture.output(txtplot(x, y, ..., width = cols, height = rows))`, escribe texto temporal y responde `PlotTextResult { plot_id, generation, lines, cols, rows }` (o `unsupported`/`too-small`/`missing-txtplot`/`error`).
  - `capture.output` evita contaminar consola/iopub; cachear por `(plot_id, cols, rows)`; debounce de resize y mínimos de `txtplot` (~6 columnas efectivas, ~8 filas según `xlab`).
  - al borrar/clear plots se borran PNG, spec y temporales de texto.
- **Vista Plots**:
  - `--window` (`caps.images = true`): imagen nativa principal; `txtplot` solo si la imagen falla o no está disponible.
  - terminal externo (`caps.images = false`): `Paragraph` monoespaciado con las líneas de `txtplot` al tamaño del pane, sin invocar `render_halfblocks`.
  - `txtplot` ausente en el R del kernel: mensaje claro y sugerencia de instalarlo desde Packages/CRAN; no se instala en silencio.
  - plot no soportado o pane demasiado chico: mensaje explícito + export PNG (`:plot save`/`e`); nunca halfblocks.

### 4.4 Limpieza de la vista Plots y teclado

- Navegación `n`/`p`/`z`/`d`/`c`/export se mantiene; cada cambio emite `PlotImage`/`Clear` correspondiente e invalida/limpia la cache de `txtplot`.
- `zoom`/layout/resize recalculan rect, generación y tamaño de texto; el host notifica el nuevo tamaño físico.
- Al salir de la vista o cambiarla, el cliente envía `Delete`/`Clear` al host y descarta texto temporal.

---

## Fase 5 — Vistas y consola

Archivos: `src/server/session.rs`, `src/server/views/{console,help,dataviewer,env,packages}.rs`.

- `?plot`, `??plot`, `help(plot)`, `utils::help`, `help.search`, `View(x)`, `utils::View(expr)` y `:data` deben interceptarse en Rust con un único normalizador y tests de todas las variantes. Nunca deben ejecutarse en R ni disparar errores de browser/pager.
- Errores de Help/DataViewer/Env/Packages quedan dentro de su vista; nunca se imprimen como error R suelto en consola.
- `loading` de cada vista se resetea en éxito, error, timeout, restart y kernel muerto.
- La consola mantiene streaming/`browser()`/stdin, pero comparte con `Compute`:
  - captura de plots/validación/ingesta,
  - manejo de errores,
  - correlación por `msg_id`,
  - cleanup de temporales.
- `Dest::Console` se documenta explícitamente como camino streaming; `Compute` como camino estructurado. No se mezclan respuestas.

---

## Fase 6 — Observabilidad y operación

- Loguear transiciones de ejecución (`start`, `reply`, `idle`, `error`, `timeout`, `cleanup`) con `msg_id` y kind, sin datos sensibles.
- Al arrancar, detectar binario/servidor viejo o `PROTO_VERSION` incompatible: mensaje claro y, si aplica, pedir/recomendar restart del daemon; no reutilizar sesión con protocolo viejo.
- Documentar en README/docs el flujo de rebuild/restart del daemon, que `--window` usa imagen nativa y que terminales externos usan fallback `txtplot` (sin halfblocks) según `tui-plotting.md`. Documentar también la dependencia opcional `txtplot` (CRAN) y cómo instalarla.

---

## Fase 7 — Tests y criterios de aceptación

### Unitarios

- `rbridge`: escape de literales R, metadata enmarcada (texto multilínea, error, vacío, `NA`), `df_name` por AST, device guard, validación PNG (firma, dimensiones, truncado).
- `txtplot`: captura de `TxtPlotSpec` (`plot(x)`, `plot(x, y)`, fórmula simple, `xlab`/`ylab`/`xlim`/`ylim`/`pch`), plot no soportado, `capture.output` sin contaminar consola/iopub, render a distintos `width`/`height`, mínimos, `NA`/`NaN`, dependencia ausente.
- `Execution`: cierre idempotente, cleanup de paths, timeout, doble respuesta, correlación por `msg_id`.
- Protocolo: serialización/versión de `PlotImage`/`Clear` y `PlotText`/`PlotTextResult`, tamaño de payload, chunks si aplica.
- Ventana: framing del socket, `Put`/`Delete`/`Clear`, cache por generación, extracción de comandos desde el host.
- `PlotStore`: emparejamiento PNG↔spec, cache de texto por `(plot_id, cols, rows)`, limpieza en delete/clear/timeout/restart.

### E2E con Ark real (`MYSIS_IT=1 MYSIS_ARK=... cargo test --test ark -- --nocapture`)

- `Compute`: texto + plot + `df_name` en una misma ejecución.
- Error antes y después de generar plot: `info = error`, sin PNG viejo, sin temporales.
- `ExecuteReply` e `Idle` en órdenes distintos; evento tardío de una ejecución no contamina la siguiente.
- Timeout, interrupción, `KernelEvent::Died` y `restart_kernel` en medio de `Compute`/query: una sola respuesta, `loading` reseteado, sin archivos huérfanos.
- Cliente desconectado antes de la respuesta: sin panic, cleanup correcto.
- `?plot`/`help(plot)`/`View(iris)` abren su vista y no ejecutan R.
- Resize/HiDPI: PNG re-renderizado al tamaño físico pedido; `PlotImage` nueva generación; `Clear` al cambiar plot/vista.
- `--window`: overlay de imagen visible, reemplazo/borrado correcto, sin halfblocks; con imagen nativa disponible no se usa `txtplot`.
- Terminal externo: `plot(cars)` muestra txtplot al tamaño del panel, resize re-renderiza, plot no soportado muestra mensaje y `:plot save` sigue exportando el PNG; no se invoca `render_halfblocks`.

### Criterios de aceptación del fallback `txtplot`

- Con `txtplot` instalado, `plot(x, y)` y `plot(x)` generan PNG + `TxtPlotSpec`, y la vista Plots en terminal externo muestra el texto renderizado al tamaño del panel, sin invocar `render_halfblocks`.
- `tui-plotting.md` existe y describe esta arquitectura; cualquier cambio de alcance del backend TUI se actualiza ahí.
- Plots no soportados/ggplot no fallan en silencio: en `--window` usan imagen; en terminal externo muestran mensaje + export PNG.
- Si `txtplot` no está instalado, el fallback lo informa y no hay panic ni caída a halfblocks.

---

## Orden de implementación

1. Fase 1: `Execution`, correlación por `msg_id`, cleanup, cierre por kernel muerto/restart/timeout.
2. Fase 2: escape único en `rbridge`, metadata robusta, `df_name`; actualizar todas las views.
3. Fase 3: device guard, validación PNG, ingesta única de plots.
4. Fase 4: `PlotImage`/`Clear`, socket privado ventana↔TUI, texturas egui, HiDPI/resize; captura `TxtPlotSpec`, `PlotText` on-demand y render `txtplot` en terminal externo (sin halfblocks).
5. Fase 5: normalización/errores de vistas y consola.
6. Fase 6 y 7: observabilidad, tests E2E, criterios de aceptación de `txtplot`.

## Riesgos y decisiones abiertas

- **IPC de imagen en `--window`**: socket Unix privado es la opción recomendada; alternativa si se quiere menos refactor es OSC/APC privado por el PTY, pero el socket evita base64/parseo frágil. El plan asume socket.
- **Tamaño exacto vs DPI**: el host debe reportar píxeles físicos (factor de escala egui) y el server pedir ese tamaño a R; sin esto el PNG se estira y pierde nitidez.
- **Memoria**: limitar texturas cacheadas (solo plot activo + tal vez 1–2 recientes) y no reenviar PNG en cada frame.
- **Compatibilidad**: se permite romper `Dest`/protocolo interno; subir `PROTO_VERSION` y no intentar abrir sesiones viejas con binario nuevo sin aviso.
- **Limitaciones de `txtplot`**: ASCII sin color, sin líneas/múltiples series, sin escalas log, título propio ni layouts `par`; scope v1 solo base `plot` numérico. Un plot no soportado debe informarse y ofrecer export PNG, no fingir fidelidad.
- **Dependencia `txtplot`**: paquete CRAN R puro (depende de `Matrix`), requiere que esté instalado en el R del kernel; detectar al iniciar y no auto-instalar en silencio.
- **Shadow wrapper de `plot`**: instalar en globalenv puede no interceptar `graphics::plot(...)` explícito ni métodos S3 no numéricos; esos casos quedan `unsupported`. El wrapper debe delegar siempre en el plot original y no contaminar la consola.
- **Tamaño de spec**: vectores muy grandes en RDS por plot pueden ocupar disco; limpiar specs al borrar/clear plots y considerar límite/truncado o marcar `unsupported` si supera un umbral.
