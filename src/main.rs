use std::io::{self, Write};
use std::process::ExitCode;

use cargo_bonsai::cargo_tree::{self, RunError, TreeOptions};
use cargo_bonsai::report::render_chain;
use cargo_bonsai::tree::{self, ParseError};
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
        #[arg(value_name = "CRATE")]
        krate: String,
        feature: String,
        #[command(flatten)]
        tree: TreeOptions,
    },
}

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error(transparent)]
    Run(#[from] RunError),
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error(transparent)]
    Explain(#[from] tree::Error),
}

fn run(cmd: Command) -> Result<String, CliError> {
    match cmd {
        Command::Features {
            krate,
            feature,
            tree: options,
        } => {
            let text = cargo_tree::run(&krate, &options)?;
            let graph = tree::parse(&text)?;
            let chain = tree::explain(&graph, &krate, &feature)?;
            Ok(render_chain(&chain))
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
