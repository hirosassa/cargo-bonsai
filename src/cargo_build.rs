//! Runs a clean `cargo build --timings` and returns the HTML report (and, optionally, the
//! binary it produced).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::cargo_args::{BuildSelection, CargoError, clean_build};
use crate::cargo_messages;

#[derive(Debug, Clone, clap::Args)]
pub struct TimeOptions {
    #[command(flatten)]
    pub build: BuildSelection,
    #[arg(long)]
    pub release: bool,
    /// Number of parallel jobs (cargo's `-j`)
    #[arg(short, long)]
    pub jobs: Option<u32>,
}

/// Which cargo command `time` takes its `--timings` from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum BuildCmd {
    /// `cargo build` (the default)
    #[default]
    Build,
    /// `cargo check`: units only produce metadata, so they are much faster than a build
    Check,
    /// `cargo test --no-run`: also compiles the test targets, without running them
    Test,
}

impl BuildCmd {
    /// The cargo arguments that run this command with a timing report.
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Build => &["build", "--timings"],
            Self::Check => &["check", "--timings"],
            Self::Test => &["test", "--no-run", "--timings"],
        }
    }

    /// How cargo errors name the command.
    fn what(self) -> &'static str {
        match self {
            Self::Build => "cargo build",
            Self::Check => "cargo check",
            Self::Test => "cargo test --no-run",
        }
    }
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
    /// DWARF kept apart from the binary (a macOS `.dSYM`); `None` when it is inside the
    /// binary or not requested.
    pub debug: Option<Vec<u8>>,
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
    run_cmd(options, BuildCmd::Build)
}

/// [`run`] with `cmd` in place of `cargo build`.
///
/// # Errors
/// Fails like [`run`].
pub fn run_cmd(options: &TimeOptions, cmd: BuildCmd) -> Result<String, BuildError> {
    let target_dir = tempfile::tempdir()?;
    let mut args = cmd.args().to_vec();
    args.extend(["--color", "never"]);
    if options.release {
        args.push("--release");
    }
    let jobs = options.jobs.map(|jobs| jobs.to_string());
    if let Some(jobs) = &jobs {
        args.extend(["--jobs", jobs]);
    }
    clean_build(target_dir.path(), &options.build, args, cmd.what())?;
    Ok(fs::read_to_string(
        target_dir
            .path()
            .join("cargo-timings")
            .join("cargo-timing.html"),
    )?)
}

/// [`run`] for every member of the workspace instead of the selected packages.
///
/// # Errors
/// Fails like [`run`].
pub fn run_workspace(options: &TimeOptions) -> Result<String, BuildError> {
    let target_dir = tempfile::tempdir()?;
    let mut selection = options.build.clone();
    selection.package.clear();
    let mut args = vec!["build", "--timings", "--color", "never", "--workspace"];
    if options.release {
        args.push("--release");
    }
    let jobs = options.jobs.map(|jobs| jobs.to_string());
    if let Some(jobs) = &jobs {
        args.extend(["--jobs", jobs]);
    }
    clean_build(target_dir.path(), &selection, args, "cargo build")?;
    Ok(fs::read_to_string(
        target_dir
            .path()
            .join("cargo-timings")
            .join("cargo-timing.html"),
    )?)
}

/// Like [`run`], but also keeps the built binary so its symbols can be sized. `bin` picks
/// the binary when the selected packages have several.
///
/// # Errors
/// Fails like [`run`], and when several binaries were built.
pub fn run_for_report(options: &TimeOptions, bin: Option<&str>) -> Result<ReportBuild, BuildError> {
    let target_dir = tempfile::tempdir()?;
    build(target_dir.path(), options, true, bin, false)
}

/// Like [`run_for_report`], but built so that symbols can be tied to source lines.
///
/// This adds line tables (and on macOS a `.dSYM`) to the binary. Rust code is generated as
/// before, so crate sizes are the same as in [`run_for_report`]; only the crate hash inside
/// mangled names differs. The one visible change is the C `main` shim, which rustc makes a few
/// bytes larger when there is debug info.
///
/// # Errors
/// Fails like [`run_for_report`].
pub fn run_for_report_with_lines(
    options: &TimeOptions,
    bin: Option<&str>,
) -> Result<ReportBuild, BuildError> {
    let target_dir = tempfile::tempdir()?;
    build(target_dir.path(), options, true, bin, true)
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
    build(target_dir, options, true, bin, false)
}

fn build(
    target_dir: &Path,
    options: &TimeOptions,
    keep_binary: bool,
    bin: Option<&str>,
    with_lines: bool,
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

    if with_lines {
        args.extend(line_info_args(options.release));
    }

    let stdout = clean_build(target_dir, &options.build, args, "cargo build")?;
    let (binary, debug) = if keep_binary {
        match cargo_messages::binary(&stdout, bin) {
            Ok(bin) => {
                let debug = if with_lines {
                    read_dsym(&bin.path)?
                } else {
                    None
                };
                (Some(fs::read(&bin.path)?), debug)
            }
            Err(cargo_messages::Error::NoBinary) => (None, None),
            Err(other) => return Err(other.into()),
        }
    } else {
        (None, None)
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
        debug,
        units,
    })
}

/// `--config` overrides that put line tables where [`crate::lines`] can read them.
///
/// A `dev` build already has full debug info, so only its location needs fixing. macOS
/// leaves DWARF in the object files unless a `.dSYM` is asked for. Linux keeps it in the
/// ELF (`split-debuginfo = "off"`), which is simpler than a `.dwp`.
fn line_info_args(release: bool) -> Vec<&'static str> {
    let mut args = Vec::new();
    if release {
        args.extend(["--config", "profile.release.debug=\"line-tables-only\""]);
    }
    if cfg!(target_os = "macos") {
        args.extend([
            "--config",
            if release {
                "profile.release.split-debuginfo=\"packed\""
            } else {
                "profile.dev.split-debuginfo=\"packed\""
            },
        ]);
    }
    args
}

/// The DWARF file inside `<exe>.dSYM`, if the build made one.
///
/// The file is named after the crate (`my_app` for the executable `my-app`), so it is found by
/// looking in the bundle rather than by guessing the name.
fn read_dsym(exe: &Path) -> Result<Option<Vec<u8>>, io::Error> {
    let Some(name) = exe.file_name() else {
        return Ok(None);
    };
    let mut bundle = exe.as_os_str().to_owned();
    bundle.push(".dSYM");
    let dir = PathBuf::from(bundle).join("Contents/Resources/DWARF");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let files = entries
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()?;
    let own = files.iter().find(|f| f.file_name() == Some(name));
    match (own, files.as_slice()) {
        (Some(file), _) | (None, [file]) => fs::read(file).map(Some),
        _ => Ok(None),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn each_command_asks_cargo_for_a_timing_report() {
        assert_eq!(BuildCmd::default(), BuildCmd::Build);
        assert_eq!(BuildCmd::Build.args(), ["build", "--timings"]);
        assert_eq!(BuildCmd::Check.args(), ["check", "--timings"]);
        assert_eq!(BuildCmd::Test.args(), ["test", "--no-run", "--timings"]);
    }

    fn dwarf_dir(exe: &Path) -> PathBuf {
        let dir = PathBuf::from(format!("{}.dSYM", exe.display())).join("Contents/Resources/DWARF");
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn no_dsym_bundle_means_no_separate_debug_info() {
        let dir = tempfile::tempdir().unwrap();

        assert_eq!(read_dsym(&dir.path().join("app")).unwrap(), None);
    }

    #[test]
    fn the_dwarf_file_named_after_the_executable_wins_over_others() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("app");
        let dwarf = dwarf_dir(&exe);
        fs::write(dwarf.join("other"), b"other").unwrap();
        fs::write(dwarf.join("app"), b"mine").unwrap();

        assert_eq!(read_dsym(&exe).unwrap(), Some(b"mine".to_vec()));
    }

    #[test]
    fn a_lone_dwarf_file_is_used_even_when_named_after_the_crate() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("my-app");
        fs::write(dwarf_dir(&exe).join("my_app"), b"only").unwrap();

        assert_eq!(read_dsym(&exe).unwrap(), Some(b"only".to_vec()));
    }

    #[test]
    fn several_dwarf_files_with_no_match_are_not_guessed_between() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("app");
        let dwarf = dwarf_dir(&exe);
        fs::write(dwarf.join("a"), b"a").unwrap();
        fs::write(dwarf.join("b"), b"b").unwrap();

        assert_eq!(read_dsym(&exe).unwrap(), None);
    }
}
