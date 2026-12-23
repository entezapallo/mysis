//! Puente R ↔ Rust: esconde el código R y el metadata que viajan por el kernel.
//!
//! El resto del server no arma strings de R ni parsea archivos de salida: llama
//! a `compute_code`, `plot_code` y `parse_meta`, y recibe resultados ya
//! desenrollados (`ComputeResult` / `PlotResult`).

use std::path::Path;

use base64::Engine as _;

use crate::server::protocol::{ComputeContext, ComputeResult};

/// Código R para un `Compute`: evalúa `expr`, captura su salida y deja en
/// `meta_path`: `df_name`, estado y el texto producido (en ese orden). Si hay
/// `plot_path`, los gráficos se dibujan en un PNG de tamaño exacto.
const COMPUTE_TEMPLATE: &str = r#"local({
  .mysis_file <- __PATH__
  .mysis_plot <- __PLOT__
  __PLOT_OPEN__
  .mysis_df <- ""
  .mysis_status <- "ok"
  .mysis_text <- character()
  .mysis_write <- function() {
    tryCatch({
      con <- file(.mysis_file, open = "wt")
      on.exit(close(con), add = TRUE)
      writeLines(.mysis_df, con)
      writeLines(gsub("[\r\n]+", " ", .mysis_status), con)
      writeLines(.mysis_text, con)
    }, error = function(e) NULL)
  }
  on.exit(.mysis_write(), add = TRUE)
  .mysis_status <- tryCatch({
    .mysis_expr <- parse(text = __EXPR__)
    .mysis_text <- capture.output({
      .mysis_val <- withVisible(eval(.mysis_expr, envir = globalenv()))
      if (inherits(.mysis_val$value, "data.frame")) {
        .mysis_df <- paste(deparse(.mysis_expr[[length(.mysis_expr)]]), collapse = "")
        if (grepl("<-", .mysis_df)) .mysis_df <- trimws(sub("<-.*$", "", .mysis_df))
        if (!grepl("^[A-Za-z.][A-Za-z0-9._]*$", .mysis_df)) .mysis_df <- ""
      }
      if (.mysis_val$visible) print(.mysis_val$value)
    })
    "ok"
  }, error = function(e) paste0("error: ", conditionMessage(e)))
})"#;

/// Código R para `PlotSelected`: re-renderiza `obj_name` en un PNG del tamaño
/// exacto del panel.
const PLOT_TEMPLATE: &str = r#"local({
  .mysis_file <- __PATH__
  .mysis_obj <- get(__OBJ__, envir = globalenv())
  grDevices::png(.mysis_file, width = __WIDTH__, height = __HEIGHT__, res = 96)
  on.exit(grDevices::dev.off(), add = TRUE)
  print(.mysis_obj)
})"#;

/// Literal R entre comillas dobles, escapando también saltos de línea y tabs
/// (una expresión R multilínea no puede viajar cruda dentro del literal).
pub fn r_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Arma el `expr` que corre el kernel para un `Compute`.
pub fn compute_code(
    expr: &str,
    context: &ComputeContext,
    meta_path: &Path,
    plot_path: Option<&Path>,
) -> String {
    let (plot_literal, plot_open) = match (plot_path, context.plot_size) {
        (Some(path), Some((w, h))) if w > 0 && h > 0 => (
            r_literal(&path.display().to_string()),
            format!(
                r#"grDevices::png(.mysis_plot, width = {}, height = {}, res = 96)
  on.exit(tryCatch(grDevices::dev.off(), error = function(e) NULL), add = TRUE)"#,
                w, h
            ),
        ),
        _ => ("NULL".to_string(), String::new()),
    };
    COMPUTE_TEMPLATE
        .replace("__PATH__", &r_literal(&meta_path.display().to_string()))
        .replace("__EXPR__", &r_literal(expr))
        .replace("__PLOT__", &plot_literal)
        .replace("__PLOT_OPEN__", &plot_open)
}

/// Arma el `expr` que corre el kernel para un `PlotSelected`.
pub fn plot_code(obj_name: &str, width: u32, height: u32, png_path: &Path) -> String {
    PLOT_TEMPLATE
        .replace("__PATH__", &r_literal(&png_path.display().to_string()))
        .replace("__OBJ__", &r_literal(obj_name))
        .replace("__WIDTH__", &width.max(1).to_string())
        .replace("__HEIGHT__", &height.max(1).to_string())
}

/// Re-render de un plot existente al tamaño exacto del panel. Usa el display
/// list (`recordPlot`/`replayPlot`) y cae a `dev.copy` si el device no lo
/// soporta. Termina en `invisible` para no ensuciar la consola.
pub fn rerender_code(png_path: &Path, width: u32, height: u32) -> String {
    let path = r_literal(&png_path.display().to_string());
    format!(
        r#"local({{
  f <- {path}
  p <- tryCatch(grDevices::recordPlot(), error = function(e) NULL)
  grDevices::png(f, width = {width}, height = {height}, res = 96)
  on.exit(grDevices::dev.off(), add = TRUE)
  if (!is.null(p)) {{
    tryCatch(grDevices::replayPlot(p), error = function(e) grDevices::dev.copy(which = grDevices::dev.prev()))
  }} else {{
    grDevices::dev.copy(which = grDevices::dev.prev())
  }}
  invisible(NULL)
}})"#
    )
}

/// Lee el metadata que escribe `compute_code`: línea 1 `df_name`, línea 2
/// `info`, resto el texto capturado. Un archivo vacío se interpreta como `ok`.
pub fn parse_meta(text: &str) -> (Option<String>, String, String) {
    let mut lines = text.splitn(3, '\n');
    let df = lines.next().unwrap_or("").trim().to_string();
    let info = lines.next().unwrap_or("").trim().to_string();
    let body = lines.next().unwrap_or("").trim_end_matches('\n').to_string();
    let df_name = if df.is_empty() || df == "NA" {
        None
    } else {
        Some(df)
    };
    let info = if info.is_empty() { "ok".to_string() } else { info };
    (df_name, info, body)
}

/// Ensambla el response final de un `Compute`. `fallback_text` es lo que se
/// alcanzó a capturar por iopub, por si R no llegó a escribir el archivo.
pub fn compute_result(
    fallback_text: String,
    plot_base64: Option<String>,
    meta: &str,
    errored: bool,
) -> ComputeResult {
    let (df_name, info, text) = parse_meta(meta);
    let text = if text.is_empty() { fallback_text } else { text };
    let info = if errored { "error".to_string() } else { info };
    ComputeResult {
        text,
        plot_base64,
        df_name,
        info,
    }
}

/// PNG crudo → base64 estándar.
pub fn encode_png(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_code_escapes_expression() {
        let ctx = ComputeContext::default();
        let code = compute_code(
            "x <- \"hola\"\nprint(x)",
            &ctx,
            Path::new("/tmp/meta.txt"),
            None,
        );
        assert!(code.contains(r#""/tmp/meta.txt""#));
        assert!(code.contains(r#"parse(text = "x <- \"hola\"\nprint(x)")"#));
        // Ningún salto de línea crudo dentro del literal de la expresión.
        assert!(!code.contains("\"x <- \"hola\"\nprint"));
    }

    #[test]
    fn compute_code_opens_exact_plot_device() {
        let ctx = ComputeContext {
            plot_size: Some((640, 480)),
            ..Default::default()
        };
        let code = compute_code(
            "plot(1:10)",
            &ctx,
            Path::new("/tmp/meta.txt"),
            Some(Path::new("/tmp/plot.png")),
        );
        assert!(code.contains(r#".mysis_plot <- "/tmp/plot.png""#));
        assert!(code.contains("width = 640, height = 480"));
        assert!(code.contains("grDevices::dev.off()"));
        // Sin plot_size no se abre ningún device.
        let code = compute_code(
            "plot(1:10)",
            &ComputeContext::default(),
            Path::new("/tmp/meta.txt"),
            Some(Path::new("/tmp/plot.png")),
        );
        assert!(code.contains(".mysis_plot <- NULL"));
        assert!(!code.contains("grDevices::png"));
    }

    #[test]
    fn plot_code_embeds_object_and_size() {
        let code = plot_code("mtcars", 640, 480, Path::new("/tmp/p.png"));
        assert!(code.contains(r#"get("mtcars", envir = globalenv())"#));
        assert!(code.contains("width = 640, height = 480"));
        assert!(code.contains(r#""/tmp/p.png""#));
        // Tamaño cero se normaliza a 1 para no romper el device.
        let code = plot_code("p", 0, 0, Path::new("/tmp/p.png"));
        assert!(code.contains("width = 1, height = 1"));
    }

    #[test]
    fn parse_meta_reads_df_status_and_text() {
        assert_eq!(
            parse_meta("mtcars\nok\n[1] 2\n"),
            (Some("mtcars".into()), "ok".into(), "[1] 2".into())
        );
        assert_eq!(
            parse_meta("\nok\n"),
            (None, "ok".into(), String::new())
        );
        assert_eq!(parse_meta("NA\nok\n"), (None, "ok".into(), String::new()));
        assert_eq!(
            parse_meta("fit\nerror: boom\n"),
            (Some("fit".into()), "error: boom".into(), String::new())
        );
        assert_eq!(parse_meta(""), (None, "ok".into(), String::new()));
        // El texto conserva sus líneas internas.
        assert_eq!(
            parse_meta("df\nok\nlinea uno\nlinea dos\n"),
            (Some("df".into()), "ok".into(), "linea uno\nlinea dos".into())
        );
    }

    #[test]
    fn compute_result_prefers_file_text_and_marks_errors() {
        let r = compute_result("fallback".into(), Some("PNG".into()), "df\nok\nsalida\n", false);
        assert_eq!(r.text, "salida");
        assert_eq!(r.plot_base64.as_deref(), Some("PNG"));
        assert_eq!(r.df_name.as_deref(), Some("df"));
        assert_eq!(r.info, "ok");
        // Sin texto en el archivo, se usa lo capturado por iopub.
        let r = compute_result("fallback".into(), None, "df\nok\n", false);
        assert_eq!(r.text, "fallback");
        let r = compute_result(String::new(), None, "df\nok\ntexto\n", true);
        assert_eq!(r.info, "error");
        assert_eq!(r.text, "texto");
    }

    #[test]
    fn encode_png_roundtrips() {
        let raw = b"\x89PNG ejemplo";
        let encoded = encode_png(raw);
        assert_eq!(crate::core::plot::decode_png(&encoded).unwrap(), raw);
    }

    #[test]
    fn rerender_replays_display_list_and_is_silent() {
        let code = rerender_code(Path::new("/tmp/p.png"), 320, 200);
        assert!(code.contains(r#"f <- "/tmp/p.png""#));
        assert!(code.contains("recordPlot()"));
        assert!(code.contains("replayPlot(p)"));
        assert!(code.contains("width = 320, height = 200"));
        // El valor de dev.copy() no debe llegar visible a la consola.
        assert!(code.contains("invisible(NULL)"));
    }

    #[test]
    fn r_literal_escapes_special_chars() {
        assert_eq!(r_literal("a\"b\\c\nd\te"), r#""a\"b\\c\nd\te""#);
    }
}
