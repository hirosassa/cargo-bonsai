//! Runs a clean `cargo build --timings` and returns the HTML report (and, optionally, the
//! binary it produced).

use std::fs;
use std::path::Path;

use crate::cargo_args::{BuildSelection, CargoError, clean_build};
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
    #[error(transparent)]
    Cargo(#[from] CargoError),
    #[error(transparent)]
    Binary(#[from] cargo_messages::Error),
}

/// One clean build, read while its throw-away target directory still exists.
#[derive(Debug)]
pub struct ReportBuild {
    pub timings_html: String,
    /// The linked executable; `None` for a library-only build.
    pub binary: Option<Vec<u8>>,
    /// Every unit the build consisted of, fresh ones included (the timing report lists only
    /// units that were recompiled).
    pub units: Vec<cargo_messages::BuiltUnit>,
}

/// Builds from scratch in a throw-away target directory (so the user's `target/` is left
/// alone and nothing is cached) and returns the contents of `cargo-timing.html`.
///
/// # Errors
/// Fails when cargo cannot be run, the build fails, or the report is missing.
pub fn run(options: &TimeOptions) -> Result<String, BuildError> {
    let target_dir = tempfile::tempdir()?;
    Ok(build(target_dir.path(), options, false, None)?.timings_html)
}

/// Like [`run`], but also keeps the built binary so its symbols can be sized. `bin` picks
/// the binary when the selected packages have several.
///
/// # Errors
/// Fails like [`run`], and when several binaries were built.
pub fn run_for_report(options: &TimeOptions, bin: Option<&str>) -> Result<ReportBuild, BuildError> {
    let target_dir = tempfile::tempdir()?;
    build(target_dir.path(), options, true, bin)
}

/// Like [`run_for_report`], but builds into `target_dir`, which the caller owns.
///
/// Builds that share a directory reuse each other's unchanged units, so the timing report
/// lists only what was recompiled; [`ReportBuild::units`] still lists everything. The
/// binary is read before this returns, so the next build may overwrite it.
///
/// # Errors
/// Fails like [`run_for_report`].
pub fn run_for_report_in(
    target_dir: &Path,
    options: &TimeOptions,
    bin: Option<&str>,
) -> Result<ReportBuild, BuildError> {
    build(target_dir, options, true, bin)
}

fn build(
    target_dir: &Path,
    options: &TimeOptions,
    keep_binary: bool,
    bin: Option<&str>,
) -> Result<ReportBuild, BuildError> {
    let mut args = vec!["build", "--timings", "--color", "never"];
    if keep_binary {
        args.extend(["--message-format", "json"]);
    }
    if let Some(bin) = bin {
        args.extend(["--bin", bin]);
    }
    if options.release {
        args.push("--release");
    }
    let jobs = options.jobs.map(|jobs| jobs.to_string());
    if let Some(jobs) = &jobs {
        args.extend(["--jobs", jobs]);
    }

    let stdout = clean_build(target_dir, &options.build, args, "cargo build")?;
    let binary = if keep_binary {
        match cargo_messages::binary(&stdout, bin) {
            Ok(bin) => Some(fs::read(bin.path)?),
            Err(cargo_messages::Error::NoBinary) => None,
            Err(other) => return Err(other.into()),
        }
    } else {
        None
    };
    let timings_html =
        fs::read_to_string(target_dir.join("cargo-timings").join("cargo-timing.html"))?;
    let units = if keep_binary {
        cargo_messages::built_units(&stdout)
    } else {
        Vec::new()
    };
    Ok(ReportBuild {
        timings_html,
        binary,
        units,
    })
}
