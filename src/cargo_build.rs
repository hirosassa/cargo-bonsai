//! Runs a clean `cargo build --timings` and returns the HTML report (and, optionally, the
//! binary it produced).

use std::fs;

use crate::cargo_args::{BuildSelection, uncached_cargo};
use crate::cargo_messages;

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
    #[error(transparent)]
    Binary(#[from] cargo_messages::Error),
}

/// One clean build, read while its throw-away target directory still exists.
#[derive(Debug)]
pub struct ReportBuild {
    pub timings_html: String,
    /// The linked executable; `None` for a library-only build.
    pub binary: Option<Vec<u8>>,
}

/// Builds from scratch in a throw-away target directory (so the user's `target/` is left
/// alone and nothing is cached) and returns the contents of `cargo-timing.html`.
///
/// # Errors
/// Fails when cargo cannot be run, the build fails, or the report is missing.
pub fn run(options: &TimeOptions) -> Result<String, BuildError> {
    Ok(build(options, false, None)?.timings_html)
}

/// Like [`run`], but also keeps the built binary so its symbols can be sized. `bin` picks
/// the binary when the selected packages have several.
///
/// # Errors
/// Fails like [`run`], and when several binaries were built.
pub fn run_for_report(options: &TimeOptions, bin: Option<&str>) -> Result<ReportBuild, BuildError> {
    build(options, true, bin)
}

fn build(
    options: &TimeOptions,
    keep_binary: bool,
    bin: Option<&str>,
) -> Result<ReportBuild, BuildError> {
    let target_dir = tempfile::tempdir()?;
    let mut cmd = uncached_cargo(target_dir.path());
    cmd.args(["build", "--timings", "--color", "never"]);
    if keep_binary {
        cmd.args(["--message-format", "json"]);
    }
    if let Some(bin) = bin {
        cmd.args(["--bin", bin]);
    }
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
    let binary = if keep_binary {
        match cargo_messages::binary(&String::from_utf8_lossy(&output.stdout), bin) {
            Ok(bin) => Some(fs::read(bin.path)?),
            Err(cargo_messages::Error::NoBinary) => None,
            Err(other) => return Err(other.into()),
        }
    } else {
        None
    };
    let timings_html = fs::read_to_string(
        target_dir
            .path()
            .join("cargo-timings")
            .join("cargo-timing.html"),
    )?;
    Ok(ReportBuild {
        timings_html,
        binary,
    })
}
