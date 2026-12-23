//! E2E con Ark real. Requiere `MYSIS_IT=1` y el binario de Ark.
//! `MYSIS_IT=1 MYSIS_ARK=/home/jcaro/mysis/ark cargo test --test ark -- --nocapture`

mod common;

use std::time::Duration;

use common::*;
use mysis::server::protocol::{ComputeContext, KeyCode, Request, Response};

fn it_enabled() -> bool {
    std::env::var("MYSIS_IT").as_deref() == Ok("1")
}

fn ark_env() -> Vec<(&'static str, String)> {
    let ark = std::env::var("MYSIS_ARK").unwrap_or_else(|_| "/home/jcaro/mysis/ark".into());
    vec![("MYSIS_ARK", ark)]
}

#[test]
fn ark_executes_and_updates_env() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-exec", &ark_env());
    let mut c = env.connect();

    send(&mut c, Request::Run { code: "1+1".into() });
    assert!(
        read_until_patch_with(&mut c, "[1] 2", Duration::from_secs(90)),
        "Ark no devolvió [1] 2"
    );

    send(&mut c, Request::Run { code: "x <- 42".into() });
    let info = env
        .wait_for(Duration::from_secs(60), |i| i.env_rows > 0)
        .expect("Environment no se refrescó");
    assert!(info.env_rows > 0);
    assert!(!info.busy);
}

#[test]
fn ark_collects_plots() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-plot", &ark_env());
    let mut c = env.connect();
    send(&mut c, Request::Run { code: "plot(1:10)".into() });
    let info = env
        .wait_for(Duration::from_secs(90), |i| i.plots > 0)
        .expect("no llegó ningún plot");
    assert!(info.plots >= 1);
}

#[test]
fn ark_compute_returns_text_df_and_plot() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-compute", &ark_env());
    let mut c = env.connect();

    // Texto: el summary se acumula en `text`.
    send(
        &mut c,
        Request::Compute {
            expr: "summary(mtcars$mpg)".into(),
            context: ComputeContext::default(),
        },
    );
    let Some(Response::Computed(r)) = read_until_response(&mut c, Duration::from_secs(90), |m| {
        matches!(m, Response::Computed(_))
    }) else {
        panic!("no llegó Computed para el summary");
    };
    assert!(r.text.contains("Min."), "texto inesperado: {:?}", r.text);
    assert_eq!(r.info, "ok");
    assert!(r.plot_base64.is_none());

    // df_name: asignar un data frame lo reporta.
    send(
        &mut c,
        Request::Compute {
            expr: "df <- mtcars".into(),
            context: ComputeContext::default(),
        },
    );
    let Some(Response::Computed(r)) = read_until_response(&mut c, Duration::from_secs(90), |m| {
        matches!(m, Response::Computed(_))
    }) else {
        panic!("no llegó Computed para la asignación");
    };
    assert_eq!(r.df_name.as_deref(), Some("df"));
    assert_eq!(r.info, "ok");

    // Plotting: el PNG viaja en el mismo response.
    send(
        &mut c,
        Request::Compute {
            expr: "plot(mtcars$mpg)".into(),
            context: ComputeContext::default(),
        },
    );
    let Some(Response::Computed(r)) = read_until_response(&mut c, Duration::from_secs(90), |m| {
        matches!(m, Response::Computed(_))
    }) else {
        panic!("no llegó Computed para el plot");
    };
    let png = r.plot_base64.expect("el plot no vino en el response");
    assert!(!png.is_empty());
}

#[test]
fn ark_compute_renders_plot_at_exact_size() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-compute-plot", &ark_env());
    let mut c = env.connect();
    send(
        &mut c,
        Request::Compute {
            expr: "plot(mtcars$mpg)".into(),
            context: ComputeContext {
                plot_size: Some((320, 200)),
                ..Default::default()
            },
        },
    );
    let Some(Response::Computed(r)) = read_until_response(&mut c, Duration::from_secs(90), |m| {
        matches!(m, Response::Computed(_))
    }) else {
        panic!("no llegó Computed para el plot");
    };
    let png = r.plot_base64.expect("el plot no vino en el response");
    let bytes = mysis::core::plot::decode_png(&png).expect("PNG inválido");
    assert_eq!(&bytes[1..4], b"PNG");
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    assert_eq!((width, height), (320, 200), "el plot no salió al tamaño pedido");
}

#[test]
fn ark_plot_selected_returns_png_at_size() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-plotselected", &ark_env());
    let mut c = env.connect();
    send(
        &mut c,
        Request::Run {
            code: "library(ggplot2); p <- ggplot(mtcars, aes(mpg, wt)) + geom_point()"
                .into(),
        },
    );
    // Esperar a que el kernel termine de definir `p` (Environment refresca).
    env.wait_for(Duration::from_secs(90), |i| i.env_rows > 0 && !i.busy)
        .expect("el kernel no terminó de definir p");
    send(
        &mut c,
        Request::PlotSelected {
            obj_name: "p".into(),
            width: 320,
            height: 200,
        },
    );
    let Some(Response::PlotRendered(r)) = read_until_response(&mut c, Duration::from_secs(90), |m| {
        matches!(m, Response::PlotRendered(_))
    }) else {
        panic!("no llegó PlotRendered");
    };
    assert_eq!(r.title, "p");
    assert!(r.png_base64.len() > 100, "PNG vacío");
}

#[test]
fn ark_interrupt_returns_idle() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-int", &ark_env());
    let mut c = env.connect();
    send(&mut c, Request::Run { code: "Sys.sleep(30)".into() });
    let _ = env.wait_for(Duration::from_secs(60), |i| i.busy);
    send(&mut c, Request::Interrupt);
    let info = env
        .wait_for(Duration::from_secs(60), |i| !i.busy)
        .expect("el kernel siguió busy tras interrumpir");
    assert!(!info.busy);
}

#[test]
fn ark_lsp_connects_and_completes() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-lsp", &ark_env());
    let mut c = env.connect();
    // El LSP arranca con el kernel (primer código ejecutado).
    send(&mut c, Request::Run { code: "x <- 1".into() });
    assert!(
        read_until_patch_with(&mut c, "LSP de Ark conectado", Duration::from_secs(90)),
        "el LSP de Ark no se conectó"
    );
    // Escribir un prefijo y pedir completion (F2) en el editor.
    send(&mut c, Request::Input(common::key(KeyCode::Char('i'))));
    for ch in ['m', 'e', 'a'] {
        send(&mut c, Request::Input(common::key(KeyCode::Char(ch))));
    }
    send(&mut c, Request::Input(common::key(KeyCode::F(2))));
    assert!(
        read_until_patch_with(&mut c, "Completion", Duration::from_secs(60)),
        "no apareció el popup de completion"
    );
    send(&mut c, Request::Input(common::key(KeyCode::Esc)));
}

#[test]
fn ark_lsp_reports_diagnostics() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-lsp-diag", &ark_env());
    let path = env.dir.join("bad.R");
    std::fs::write(&path, "x <- (\n").unwrap();
    let mut c = env.connect();
    send(&mut c, Request::Run { code: "1+1".into() });
    assert!(
        read_until_patch_with(&mut c, "LSP de Ark conectado", Duration::from_secs(90)),
        "el LSP de Ark no se conectó"
    );
    send(
        &mut c,
        Request::OpenFile {
            path: path.display().to_string(),
        },
    );
    let info = env
        .wait_for(Duration::from_secs(60), |i| i.diagnostics > 0)
        .expect("no llegó ningún diagnóstico del LSP");
    assert!(info.diagnostics > 0);
}

#[test]
fn ark_lsp_hovers_symbol() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-lsp-hover", &ark_env());
    let mut c = env.connect();
    send(&mut c, Request::Run { code: "1+1".into() });
    assert!(
        read_until_patch_with(&mut c, "LSP de Ark conectado", Duration::from_secs(90)),
        "el LSP de Ark no se conectó"
    );
    send(&mut c, Request::Input(common::key(KeyCode::Char('i'))));
    for ch in ['m', 'e', 'a', 'n'] {
        send(&mut c, Request::Input(common::key(KeyCode::Char(ch))));
    }
    // Insert -> Normal, luego K (hover).
    send(&mut c, Request::Input(common::key(KeyCode::Esc)));
    send(&mut c, Request::Input(common::key(KeyCode::Char('K'))));
    assert!(
        read_until_patch_with(&mut c, "Hover", Duration::from_secs(60)),
        "no apareció el popup de hover"
    );
    send(&mut c, Request::Input(common::key(KeyCode::Esc)));
}

#[test]
fn ark_dataviewer_opens_from_environment() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-dataviewer", &ark_env());
    let mut c = env.connect();
    send(
        &mut c,
        Request::Run {
            code: "df <- data.frame(a = 1:3, b = c(\"x\", \"y\", \"z\"))".into(),
        },
    );
    env.wait_for(Duration::from_secs(90), |i| i.env_rows > 0)
        .expect("Environment no se refrescó");
    // Alt+e enfoca Environment y `v` abre el Data Viewer del primer objeto.
    send(&mut c, Request::Input(common::alt(KeyCode::Char('e'))));
    send(&mut c, Request::Input(common::key(KeyCode::Char('v'))));
    assert!(
        read_until_patch_with(&mut c, "df · data", Duration::from_secs(60)),
        "no se abrió el Data Viewer"
    );
}

#[test]
fn ark_browser_prompt_accepts_commands() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-browser", &ark_env());
    let mut c = env.connect();
    send(
        &mut c,
        Request::Run {
            code: "f <- function() { x <- 1; browser(); x + 1 }; f()".into(),
        },
    );
    // En `--session-mode console` el prompt de browser() no va por stdin:
    // aparece en la consola y se responde con un execute más (`c`).
    assert!(
        read_until_patch_with(&mut c, "Called from:", Duration::from_secs(60)),
        "no apareció el prompt de browser()"
    );
    // Foco a la consola (`:console`) y responder `c` (continuar).
    common::cmd(&mut c, "console");
    send(&mut c, Request::Input(common::key(KeyCode::Char('i'))));
    send(&mut c, Request::Input(common::key(KeyCode::Char('c'))));
    send(&mut c, Request::Input(common::key(KeyCode::Enter)));
    assert!(
        read_until_patch_with(&mut c, "[1] 2", Duration::from_secs(60)),
        "el browser no continuó"
    );
}

#[test]
fn ark_packages_view_lists_installed() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-packages", &ark_env());
    let mut c = env.connect();
    send(&mut c, Request::Run { code: "1+1".into() });
    assert!(
        read_until_patch_with(&mut c, "[1] 2", Duration::from_secs(90)),
        "Ark no arrancó"
    );
    send(&mut c, Request::Input(common::alt(KeyCode::Char('p'))));
    send(&mut c, Request::Input(common::key(KeyCode::Char('r'))));
    assert!(
        read_until_patch_with(&mut c, "base", Duration::from_secs(90)),
        "Packages no listó los instalados"
    );
}

#[test]
fn ark_help_opens_for_topic() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-help", &ark_env());
    let mut c = env.connect();
    send(&mut c, Request::Run { code: "1+1".into() });
    assert!(
        read_until_patch_with(&mut c, "[1] 2", Duration::from_secs(90)),
        "Ark no arrancó"
    );
    // Foco a la consola y escribir ?mean.
    common::cmd(&mut c, "console");
    send(&mut c, Request::Input(common::key(KeyCode::Char('i'))));
    for ch in "?mean".chars() {
        send(&mut c, Request::Input(common::key(KeyCode::Char(ch))));
    }
    send(&mut c, Request::Input(common::key(KeyCode::Enter)));
    assert!(
        read_until_patch_with(&mut c, "mean(x", Duration::from_secs(60)),
        "Help no mostró el tema"
    );
}

#[test]
fn ark_help_plot_has_content() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-help-plot", &ark_env());
    let mut c = env.connect();
    send(&mut c, Request::Run { code: "1+1".into() });
    assert!(
        read_until_patch_with(&mut c, "[1] 2", Duration::from_secs(90)),
        "Ark no arrancó"
    );
    common::cmd(&mut c, "console");
    send(&mut c, Request::Input(common::key(KeyCode::Char('i'))));
    for ch in "?plot".chars() {
        send(&mut c, Request::Input(common::key(KeyCode::Char(ch))));
    }
    send(&mut c, Request::Input(common::key(KeyCode::Enter)));
    let text = read_until_patch(&mut c, Duration::from_secs(60), |t| t.contains("scatterplot"))
        .expect("Help no mostró plot()");
    // Sin overstrike de Rd2txt (`_\b`), que la vista no interpreta.
    assert!(!text.contains('\u{8}'), "quedó overstrike en Help: {text:?}");
}

#[test]
fn ark_help_call_goes_to_help_view() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-help-call", &ark_env());
    let mut c = env.connect();
    send(&mut c, Request::Run { code: "1+1".into() });
    assert!(
        read_until_patch_with(&mut c, "[1] 2", Duration::from_secs(90)),
        "Ark no arrancó"
    );
    common::cmd(&mut c, "console");
    send(&mut c, Request::Input(common::key(KeyCode::Char('i'))));
    for ch in "help(plot)".chars() {
        send(&mut c, Request::Input(common::key(KeyCode::Char(ch))));
    }
    send(&mut c, Request::Input(common::key(KeyCode::Enter)));
    // Junta patches hasta ver el contenido de la ayuda.
    let mut all = String::new();
    let mut found = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if let Some(t) = read_until_patch(&mut c, Duration::from_secs(2), |_| true) {
            all.push_str(&t);
            if all.contains("scatterplot") {
                found = true;
                break;
            }
        }
    }
    assert!(found, "help(plot) no mostró contenido: {all:?}");
    assert!(
        !all.contains("starting httpd"),
        "help(plot) ejecutó R en vez de abrir la vista Help"
    );
}

#[test]
fn ark_dap_stops_at_breakpoint() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let env = TestEnv::with_env("ark-dap", &ark_env());
    let path = env.dir.join("dbg.R");
    std::fs::write(&path, "f <- function(x) {\n  y <- x + 1\n  y * 2\n}\nf(3)\n").unwrap();
    let mut c = env.connect();
    // El DAP arranca con el kernel, igual que el LSP.
    send(&mut c, Request::Run { code: "1+1".into() });
    assert!(
        read_until_patch_with(&mut c, "DAP de Ark conectado", Duration::from_secs(90)),
        "el DAP de Ark no se conectó"
    );
    send(
        &mut c,
        Request::OpenFile {
            path: path.display().to_string(),
        },
    );
    // Esperar el primer render del editor nuevo: sin layout, las flechas no mueven.
    assert!(
        read_until_patch_with(&mut c, "dbg.R", Duration::from_secs(30)),
        "el editor no se renderizó"
    );
    // Breakpoint en la línea 3 (`y * 2`) con F9.
    send(&mut c, Request::Input(common::key(KeyCode::Down)));
    send(&mut c, Request::Input(common::key(KeyCode::Down)));
    send(&mut c, Request::Input(common::key(KeyCode::F(9))));
    // Esperar la respuesta de setBreakpoints: el DAP va por TCP y `source()`
    // por ZMQ, sin orden entre sí.
    assert!(
        read_until_patch_with(&mut c, "DAP breakpoints dbg.R", Duration::from_secs(30)),
        "setBreakpoints no respondió"
    );
    // `source()` da srcrefs del archivo, que es como Ark mapea breakpoints.
    send(
        &mut c,
        Request::Run {
            code: format!("source(\"{}\")", path.display()),
        },
    );
    assert!(
        read_until_patch_with(&mut c, "DEBUG", Duration::from_secs(90)),
        "no se detuvo en el breakpoint"
    );
    // Panel Debug y continuar.
    send(&mut c, Request::Input(common::alt(KeyCode::Char('b'))));
    send(&mut c, Request::Input(common::key(KeyCode::Char('c'))));
    // El panel Debug tapa la consola, así que se verifica por el estado del
    // kernel: si el `c` llegó a R, la ejecución termina y vuelve a idle.
    env.wait_for(Duration::from_secs(90), |i| i.kernel == "idle" && !i.busy)
        .expect("no continuó tras el breakpoint");
}
