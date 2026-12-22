//! Builds a binary, then relinks it with the linker's "why is this symbol live" option on.

use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::cargo_args::{BuildSelection, CargoError, clean_build, run_command, uncached_cargo};
use crate::cargo_messages::{self, Binary};

#[derive(Debug, clap::Args)]
pub struct WhyOptions {
    #[command(flatten)]
    pub build: BuildSelection,
    #[arg(long)]
    pub release: bool,
    /// Binary target to examine (needed when there are several)
    #[arg(long)]
    pub bin: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum WhyError {
    #[error("failed to prepare the build directory: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not read the built binary: {0}")]
    ReadBinary(std::io::Error),
    #[error(transparent)]
    Cargo(#[from] CargoError),
    #[error(transparent)]
    Messages(#[from] cargo_messages::Error),
    #[error("tracing why a symbol is live is only supported on macOS and Linux so far")]
    UnsupportedPlatform,
    #[error("could not locate rustc's bundled lld: {0}")]
    NoLld(String),
    #[error(
        "the linker printed no reference report: the symbol may not exist in the relinked \
         binary (names embed a hash of the build configuration), or lint settings or an \
         unsupported linker are hiding the report"
    )]
    NoLinkerOutput,
}

/// A binary built in a throw-away target directory (removed when dropped).
pub struct Built {
    dir: TempDir,
    pub binary: Binary,
}

impl Built {
    /// The contents of the built executable.
    ///
    /// # Errors
    /// Fails when the file cannot be read.
    pub fn read(&self) -> Result<Vec<u8>, WhyError> {
        std::fs::read(&self.binary.path).map_err(WhyError::ReadBinary)
    }
}

/// Fails early, before any build, on platforms whose linker output is not understood yet.
///
/// # Errors
/// Returns [`WhyError::UnsupportedPlatform`] outside macOS and Linux.
pub fn ensure_supported() -> Result<(), WhyError> {
    if cfg!(any(target_os = "macos", target_os = "linux")) {
        Ok(())
    } else {
        Err(WhyError::UnsupportedPlatform)
    }
}

/// Runs `rustc` with `args` and returns its trimmed stdout.
fn rustc_output(args: &[&str]) -> Result<String, WhyError> {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let mut cmd = std::process::Command::new(rustc);
    cmd.args(args);
    let out = run_command(cmd, "rustc").map_err(|e| WhyError::NoLld(e.to_string()))?;
    Ok(out.trim().to_owned())
}

/// Where rustc keeps its bundled `ld.lld` wrapper.
///
/// It sits under the *host* triple only: `rustup target add` installs just `lib/` for other
/// targets, and lld itself is target independent.
fn gcc_ld_dir(sysroot: &Path, host: &str) -> PathBuf {
    sysroot
        .join("lib")
        .join("rustlib")
        .join(host)
        .join("bin")
        .join("gcc-ld")
}

/// The bundled lld's directory for the active toolchain, checked to really hold `ld.lld`.
fn bundled_lld_dir() -> Result<PathBuf, WhyError> {
    let sysroot = PathBuf::from(rustc_output(&["--print", "sysroot"])?);
    let host = rustc_output(&["-vV"])?
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .map(str::to_owned)
        .ok_or_else(|| WhyError::NoLld("`rustc -vV` printed no host triple".to_owned()))?;
    let dir = gcc_ld_dir(&sysroot, &host);
    if dir.join("ld.lld").is_file() {
        Ok(dir)
    } else {
        Err(WhyError::NoLld(format!(
            "{} not found; use a rustup toolchain that ships rust-lld",
            dir.join("ld.lld").display()
        )))
    }
}

/// `rustc` arguments that make the linker report why `symbol` is live.
///
/// macOS: Apple's `ld` has `-why_live`. Linux: the system linker may not, so use the `lld`
/// that ships with rustc, which has `--why-live`.
fn why_live_args(symbol: &str) -> Result<Vec<String>, WhyError> {
    ensure_supported()?;
    let link_args = if cfg!(target_os = "macos") {
        vec![format!("-Wl,-why_live,{symbol}")]
    } else {
        vec![
            format!("-B{}", bundled_lld_dir()?.display()),
            "-fuse-ld=lld".to_owned(),
            format!("-Wl,--why-live={symbol}"),
        ]
    };
    Ok(link_args
        .into_iter()
        .flat_map(|arg| ["-C".to_owned(), format!("link-arg={arg}")])
        .collect())
}

fn profile(options: &WhyOptions) -> &'static str {
    if options.release { "release" } else { "dev" }
}

/// Flags that both steps must share: any difference in the build configuration changes the
/// crate hashes embedded in mangled names, so the symbol found in step one would not exist.
fn common_args(options: &WhyOptions) -> Vec<String> {
    // Stripped binaries have no symbols to search.
    let mut args = vec![
        "--config".to_owned(),
        format!("profile.{}.strip=\"none\"", profile(options)),
    ];
    if options.release {
        args.push("--release".to_owned());
    }
    args
}

/// Builds the binary so its symbols can be searched.
///
/// # Errors
/// Fails when the build fails or produces no (or an ambiguous) binary.
pub fn build(options: &WhyOptions) -> Result<Built, WhyError> {
    let dir = tempfile::tempdir()?;
    let mut args = vec![
        "build".to_owned(),
        "--message-format".to_owned(),
        "json".to_owned(),
    ];
    args.extend(common_args(options));
    if let Some(bin) = &options.bin {
        args.extend(["--bin".to_owned(), bin.clone()]);
    }

    let stdout = clean_build(dir.path(), &options.build, args, "cargo build")?;
    let binary = cargo_messages::binary(&stdout, options.bin.as_deref())?;
    Ok(Built { dir, binary })
}

/// Relinks `built` asking the linker why `symbol` is live; returns the linker's report.
///
/// Only the final crate is recompiled and relinked: dependencies stay cached in `built`'s
/// target directory because the extra flags apply to that one `rustc` invocation. The
/// package and binary come from the first build, so workspaces and lib+bin packages work.
///
/// # Errors
/// Fails when cargo fails or the linker prints no report.
pub fn linker_report(
    options: &WhyOptions,
    built: &Built,
    symbol: &str,
) -> Result<String, WhyError> {
    let link_args = why_live_args(symbol)?;
    let mut cmd = uncached_cargo(built.dir.path());
    cmd.args(["rustc", "--message-format", "json"]).args([
        "-p",
        &built.binary.package_id,
        "--bin",
        &built.binary.name,
    ]);
    cmd.args(common_args(options));
    options.build.apply_except_packages(&mut cmd);
    // `--force-warn` keeps the report visible even under `-A linker-messages` / `--cap-lints`.
    cmd.arg("--")
        .args(&link_args)
        .args(["--force-warn", "linker-messages"]);

    let report = cargo_messages::linker_messages(&run_command(cmd, "cargo rustc")?);
    if report.trim().is_empty() {
        return Err(WhyError::NoLinkerOutput);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn the_bundled_lld_lives_under_the_hosts_sysroot_not_the_targets() {
        assert_eq!(
            gcc_ld_dir(Path::new("/r/toolchain"), "aarch64-unknown-linux-gnu"),
            Path::new("/r/toolchain/lib/rustlib/aarch64-unknown-linux-gnu/bin/gcc-ld")
        );
    }
}
