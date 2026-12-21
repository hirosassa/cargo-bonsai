//! Runs a clean `cargo build --timings` and returns the HTML report.

use std::fs;

use crate::cargo_args::{BuildSelection, cargo};

#[derive(Debug, clap::Args)]
pub struct TimeOptions {
    #[command(flatten)]
    pub build: BuildSelection,
    #[arg(long)]
    pub release: bool,
    /// Number of parallel jobs (cargo's `-j`)
    #[arg(short, long)]
    pub jobs: Option<u32>,
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("failed to prepare or read the build output: {0}")]
    Io(#[from] std::io::Error),
    #[error("`cargo build` failed: {0}")]
    Failed(String),
}

/// Builds from scratch in a throw-away target directory (so the user's `target/` is left
/// alone and nothing is cached) and returns the contents of `cargo-timing.html`.
///
/// # Errors
/// Fails when cargo cannot be run, the build fails, or the report is missing.
pub fn run(options: &TimeOptions) -> Result<String, BuildError> {
    let target_dir = tempfile::tempdir()?;
    let mut cmd = cargo();
    cmd.args(["build", "--timings", "--color", "never"])
        .env("CARGO_TARGET_DIR", target_dir.path())
        // A compiler wrapper such as sccache would serve cached results and hide real costs.
        .env_remove("RUSTC_WRAPPER")
        .env("CARGO_BUILD_RUSTC_WRAPPER", "");
    if options.release {
        cmd.arg("--release");
    }
    if let Some(jobs) = options.jobs {
        cmd.arg("--jobs").arg(jobs.to_string());
    }
    options.build.apply(&mut cmd);

    let output = cmd.output()?;
    if !output.status.success() {
        return Err(BuildError::Failed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(fs::read_to_string(
        target_dir
            .path()
            .join("cargo-timings")
            .join("cargo-timing.html"),
    )?)
}
