//! Vistas del server: estado y render de cada tipo de panel.

pub mod console;
pub mod dataviewer;
pub mod debug;
pub mod diagnostics;
pub mod env;
pub mod files;
pub mod graveyard;
pub mod help;
pub mod history;
pub mod jobs;
pub mod packages;
pub mod plots;
pub mod terminal;
pub mod viewer;

pub use console::ConsoleState;
pub use dataviewer::{DataMode, DataViewerState};
pub use debug::DebugState;
pub use env::EnvState;
pub use files::FilesState;
pub use graveyard::GraveyardState;
pub use help::HelpState;
pub use history::HistoryState;
pub use jobs::JobsState;
pub use packages::PackagesState;
pub use plots::PlotStore;
pub use terminal::TerminalState;
pub use viewer::ViewerState;

use std::path::Path;

use crate::core::editor::EditorState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewTag {
    Editor,
    Console,
    Plots,
    Environment,
    Files,
    Terminal,
    History,
    Help,
    Packages,
    DataViewer,
    Viewer,
    Graveyard,
    Diagnostics,
    Debug,
    Jobs,
}

pub struct View {
    pub id: u64,
    pub kind: ViewKind,
}

pub enum ViewKind {
    Editor(Box<EditorState>),
    Console,
    Plots,
    Environment,
    Files(FilesState),
    Terminal(TerminalState),
    History,
    Help,
    Packages,
    DataViewer,
    Viewer,
    Graveyard,
    Diagnostics,
    Debug,
    Jobs,
}

impl ViewKind {
    pub fn tag(&self) -> ViewTag {
        match self {
            ViewKind::Editor(_) => ViewTag::Editor,
            ViewKind::Console => ViewTag::Console,
            ViewKind::Plots => ViewTag::Plots,
            ViewKind::Environment => ViewTag::Environment,
            ViewKind::Files(_) => ViewTag::Files,
            ViewKind::Terminal(_) => ViewTag::Terminal,
            ViewKind::History => ViewTag::History,
            ViewKind::Help => ViewTag::Help,
            ViewKind::Packages => ViewTag::Packages,
            ViewKind::DataViewer => ViewTag::DataViewer,
            ViewKind::Viewer => ViewTag::Viewer,
            ViewKind::Graveyard => ViewTag::Graveyard,
            ViewKind::Diagnostics => ViewTag::Diagnostics,
            ViewKind::Debug => ViewTag::Debug,
            ViewKind::Jobs => ViewTag::Jobs,
        }
    }

    pub fn title(&self) -> String {
        match self {
            ViewKind::Editor(e) => e.title(),
            ViewKind::Console => "Console".into(),
            ViewKind::Plots => "Plots".into(),
            ViewKind::Environment => "Environment".into(),
            ViewKind::Files(f) => format!("Files · {}", f.display_dir()),
            ViewKind::Terminal(t) => t.title(),
            ViewKind::History => "History".into(),
            ViewKind::Help => "Help".into(),
            ViewKind::Packages => "Packages".into(),
            ViewKind::DataViewer => "Data Viewer".into(),
            ViewKind::Viewer => "Viewer".into(),
            ViewKind::Graveyard => "Graveyard".into(),
            ViewKind::Diagnostics => "Diagnostics".into(),
            ViewKind::Debug => "Debug".into(),
            ViewKind::Jobs => "Jobs".into(),
        }
    }
}

/// Escapa texto para meterlo entre comillas dobles en código R.
pub fn r_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Literal R entre comillas para un path.
pub fn r_string_literal(path: &Path) -> String {
    r_escape(&path.display().to_string())
}
