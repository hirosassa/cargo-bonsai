//! End-to-end: `cargo bonsai tune` against a real, offline cargo project.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: Value indexing is the idiomatic way to assert on JSON"
)]

pub mod support;

use std::path::Path;

use serde_json::Value;
use support::{bonsai, manifest, success_stdout, write};

/// A binary that refuses to compile under `panic = "abort"`, so one row fails.
fn project(root: &Path) {
    write(&root.join("Cargo.toml"), &manifest("app", "0.1.0", ""));
    write(
        &root.join("src/main.rs"),
        r#"
#[cfg(panic = "abort")]
compile_error!("needs unwinding");

fn main() {
    println!("hello");
}
"#,
    );
}

fn tune(root: &Path, extra: &[&str]) -> std::process::Output {
    bonsai()
        .args(["tune", "--offline", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn plan_lists_the_builds_without_building_anything() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = tune(dir.path(), &["--plan"]);

    let stdout = success_stdout(&out);
    assert!(
        stdout.contains("9 builds of the `release` profile"),
        "{stdout}"
    );
    assert!(
        stdout.contains("--config 'profile.release.opt-level=\"s\"'"),
        "{stdout}"
    );
    assert!(!dir.path().join("target").exists());
}

#[test]
fn the_profile_flag_picks_the_profile_the_settings_apply_to() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = tune(dir.path(), &["--plan", "--profile", "dev"]);

    let stdout = success_stdout(&out);
    assert!(stdout.contains("`dev` profile"), "{stdout}");
    assert!(
        stdout.contains("--config 'profile.dev.strip=\"symbols\"'"),
        "{stdout}"
    );
}

#[test]
fn json_reports_size_and_time_changes_and_keeps_a_failed_build_as_a_row() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let before = std::fs::read_to_string(dir.path().join("Cargo.toml")).unwrap();

    let out = tune(dir.path(), &["--json"]);

    let json: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    assert_eq!(json["profile"], "release");
    assert!(json["baseline_bytes"].as_u64().unwrap() > 0);
    let rows = json["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    let strip = rows
        .iter()
        .find(|r| r["setting"] == "strip = \"symbols\"")
        .unwrap();
    assert!(strip["size_change_bytes"].as_i64().unwrap() <= 0, "{strip}");
    assert!(strip["time_change_seconds"].is_number());
    let panic = rows
        .iter()
        .find(|r| r["setting"] == "panic = \"abort\"")
        .unwrap();
    assert!(
        panic["build_failed"]
            .as_str()
            .unwrap()
            .contains("needs unwinding"),
        "{panic}"
    );
    assert!(panic["size_change_bytes"].is_null());
    // The settings go through `--config`: the manifest is never rewritten.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("Cargo.toml")).unwrap(),
        before
    );
}

#[test]
fn text_output_is_a_table_with_the_caveats() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = tune(dir.path(), &[]);

    let stdout = success_stdout(&out);
    assert!(stdout.starts_with("setting"), "{stdout}");
    assert!(
        stdout.contains("build failed (error: needs unwinding"),
        "{stdout}"
    );
    assert!(stdout.contains("single measurement"), "{stdout}");
}
