//! Helpers shared by the end-to-end tests.
#![expect(
    clippy::unwrap_used,
    clippy::missing_panics_doc,
    reason = "test code: helpers fail the test by panicking"
)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// Writes `content` to `path`, creating the parent directories.
pub fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A `[package]` manifest (edition 2021) followed by `tail`, which starts with its own newline.
#[must_use]
pub fn manifest(name: &str, version: &str, tail: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n{tail}")
}

/// `cargo-bonsai bonsai`, the way cargo invokes the subcommand binary.
#[must_use]
pub fn bonsai() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-bonsai"));
    command.arg("bonsai");
    command
}

/// The stdout of a command that must have succeeded; shows its stderr when it did not.
#[must_use]
pub fn success_stdout(out: &Output) -> String {
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout.clone()).unwrap()
}
