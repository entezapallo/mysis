use anyhow::Result;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match mysis::cli::parse(&args)? {
        mysis::cli::Command::Server => mysis::server::daemon::run_server(),
        mysis::cli::Command::Window { dir } => mysis::window::run_window(dir),
        mysis::cli::Command::Attach {
            dir,
            workspace,
            file,
        } => {
            if let Some(dir) = dir {
                std::env::set_current_dir(&dir)?;
            }
            mysis::client::run_client(workspace, file)
        }
        mysis::cli::Command::Launch {
            dir,
            workspace,
            preset,
            title,
            terminal,
            file,
        } => mysis::cli::run_launch(dir, workspace, preset, title, terminal, file),
        mysis::cli::Command::Ls { json } => mysis::cli::run_ls(json),
        mysis::cli::Command::Kill { dir, force } => mysis::cli::run_kill(dir, force),
        mysis::cli::Command::Help => {
            print!("{}", mysis::cli::HELP);
            Ok(())
        }
        mysis::cli::Command::Version => {
            println!("mysis {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
    }
}
