//! Runs `cargo tree` to obtain cargo's own resolution of features.

use crate::cargo_args::{BuildSelection, cargo};

#[derive(Debug, clap::Args)]
pub struct TreeOptions {
    #[command(flatten)]
    pub build: BuildSelection,
    /// Include dev-dependencies (a normal build does not)
    #[arg(long)]
    pub with_dev: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("failed to run `cargo tree`: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("`cargo tree` failed: {0}")]
    Failed(String),
    #[error("`cargo tree` produced non-UTF-8 output: {0}")]
    NotUtf8(#[from] std::string::FromUtf8Error),
}

/// Runs `cargo tree -e features --invert <spec> --prefix depth` and returns its stdout.
///
/// # Errors
/// Fails when cargo cannot be run or exits unsuccessfully.
pub fn run(spec: &str, options: &TreeOptions) -> Result<String, RunError> {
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
pub fn run_forward(build: &BuildSelection, with_dev: bool) -> Result<String, RunError> {
    let edges = if with_dev { "all" } else { "no-dev" };
    tree(&["-e", edges], build)
}

fn tree(args: &[&str], build: &BuildSelection) -> Result<String, RunError> {
    let mut cmd = cargo();
    cmd.args(["tree", "--prefix", "depth"]).args(args);
    build.apply(&mut cmd);

    let output = cmd.output()?;
    if !output.status.success() {
        return Err(RunError::Failed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8(output.stdout)?)
}
