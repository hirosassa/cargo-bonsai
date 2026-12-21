//! Cargo flags shared by the subcommands that run a build or inspect one.

use std::path::PathBuf;
use std::process::Command;

/// Which build to examine; mirrors the matching cargo flags.
#[derive(Debug, clap::Args)]
pub struct BuildSelection {
    #[arg(long)]
    pub manifest_path: Option<PathBuf>,
    /// Package whose build is examined (cargo's `-p`); may be repeated
    #[arg(short, long)]
    pub package: Vec<String>,
    #[arg(long)]
    pub features: Option<String>,
    #[arg(long)]
    pub no_default_features: bool,
    #[arg(long)]
    pub all_features: bool,
    #[arg(long)]
    pub target: Option<String>,
    #[command(flatten)]
    pub resolution: ResolutionFlags,
}

/// Flags that keep cargo from touching the lockfile or the network.
#[derive(Debug, clap::Args)]
pub struct ResolutionFlags {
    #[arg(long)]
    pub locked: bool,
    #[arg(long)]
    pub offline: bool,
}

impl BuildSelection {
    /// Adds the selection to a cargo command line.
    pub fn apply(&self, cmd: &mut Command) {
        if let Some(path) = &self.manifest_path {
            cmd.arg("--manifest-path").arg(path);
        }
        for package in &self.package {
            cmd.args(["-p", package]);
        }
        if let Some(features) = &self.features {
            cmd.args(["--features", features]);
        }
        if self.no_default_features {
            cmd.arg("--no-default-features");
        }
        if self.all_features {
            cmd.arg("--all-features");
        }
        if let Some(target) = &self.target {
            cmd.args(["--target", target]);
        }
        if self.resolution.locked {
            cmd.arg("--locked");
        }
        if self.resolution.offline {
            cmd.arg("--offline");
        }
    }
}

/// The cargo binary to run: `$CARGO` when set (as under `cargo run`/`cargo test`).
#[must_use]
pub fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}
