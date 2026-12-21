//! Runs `cargo tree` to obtain cargo's own resolution of features.

use std::path::PathBuf;
use std::process::Command;

/// Which build to examine; mirrors the matching `cargo tree` flags.
#[derive(Debug, clap::Args)]
pub struct TreeOptions {
    #[arg(long)]
    pub manifest_path: Option<PathBuf>,
    /// Package whose build is examined (cargo's `-p`)
    #[arg(short, long)]
    pub package: Option<String>,
    #[arg(long)]
    pub features: Option<String>,
    #[arg(long)]
    pub no_default_features: bool,
    #[arg(long)]
    pub all_features: bool,
    #[arg(long)]
    pub target: Option<String>,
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
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    let edges = if options.with_dev {
        "features"
    } else {
        "features,no-dev"
    };
    cmd.args(["tree", "-e", edges, "--prefix", "depth", "--invert", spec]);
    if let Some(path) = &options.manifest_path {
        cmd.arg("--manifest-path").arg(path);
    }
    if let Some(package) = &options.package {
        cmd.args(["-p", package]);
    }
    if let Some(features) = &options.features {
        cmd.args(["--features", features]);
    }
    if options.no_default_features {
        cmd.arg("--no-default-features");
    }
    if options.all_features {
        cmd.arg("--all-features");
    }
    if let Some(target) = &options.target {
        cmd.args(["--target", target]);
    }

    let output = cmd.output()?;
    if !output.status.success() {
        return Err(RunError::Failed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8(output.stdout)?)
}
