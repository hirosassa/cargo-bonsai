use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use cargo_bonsai::feature_chain::{self, explain};
use cargo_bonsai::metadata::{self, LoadError};
use cargo_bonsai::report::render_chain;
use clap::{Args, Parser, Subcommand};

/// Invoked as `cargo bonsai ...`; cargo passes `bonsai` as the first argument.
#[derive(Parser)]
#[command(name = "cargo", bin_name = "cargo")]
enum Cargo {
    Bonsai(Bonsai),
}

#[derive(Args)]
#[command(version, about)]
struct Bonsai {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Explain why a crate feature is enabled
    Features {
        /// Crate name, or `name@version` when several versions exist
        package: String,
        feature: String,
        #[arg(long)]
        manifest_path: Option<PathBuf>,
    },
}

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error(transparent)]
    Load(#[from] LoadError),
    #[error(transparent)]
    Feature(#[from] feature_chain::Error),
}

fn run(cmd: Command) -> Result<String, CliError> {
    match cmd {
        Command::Features {
            package,
            feature,
            manifest_path,
        } => {
            let metadata = metadata::load(manifest_path.as_deref())?;
            let graph = metadata::build_graph(&metadata)?;
            let id = graph.resolve(&package)?;
            let chain = explain(&graph, &id, &feature)?;
            Ok(render_chain(&id, &feature, &chain))
        }
    }
}

fn main() -> ExitCode {
    let Cargo::Bonsai(args) = Cargo::parse();
    let result = run(args.command)
        .map_err(|e| e.to_string())
        .and_then(|output| {
            io::stdout()
                .lock()
                .write_all(output.as_bytes())
                .map_err(|e| format!("failed to write to stdout: {e}"))
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            // stderr is the last-resort channel: if even that fails there is nothing left to do.
            #[expect(
                clippy::let_underscore_must_use,
                reason = "no channel remains to report a stderr write failure"
            )]
            let _ = writeln!(io::stderr(), "error: {message}");
            ExitCode::FAILURE
        }
    }
}
