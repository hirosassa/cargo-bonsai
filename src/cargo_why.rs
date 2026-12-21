//! Builds a binary, then relinks it with the linker's "why is this symbol live" option on.

use tempfile::TempDir;

use crate::cargo_args::{BuildSelection, uncached_cargo};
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
    #[error("failed to run cargo: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not read the built binary: {0}")]
    ReadBinary(std::io::Error),
    #[error("`cargo` failed: {0}")]
    Failed(String),
    #[error(transparent)]
    Messages(#[from] cargo_messages::Error),
    #[error("`cargo` printed non-UTF-8 output: {0}")]
    NotUtf8(#[from] std::string::FromUtf8Error),
    #[error("tracing why a symbol is live is only supported on macOS so far")]
    UnsupportedPlatform,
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
/// Returns [`WhyError::UnsupportedPlatform`] outside macOS.
pub fn ensure_supported() -> Result<(), WhyError> {
    if cfg!(target_os = "macos") {
        Ok(())
    } else {
        Err(WhyError::UnsupportedPlatform)
    }
}

/// Runs cargo and returns its stdout (cargo's JSON messages); on failure includes rustc's errors.
fn run(mut cmd: std::process::Command) -> Result<String, WhyError> {
    let output = cmd.output()?;
    let stdout = String::from_utf8(output.stdout)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let errors = cargo_messages::rendered_errors(&stdout);
        return Err(WhyError::Failed(
            format!("{errors}\n{}", stderr.trim()).trim().to_owned(),
        ));
    }
    Ok(stdout)
}

fn profile(options: &WhyOptions) -> &'static str {
    if options.release { "release" } else { "dev" }
}

/// Flags that both steps must share: any difference in the build configuration changes the
/// crate hashes embedded in mangled names, so the symbol found in step one would not exist.
fn apply_common(cmd: &mut std::process::Command, options: &WhyOptions) {
    // Stripped binaries have no symbols to search.
    cmd.args([
        "--config",
        &format!("profile.{}.strip=\"none\"", profile(options)),
    ]);
    if options.release {
        cmd.arg("--release");
    }
}

/// Builds the binary so its symbols can be searched.
///
/// # Errors
/// Fails when the build fails or produces no (or an ambiguous) binary.
pub fn build(options: &WhyOptions) -> Result<Built, WhyError> {
    let dir = tempfile::tempdir()?;
    let mut cmd = uncached_cargo(dir.path());
    cmd.args(["build", "--message-format", "json"]);
    apply_common(&mut cmd, options);
    if let Some(bin) = &options.bin {
        cmd.args(["--bin", bin]);
    }
    options.build.apply(&mut cmd);

    let binary = cargo_messages::binary(&run(cmd)?, options.bin.as_deref())?;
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
    ensure_supported()?;
    let link_arg = format!("link-arg=-Wl,-why_live,{symbol}");
    let mut cmd = uncached_cargo(built.dir.path());
    cmd.args(["rustc", "--message-format", "json"]).args([
        "-p",
        &built.binary.package_id,
        "--bin",
        &built.binary.name,
    ]);
    apply_common(&mut cmd, options);
    options.build.apply_except_packages(&mut cmd);
    // `--force-warn` keeps the report visible even under `-A linker-messages` / `--cap-lints`.
    cmd.args(["--", "-C", &link_arg, "--force-warn", "linker-messages"]);

    let report = cargo_messages::linker_messages(&run(cmd)?);
    if report.trim().is_empty() {
        return Err(WhyError::NoLinkerOutput);
    }
    Ok(report)
}
