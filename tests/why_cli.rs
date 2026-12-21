//! End-to-end: `cargo bonsai why` against a real, offline cargo project (macOS and Linux).
#![cfg(any(target_os = "macos", target_os = "linux"))]
#![expect(clippy::unwrap_used, reason = "test code")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn project(root: &Path) {
    write(
        &root.join("dep/Cargo.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(
        &root.join("dep/src/lib.rs"),
        "#[inline(never)]\npub fn marker_fn(x: u64) -> u64 { x.wrapping_mul(31) }\n\
         #[inline(never)]\npub fn unused_fn(x: u64) -> u64 { x.wrapping_add(7) }\n",
    );
    write(
        &root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n",
    );
    write(
        &root.join("app/src/main.rs"),
        "fn main() { println!(\"{}\", dep::marker_fn(std::env::args().count() as u64)); }\n",
    );
}

fn why(root: &Path, query: &str) -> Output {
    why_with(&root.join("app/Cargo.toml"), query, &[], &[])
}

fn why_with(manifest: &Path, query: &str, args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-bonsai"))
        .args(["bonsai", "why", query, "--release", "--manifest-path"])
        .arg(manifest)
        .args(args)
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

fn assert_chain_through(out: &Output, first: &str, then: &str) {
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.starts_with(first), "{stdout}");
    assert!(stdout.contains(then), "{stdout}");
}

#[test]
fn explains_what_keeps_a_dependency_function_in_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = why(dir.path(), "dep::marker_fn");

    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.starts_with("dep::marker_fn  [dep]"), "{stdout}");
    assert!(stdout.contains("app::main  [app]"), "{stdout}");
}

#[test]
fn json_output_gives_the_chain_with_crates() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = why_with(
        &dir.path().join("app/Cargo.toml"),
        "dep::marker_fn",
        &["--json"],
        &[],
    );

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json.pointer("/chain/0/symbol").unwrap(), "dep::marker_fn");
    assert_eq!(json.pointer("/chain/0/crate").unwrap(), "dep");
    assert!(json.pointer("/other_paths").unwrap().is_u64());
}

#[test]
fn a_function_nothing_calls_is_reported_as_absent() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = why(dir.path(), "dep::unused_fn");

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no symbol in the binary matches"));
}

#[test]
fn an_ambiguous_query_lists_candidates() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = why(dir.path(), "core::fmt");

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("matches") && stderr.contains("narrow it down"),
        "{stderr}"
    );
}

#[test]
fn a_package_with_both_a_lib_and_a_bin_needs_no_bin_flag() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        &root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(
        &root.join("app/src/lib.rs"),
        "#[inline(never)]\npub fn lib_marker(x: u64) -> u64 { x.wrapping_mul(31) }\n",
    );
    write(
        &root.join("app/src/main.rs"),
        "fn main() { println!(\"{}\", app::lib_marker(std::env::args().count() as u64)); }\n",
    );

    let out = why(root, "app::lib_marker");

    assert_chain_through(&out, "app::lib_marker  [app]", "app::main  [app]");
}

#[test]
fn works_from_a_workspace_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(root);
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\", \"dep\"]\nresolver = \"2\"\n",
    );

    let out = why_with(
        &root.join("Cargo.toml"),
        "dep::marker_fn",
        &["--bin", "app"],
        &[],
    );

    assert_chain_through(&out, "dep::marker_fn  [dep]", "app::main  [app]");
}

#[test]
fn a_failing_build_shows_the_compiler_error() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(root);
    write(
        &root.join("app/src/main.rs"),
        "fn main() { let x: u32 = \"no\"; }\n",
    );

    let out = why(root, "dep::marker_fn");

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("mismatched types"));
}

#[test]
fn still_works_when_linker_messages_are_silenced_by_rustflags() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(root);

    let out = why_with(
        &root.join("app/Cargo.toml"),
        "dep::marker_fn",
        &[],
        &[("RUSTFLAGS", "-A linker-messages")],
    );

    assert_chain_through(&out, "dep::marker_fn  [dep]", "app::main  [app]");
}

#[cfg(target_os = "linux")]
#[test]
fn an_explicit_host_target_still_finds_the_bundled_lld() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(root);
    let rustc = Command::new("rustc").arg("-vV").output().unwrap();
    let host = String::from_utf8(rustc.stdout)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_owned))
        .unwrap();

    let out = why_with(
        &root.join("app/Cargo.toml"),
        "dep::marker_fn",
        &["--target", &host],
        &[],
    );

    assert_chain_through(&out, "dep::marker_fn  [dep]", "app::main  [app]");
}
