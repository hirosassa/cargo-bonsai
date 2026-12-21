use std::io::{self, Write};
use std::process::ExitCode;

use cargo_bonsai::cargo_build::{self, BuildError, TimeOptions};
use cargo_bonsai::cargo_tree::{self, RunError, TreeOptions};
use cargo_bonsai::cargo_why::{self, WhyError, WhyOptions};
use cargo_bonsai::report::{render_chain, render_timings, render_why};
use cargo_bonsai::symbols;
use cargo_bonsai::timings;
use cargo_bonsai::tree::{self, ParseError};
use cargo_bonsai::why_live;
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
    /// Show per-crate compile times of a clean build
    Time {
        /// How many of the slowest crates to list
        #[arg(long, default_value_t = 20)]
        top: usize,
        #[command(flatten)]
        options: TimeOptions,
    },
    /// Show the reference chain that keeps a symbol in the linked binary
    Why {
        /// Part of the symbol's demangled name, e.g. `serde_json::de::from_str`
        symbol: String,
        #[command(flatten)]
        options: WhyOptions,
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
    #[error(transparent)]
    Build(#[from] BuildError),
    #[error(transparent)]
    Timings(#[from] timings::ParseError),
    #[error(transparent)]
    Why(#[from] WhyError),
    #[error(transparent)]
    Symbols(#[from] symbols::Error),
    #[error(transparent)]
    Linker(#[from] why_live::ParseError),
    #[error(transparent)]
    Pick(#[from] symbols::PickError),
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
        Command::Time { top, options } => {
            let html = cargo_build::run(&options)?;
            Ok(render_timings(&timings::parse(&html)?, top))
        }
        Command::Why { symbol, options } => {
            cargo_why::ensure_supported()?;
            let built = cargo_why::build(&options)?;
            let picked = symbols::pick(symbols::find(&built.read()?, &symbol)?, &symbol)?;
            let report = cargo_why::linker_report(&options, &built, &picked.name)?;
            Ok(render_why(&why_live::parse(&report)?))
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
