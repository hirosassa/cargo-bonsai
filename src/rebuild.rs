//! Builds once, touches a source file and builds again, to time what a small change costs.
//!
//! Both builds go into a throw-away target directory, so the user's `target/` is left alone.
//! The touch changes the file's modification time and nothing else, and [`Touched`] puts the
//! time back when the measurement ends, however it ends.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::cargo_args::clean_build;
use crate::cargo_build::{BuildError, TimeOptions};
use crate::cargo_messages;

/// A file whose modification time was moved forward, and who puts it back.
///
/// Dropping it restores the time too (an early return, a panic), but only [`Touched::restore`]
/// can report a failure to do so.
#[derive(Debug)]
pub struct Touched {
    path: PathBuf,
    original: SystemTime,
    restored: bool,
}

/// Moves the modification time of `path` to now (or just past its old time, if that is later),
/// which makes cargo consider the file changed.
///
/// # Errors
/// Fails when the file cannot be read or opened for writing.
pub fn touch(path: &Path) -> io::Result<Touched> {
    let original = fs::metadata(path)?.modified()?;
    let file = File::options().write(true).open(path)?;
    // One second past both, so that a filesystem with whole-second timestamps still sees
    // the file as newer than what the first build recorded.
    let bumped = SystemTime::now()
        .max(original)
        .checked_add(Duration::from_secs(1))
        .unwrap_or(original);
    file.set_modified(bumped)?;
    Ok(Touched {
        path: path.to_owned(),
        original,
        restored: false,
    })
}

impl Touched {
    fn set_back(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        // Marked first: a failure is reported once, by the caller, and not retried by `Drop`.
        self.restored = true;
        File::options()
            .write(true)
            .open(&self.path)?
            .set_modified(self.original)
    }

    /// Puts the modification time back.
    ///
    /// # Errors
    /// Fails when the file can no longer be opened for writing.
    pub fn restore(mut self) -> io::Result<()> {
        self.set_back()
    }
}

impl Drop for Touched {
    fn drop(&mut self) {
        if let Err(e) = self.set_back() {
            eprintln!(
                "warning: could not restore the modification time of {}: {e}",
                self.path.display()
            );
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Build(#[from] BuildError),
    #[error("cannot touch {}: {source}", path.display())]
    Touch { path: PathBuf, source: io::Error },
    #[error("the file {} was not changed, but its modification time could not be put back: {source}", path.display())]
    Restore { path: PathBuf, source: io::Error },
}

/// A rebuild after touching one file.
#[derive(Debug)]
pub struct Rebuild {
    /// The `cargo-timing.html` of the second build: only the recompiled units.
    pub timings_html: String,
    /// Wall-clock seconds the second build took, cargo's own work included.
    pub total_seconds: f64,
    /// Units the second build used without compiling them.
    pub fresh: usize,
    /// The file that was touched.
    pub touched: PathBuf,
}

/// Builds from scratch, touches `file` (by default the root source of what was built) and
/// builds again, timing the second build. `bin` picks the binary, as for `report`.
///
/// # Errors
/// Fails when either build fails, no file to touch can be found or touched, or its
/// modification time cannot be put back.
pub fn run(
    options: &TimeOptions,
    bin: Option<&str>,
    file: Option<&Path>,
) -> Result<Rebuild, Error> {
    let target_dir = tempfile::tempdir().map_err(BuildError::from)?;
    let first = clean_build(
        target_dir.path(),
        &options.build,
        build_args(options, bin, false),
        "cargo build",
    )
    .map_err(BuildError::from)?;

    let path = match file {
        Some(file) => file.to_owned(),
        None => cargo_messages::root_source(&first, &options.build.package, bin)
            .map_err(BuildError::from)?,
    };
    let touched = touch(&path).map_err(|source| Error::Touch {
        path: path.clone(),
        source,
    })?;

    let start = Instant::now();
    let second = clean_build(
        target_dir.path(),
        &options.build,
        build_args(options, bin, true),
        "cargo build",
    );
    let total_seconds = start.elapsed().as_secs_f64();
    let restored = touched.restore();
    let second = second.map_err(BuildError::from)?;
    restored.map_err(|source| Error::Restore {
        path: path.clone(),
        source,
    })?;

    let timings_html = fs::read_to_string(
        target_dir
            .path()
            .join("cargo-timings")
            .join("cargo-timing.html"),
    )
    .map_err(BuildError::from)?;
    Ok(Rebuild {
        timings_html,
        total_seconds,
        fresh: cargo_messages::fresh_units(&second),
        touched: path,
    })
}

fn build_args(options: &TimeOptions, bin: Option<&str>, timings: bool) -> Vec<String> {
    let mut args: Vec<String> = ["build", "--color", "never", "--message-format", "json"]
        .map(str::to_owned)
        .to_vec();
    if timings {
        args.push("--timings".to_owned());
    }
    if let Some(bin) = bin {
        args.extend(["--bin".to_owned(), bin.to_owned()]);
    }
    if options.release {
        args.push("--release".to_owned());
    }
    if let Some(jobs) = options.jobs {
        args.extend(["--jobs".to_owned(), jobs.to_string()]);
    }
    args
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn file_with_old_mtime(dir: &Path) -> (PathBuf, SystemTime) {
        let path = dir.join("main.rs");
        fs::write(&path, "fn main() {}\n").unwrap();
        let old = SystemTime::now()
            .checked_sub(Duration::from_secs(3600))
            .unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let mtime = fs::metadata(&path).unwrap().modified().unwrap();
        (path, mtime)
    }

    #[test]
    fn touching_moves_only_the_modification_time_forward() {
        let dir = tempfile::tempdir().unwrap();
        let (path, old) = file_with_old_mtime(dir.path());

        let touched = touch(&path).unwrap();

        assert!(fs::metadata(&path).unwrap().modified().unwrap() > old);
        assert_eq!(fs::read_to_string(&path).unwrap(), "fn main() {}\n");
        touched.restore().unwrap();
    }

    #[test]
    fn restoring_puts_the_original_time_back() {
        let dir = tempfile::tempdir().unwrap();
        let (path, old) = file_with_old_mtime(dir.path());

        touch(&path).unwrap().restore().unwrap();

        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
    }

    #[test]
    fn dropping_without_restoring_still_puts_the_time_back() {
        let dir = tempfile::tempdir().unwrap();
        let (path, old) = file_with_old_mtime(dir.path());

        let result: Result<(), &str> = {
            let _touched = touch(&path).unwrap();
            Err("the build failed")
        };

        assert!(result.is_err());
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
    }

    #[test]
    fn a_file_with_a_future_time_is_still_moved_forward() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.rs");
        fs::write(&path, "").unwrap();
        let future = SystemTime::now()
            .checked_add(Duration::from_secs(86_400))
            .unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(future)
            .unwrap();
        let before = fs::metadata(&path).unwrap().modified().unwrap();

        let touched = touch(&path).unwrap();

        assert!(fs::metadata(&path).unwrap().modified().unwrap() > before);
        touched.restore().unwrap();
    }

    #[test]
    fn a_missing_file_cannot_be_touched() {
        let dir = tempfile::tempdir().unwrap();

        let err = touch(&dir.path().join("missing.rs")).unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn the_second_build_asks_for_a_timing_report_and_the_first_does_not() {
        let options = TimeOptions {
            build: crate::cargo_args::BuildSelection {
                manifest_path: None,
                package: Vec::new(),
                features: None,
                no_default_features: false,
                all_features: false,
                target: None,
                resolution: crate::cargo_args::ResolutionFlags {
                    locked: false,
                    offline: false,
                },
            },
            release: true,
            jobs: Some(2),
        };

        let first = build_args(&options, Some("app"), false);
        let second = build_args(&options, Some("app"), true);

        assert!(!first.contains(&"--timings".to_owned()));
        assert!(second.contains(&"--timings".to_owned()));
        for args in [&first, &second] {
            for wanted in [
                "--message-format",
                "json",
                "--bin",
                "app",
                "--release",
                "--jobs",
                "2",
            ] {
                assert!(args.contains(&wanted.to_owned()), "{args:?}");
            }
        }
    }
}
