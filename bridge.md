# bridge.md: Arquitectura R <-> Rust TUI (Computo + Plotting)

## Objetivo

Conectar el kernel R (Ark) con la TUI de Mysis para que **R calcule** y **Rust muestre** resultados. El diseño se basa en **un único endpoint de ejecución** (`Compute`) que absorbe todo el resto, más un endpoint de plotting controlado.

Se elimina la proliferación de endpoints sueltos (`FitModel`, `Summarize`) para evitar la superficie de bugs que mencionaste. Todo fluye por `Compute`.

---

## 1. Endpoints definitivos (en `src/server/protocol.rs`)

| Endpoint | Request | Response | Qué cubre |
|---|---|---|---|
| **Compute** | `Compute { expr: String, context: ComputeContext }` | `ComputeResult { text: String, plot_base64: Option<String>, df_name: Option<String>, info: String }` | **El único endpoint de ejecución.** Cubre: ajustar modelos, resumir objetos, cualquier expresión R arbitraria. El `context` le pasa al kernel información de qué panel del TUI está activo. El response trae: `text` (output de print/cat/summary), `plot_base64` (si el código R generó un gráfico), `df_name` (nombre de un data frame creado), `info` (metadata libre). |
| **PlotSelected** *(opcional, para casos puros de plot)* | `PlotSelected { obj_name: String, width: u32, height: u32 }` | `PlotResult { png_base64: String, title: String }` | Solo si necesitás un plot rápido sin todo el paquete `Compute`. Pide al kernel que genere un gráfico al tamaño exacto (`width`×`height`) y devuelve PNG base64. La mayoría de los casos usarán `Compute` en su lugar. |
| **ComputeContext** *(struct nuevo)* | - | - | Permite que las acciones sean "contexto-dependientes". Atributos: `view_tag`, `selection`, `workspace`, `cursor_pos`, `extra`. |

**Por qué un solo endpoint (`Compute`) resuelve lo que fallaba antes:**
- No hay endpoints fantasmas (`FitModel` suelto, `Summarize` suelto).
- El bridge (`rbridge::compute(...)`) construye el string `expr` sobre la marcha con `sprintf`/format o strings concatenados. Eso ya es "metaprogramming" suficiente y no requiere cambiar la arquitectura cada vez que querés una operación nueva.
- El kernel R recibe código sintácticamente correcto; el TUI no tiene que interpretar resultados parciales.

---

## 2. Módulos del bridge (responsabilidades)

| Módulo | Archivo | Responsabilidad |
|---|---|---|
| **Protocol API** | `src/server/protocol.rs` | Define `enum Request/Response`, `ComputeResult`, `ComputeContext`, `PlotResult`. Es la "firma" de los mensajes. Nada de lógica de ejecución. |
| **Session Handler** | `src/server/session.rs` (matcher de requests) | Recibe un `Request`, llama `ensure_kernel()`, ejecuta el código R por el canal zmq existente, lee los eventos `KernelEvent` (resultados, plots, data frames) y construye el `Response` correspondiente. **No sabe cómo se muestra**, solo qué devolvió R. |
| **R Bridge** | `src/rbridge/mod.rs` (nuevo) | **La capa de esconder la complejidad.** Cada función toma parámetros limpios y devuelve resultados "desenrollados".<br>• `compute(expr: String, context: ComputeContext) → ComputeResult` <br>• `plot_selected(obj_name: String, width: u32, height: u32) → PlotResult` <br>• Internamente construyen el `Request` correspondiente y despachan al session handler.<br>• El resto del código (TUI, cliente) llama a estas funciones y no toca zmq ni serialización. |
| **Vista TUI / Consumidores** | `src/server/views/console.rs` (reutilizar) o `src/server/views/results.rs` (nuevo) | Desempaquetan `ComputeResult` y muestran lo pertinente:<br>• **Writing**: muestra el `text` en un área scrollable.<br>• **DatastructTui**: usa `df_name` para mantener el nombre del modelo/data frame activo; usa `info` o parte de `text` para mostrar un resumen.<br>• **Plotting**: decodifica `plot_base64` con `image::load_from_memory` y muestra el gráfico en la TUI. Si se usó `PlotSelected`, la imagen ya tiene el tamaño exacto del panel (no hay escalado sorpresivo). |

---

## 3. Flujo típico: Ajustar modelo + mostrar plot

1. **TUI**: El usuario preciona "Fit model" en la vista Files o escribe `:compute "summary(mtcars)"` en la consola.
2. **R Bridge**: `rbridge::compute(expr, context)` donde `expr` es un string tipo:
   ```r
   "library(ggplot2); df <- mtcars; fit <- lm(mpg ~ cyl, data=df); print(summary(fit)); g <- ggplot(df, aes(cyl, mpg)) + geom_point(); g"
   ```
   (O el bridge lo construye con `sprintf`/format, pero el TUI llama a la función sola.)
3. **Session handler** envía el `Request::Compute` al kernel R por zmq.
4. **Kernel R** ejecuta las líneas al hilo, devuelve:
   - `text`: el print del summary (muestra después en la TUI).
   - `plot_base64`: si el último comando fue un ggplot, el PNG del gráfico.
   - `df_name`: "mtcars" (por si después hay otro cálculo).
5. **R Bridge** desempaqueta y devuelve al TUI: `{ text: "...", plot_base64: "iVBOR...", df_name: "mtcars" }`.
6. **TUI**: Muestra el texto en la zona de resumen y el plot en la zona de plots. Guarda `df_name` en `active_model` para futuros cálculos.

**Nota sobre el plot**: Si el código R incluye un gráfico, este sale en `plot_base64`. Si el usuario quiere un plot a tamaño específico, el bridge construye el código R con `png(width=W, height=H)` antes de enviar el `expr`. Así el plot sale al tamaño exacto del panel, sin estiramiento de una resolución fija 20×40.

---

## 4. Por qué esto resuelve lo que decís

| Problema | Solución con este diseño |
|---|---|
| `fitmodel` suelto y "no va" | Se integra en `compute`. Ya no hay endpoints fantasmas. |
| "Undefined behavior" al mezclar plot y datos | Un solo endpoint (`Compute`) devuelve ambos en el mismo response acorde. El bridge los separa y el TUI los muestra en lugares distintos. |
| Falta de `writing`, `datastructTui`, etc. | Ahora son componentes consumidores del response, no endpoints fantasmas. `writing` = `text`, `datastructTui` = `df_name` + `model_summary`, `plotting` = `plot_base64`. |
| LLMs que se pierden | El API es chico: `compute(expr, context) → ComputeResult`. Le podés pasar al LLM un prompt y él te escribe el bridge o la vista correspondiente sin romper la estructura. |

---

## 5. Resumen de cambios clave

- **Un solo endpoint de ejecución**: `Compute`. Absorbe `FitModel`, `Summarize`, cualquier expresión R.
- **`ComputeContext`**: paso de contexto desde el TUI al kernel (qué panel está activo, qué objeto seleccionado).
- **Response estructurado**: `text` (writing), `plot_base64` (plotting), `df_name` (datastructTui), `info` (metadato libre).
- **Bridge `rbridge/mod.rs`**: esconde la serialización zmq/Postcard; el resto del código llama a funciones tipo `rbridge::compute(...)`.
- **Vistas TUI**: consumen el response desempaquetado; no saben nada de zmq ni de R, solo muestran texto e imágenes.
- **`PlotSelected`**: endpoint opcional para plots rápidos con tamaño controlado; la mayoría usará `Compute`.

---