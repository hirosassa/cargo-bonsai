//! Cargo flags shared by the subcommands that run a build or inspect one.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cargo_messages::rendered_errors;

/// Which build to examine; mirrors the matching cargo flags.
#[derive(Debug, Clone, clap::Args)]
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
#[derive(Debug, Clone, clap::Args)]
pub struct ResolutionFlags {
    #[arg(long)]
    pub locked: bool,
    #[arg(long)]
    pub offline: bool,
}

impl BuildSelection {
    /// Adds the selection to a cargo command line.
    pub fn apply(&self, cmd: &mut Command) {
        for package in &self.package {
            cmd.args(["-p", package]);
        }
        self.apply_except_packages(cmd);
    }

    /// Adds everything but the `-p` selection (for callers that pick the package themselves).
    pub fn apply_except_packages(&self, cmd: &mut Command) {
        if let Some(path) = &self.manifest_path {
            cmd.arg("--manifest-path").arg(path);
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
///
/// Colour is off whatever `CARGO_TERM_COLOR` says: its escape codes would end up inside the
/// text we parse (`cargo tree` colours its `(*)` markers) and inside error messages we print.
#[must_use]
pub fn cargo() -> Command {
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.env("CARGO_TERM_COLOR", "never");
    cmd
}

/// A cargo command that builds into `target_dir` with no compiler wrapper.
///
/// A wrapper such as sccache would serve cached results and hide real costs (or skip a link).
#[must_use]
pub fn uncached_cargo(target_dir: &Path) -> Command {
    let mut cmd = cargo();
    cmd.env("CARGO_TARGET_DIR", target_dir)
        .env_remove("RUSTC_WRAPPER")
        .env("CARGO_BUILD_RUSTC_WRAPPER", "");
    cmd
}

/// Why a cargo (or rustc) child process gave no usable output.
#[derive(Debug, thiserror::Error)]
pub enum CargoError {
    #[error("failed to run `{what}`: {source}")]
    Spawn {
        what: &'static str,
        source: std::io::Error,
    },
    #[error("`{what}` failed: {detail}")]
    Failed { what: &'static str, detail: String },
    #[error("`{what}` produced non-UTF-8 output")]
    NotUtf8 { what: &'static str },
}

/// Runs `cmd` to completion and returns its stdout.
///
/// On failure the error carries rustc's rendered errors (from `--message-format json` stdout)
/// followed by stderr, so a failing build shows the compiler's message.
///
/// # Errors
/// Fails when the process cannot be started, its stdout is not UTF-8, or it exits unsuccessfully.
pub fn run_command(mut cmd: Command, what: &'static str) -> Result<String, CargoError> {
    let output = cmd
        .output()
        .map_err(|source| CargoError::Spawn { what, source })?;
    let stdout = String::from_utf8(output.stdout).map_err(|_| CargoError::NotUtf8 { what })?;
    if !output.status.success() {
        let errors = rendered_errors(&stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CargoError::Failed {
            what,
            detail: format!("{errors}\n{}", stderr.trim()).trim().to_owned(),
        });
    }
    Ok(stdout)
}

/// A clean build of `args` (plus the selection) into `target_dir`; returns cargo's stdout.
///
/// # Errors
/// Fails like [`run_command`].
pub fn clean_build<S: AsRef<std::ffi::OsStr>>(
    target_dir: &Path,
    selection: &BuildSelection,
    args: impl IntoIterator<Item = S>,
    what: &'static str,
) -> Result<String, CargoError> {
    let mut cmd = uncached_cargo(target_dir);
    cmd.args(args);
    selection.apply(&mut cmd);
    run_command(cmd, what)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn run_command_reports_stderr_of_a_failed_command() {
        let mut cmd = cargo();
        cmd.args(["metadata", "--manifest-path", "/nonexistent/Cargo.toml"]);

        let err = run_command(cmd, "cargo metadata").unwrap_err();

        let CargoError::Failed { what, detail } = &err else {
            return assert!(matches!(err, CargoError::Failed { .. }), "{err:?}");
        };
        assert_eq!(*what, "cargo metadata");
        assert!(detail.contains("/nonexistent/Cargo.toml"), "{detail}");
    }

    #[test]
    fn run_command_returns_stdout_of_a_successful_command() {
        let mut cmd = cargo();
        cmd.arg("--version");

        let out = run_command(cmd, "cargo --version").unwrap();

        assert!(out.starts_with("cargo "), "{out}");
    }

    #[cfg(unix)]
    #[test]
    fn run_command_rejects_non_utf8_stdout() {
        let mut cmd = Command::new("printf");
        cmd.arg("\\377");

        let err = run_command(cmd, "printf").unwrap_err();

        assert!(
            matches!(err, CargoError::NotUtf8 { what: "printf" }),
            "{err:?}"
        );
    }

    #[test]
    fn run_command_reports_a_missing_program() {
        let cmd = Command::new("/nonexistent/program");

        let err = run_command(cmd, "program").unwrap_err();

        assert!(matches!(err, CargoError::Spawn { .. }), "{err:?}");
    }
}
