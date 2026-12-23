//! End-to-end: `cargo bonsai unused` against real, offline cargo projects.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: Value indexing is the idiomatic way to assert on JSON"
)]

pub mod support;

use std::path::Path;

use serde_json::Value;
use support::{bonsai, manifest, success_stdout, write};

/// `app` has `default = ["std"]`, an optional path dependency behind `extra` that the code
/// never calls, and `needs-std`, which only compiles together with `std`.
fn project(root: &Path) {
    write(&root.join("dep/Cargo.toml"), &manifest("dep", "0.2.0", ""));
    write(&root.join("dep/src/lib.rs"), "pub fn f() -> u32 { 7 }\n");
    write(
        &root.join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[features]\ndefault = [\"std\"]\nstd = []\nextra = [\"dep\"]\nneeds-std = []\n\n[dependencies]\ndep = { path = \"../dep\", optional = true }\n",
        ),
    );
    write(
        &root.join("app/src/main.rs"),
        r#"
#[cfg(all(feature = "needs-std", not(feature = "std")))]
compile_error!("needs-std requires std");

fn main() {
    #[cfg(feature = "std")]
    println!("std");
}
"#,
    );
}

fn unused(root: &Path, extra: &[&str]) -> std::process::Output {
    bonsai()
        .args(["unused", "-p", "app", "--offline", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn lists_the_unused_optional_dependency_and_leaves_out_what_the_build_needs() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = unused(
        dir.path(),
        &["--features", "extra,needs-std", "--json", "--bin", "app"],
    );

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let candidates = value["candidates"].as_array().unwrap();
    let features: Vec<&str> = candidates
        .iter()
        .map(|c| c["feature"].as_str().unwrap())
        .collect();
    assert!(features.contains(&"extra"), "{features:?}");
    assert!(features.contains(&"dep"), "{features:?}");
    let extra = candidates.iter().find(|c| c["feature"] == "extra").unwrap();
    assert_eq!(extra["removed_crates"], serde_json::json!(["dep v0.2.0"]));
    // Without `std` the package does not compile, so `std` and `default` must not be offered.
    assert!(!features.contains(&"std"), "{features:?}");
    assert!(!features.contains(&"default"), "{features:?}");
    assert_eq!(value["skipped"]["required"], 2);
    assert!(value["note"].as_str().unwrap().contains("candidates"));
}

#[test]
fn the_text_output_warns_that_a_passing_build_is_not_proof() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = unused(dir.path(), &["--features", "extra"]);

    let stdout = success_stdout(&out);
    assert!(stdout.contains("removal candidates in app"), "{stdout}");
    assert!(stdout.contains("treat these as candidates"), "{stdout}");
    assert!(stdout.contains("rough guide"), "{stdout}");
}

#[test]
fn plan_is_refused_with_a_pointer_to_ablate() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = unused(dir.path(), &["--plan"]);

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("ablate --plan"), "{stderr}");
    assert!(!dir.path().join("app/target").exists());
}
