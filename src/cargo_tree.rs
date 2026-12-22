//! Runs `cargo tree` to obtain cargo's own resolution of features.

use crate::cargo_args::{BuildSelection, CargoError, cargo, run_command};

#[derive(Debug, clap::Args)]
pub struct TreeOptions {
    #[command(flatten)]
    pub build: BuildSelection,
    /// Include dev-dependencies (a normal build does not)
    #[arg(long)]
    pub with_dev: bool,
}

/// Runs `cargo tree -e features --invert <spec> --prefix depth` and returns its stdout.
///
/// # Errors
/// Fails when cargo cannot be run or exits unsuccessfully.
pub fn run(spec: &str, options: &TreeOptions) -> Result<String, CargoError> {
    let edges = if options.with_dev {
        "features"
    } else {
        "features,no-dev"
    };
    tree(&["-e", edges, "--invert", spec], &options.build)
}

/// Runs `cargo tree -e no-dev --prefix depth`: what the build depends on, top-down.
///
/// # Errors
/// Fails when cargo cannot be run or exits unsuccessfully.
pub fn run_forward(build: &BuildSelection, with_dev: bool) -> Result<String, CargoError> {
    let edges = if with_dev { "all" } else { "no-dev" };
    tree(&["-e", edges], build)
}

fn tree(args: &[&str], build: &BuildSelection) -> Result<String, CargoError> {
    let mut cmd = cargo();
    cmd.args(["tree", "--prefix", "depth"]).args(args);
    build.apply(&mut cmd);

    run_command(cmd, "cargo tree")
}
