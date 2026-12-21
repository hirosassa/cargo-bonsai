use std::io::{self, Write};
use std::process::ExitCode;

use cargo_bonsai::breakdown::{self, breakdown};
use cargo_bonsai::cargo_build::{self, BuildError, TimeOptions};
use cargo_bonsai::cargo_tree::{self, RunError, TreeOptions};
use cargo_bonsai::cargo_why::{self, WhyError, WhyOptions};
use cargo_bonsai::dep_graph;
use cargo_bonsai::json;
use cargo_bonsai::report::{render_breakdown, render_chain, render_timings, render_why};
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
    /// Print the result as JSON instead of text
    #[arg(long, global = true)]
    json: bool,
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
    /// Show what each direct dependency costs in build time and binary size
    Report {
        /// How many of the costliest dependencies to list
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Binary to size when the selected packages build several
        #[arg(long)]
        bin: Option<String>,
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
    Graph(#[from] breakdown::Error),
    #[error("failed to render JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Pick(#[from] symbols::PickError),
}

fn run(cmd: Command, as_json: bool) -> Result<String, CliError> {
    match cmd {
        Command::Features {
            krate,
            feature,
            tree: options,
        } => {
            let text = cargo_tree::run(&krate, &options)?;
            let graph = tree::parse(&text)?;
            let chain = tree::explain(&graph, &krate, &feature)?;
            if as_json {
                return Ok(json::features(&chain)?);
            }
            Ok(render_chain(&chain))
        }
        Command::Time { top, options } => {
            let html = cargo_build::run(&options)?;
            let timings = timings::parse(&html)?;
            if as_json {
                return Ok(json::time(&timings, top)?);
            }
            Ok(render_timings(&timings, top))
        }
        Command::Report { top, bin, options } => {
            // Cheap checks first: a workspace without `-p` should fail before a full build.
            let graph = dep_graph::parse(&cargo_tree::run_forward(&options.build, false)?)?;
            breakdown::single_root(&graph)?;
            let built = cargo_build::run_for_report(&options, bin.as_deref())?;
            let timings = timings::parse(&built.timings_html)?;
            let sizes = built
                .binary
                .as_deref()
                .map(symbols::sizes_by_crate)
                .transpose()?;
            let result = breakdown(&graph, &timings, sizes.as_ref())?;
            if as_json {
                return Ok(json::report(&result, top)?);
            }
            Ok(render_breakdown(&result, top))
        }
        Command::Why { symbol, options } => {
            cargo_why::ensure_supported()?;
            let built = cargo_why::build(&options)?;
            let picked = symbols::pick(symbols::find(&built.read()?, &symbol)?, &symbol)?;
            let report = cargo_why::linker_report(&options, &built, &picked.name)?;
            let chains = why_live::parse(&report)?;
            if as_json {
                return Ok(json::why(&chains)?);
            }
            Ok(render_why(&chains))
        }
    }
}

fn main() -> ExitCode {
    let Cargo::Bonsai(args) = Cargo::parse();
    let result = run(args.command, args.json)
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
