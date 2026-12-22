//! End-to-end: `cargo bonsai ablate` against real, offline cargo projects.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: Value indexing is the idiomatic way to assert on JSON"
)]

pub mod support;

use std::path::Path;

use serde_json::Value;
use support::{bonsai, manifest, success_stdout, write};

/// `app` has `default = ["std"]`, an optional path dependency behind `extra`, and a `broken`
/// feature that only compiles together with `std`.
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
    #[cfg(feature = "extra")]
    println!("{}", dep::f());
}
"#,
    );
}

fn ablate(root: &Path, extra: &[&str]) -> std::process::Output {
    bonsai()
        .args(["ablate", "-p", "app", "--offline", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn plan_lists_the_builds_without_building_anything() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = ablate(dir.path(), &["--plan", "--features", "extra"]);

    let stdout = success_stdout(&out);
    // baseline + default, std, extra, dep (the implicit feature of the optional dependency)
    assert!(stdout.contains("5 builds for app"), "{stdout}");
    assert!(
        stdout.contains("without `std` (also removes default)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("--features dep,extra --no-default-features"),
        "{stdout}"
    );
    assert!(!dir.path().join("app/target").exists());
}

#[test]
fn json_plan_names_each_build() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = ablate(dir.path(), &["--plan", "--json", "--feature", "std"]);

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let builds = value["builds"].as_array().unwrap();
    assert_eq!(builds.len(), 2);
    assert_eq!(builds[0]["feature"], Value::Null);
    assert_eq!(builds[1]["feature"], "std");
    assert_eq!(builds[1]["also_removed"], serde_json::json!(["default"]));
}

#[test]
fn measures_each_feature_and_lists_what_went_with_it() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = ablate(dir.path(), &["--features", "extra", "--json"]);

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let rows = value["rows"].as_array().unwrap();
    let row = |name: &str| rows.iter().find(|r| r["feature"] == name).unwrap();
    assert_eq!(rows.len(), 4, "default, std, extra, dep");
    assert_eq!(row("std")["also_removed"], serde_json::json!(["default"]));
    assert!(row("std")["size_saved_bytes"].is_i64());
    assert!(row("std")["time_saved_seconds"].is_f64());
    // Removing `std` or `default` leaves the same build: measured once, reported twice.
    assert_eq!(
        row("std")["time_saved_seconds"],
        row("default")["time_saved_seconds"]
    );
    // `extra` pulls in the dep crate, and the implicit `dep` feature does too.
    assert_eq!(
        row("extra")["removed_crates"],
        serde_json::json!(["dep v0.2.0"])
    );
    assert_eq!(row("dep")["also_removed"], serde_json::json!(["extra"]));
    assert_eq!(row("default")["removed_crates"], serde_json::json!([]));
}

#[test]
fn the_text_table_has_the_five_columns() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = ablate(dir.path(), &["--feature", "std"]);

    let stdout = success_stdout(&out);
    let header = stdout.lines().next().unwrap();
    for column in [
        "feature",
        "removed with",
        "size saved",
        "time saved",
        "crates gone",
    ] {
        assert!(header.contains(column), "{stdout}");
    }
    assert!(stdout.contains("default"), "{stdout}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("without `std`"),
        "progress goes to stderr"
    );
}

#[test]
fn a_feature_that_does_not_compile_without_it_becomes_a_failed_row() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = ablate(dir.path(), &["--features", "needs-std", "--json"]);

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let rows = value["rows"].as_array().unwrap();
    let std = rows.iter().find(|r| r["feature"] == "std").unwrap();
    assert!(
        std["build_failed"]
            .as_str()
            .unwrap()
            .contains("needs-std requires std"),
        "{std}"
    );
    assert_eq!(std["size_saved_bytes"], Value::Null);
    assert_eq!(
        rows.last().unwrap()["feature"],
        "std",
        "failed rows are listed last"
    );
}

#[test]
fn several_packages_are_rejected_before_any_build() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = bonsai()
        .args(["ablate", "-p", "app", "-p", "dep", "--manifest-path"])
        .arg(dir.path().join("app/Cargo.toml"))
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("single -p"));
}

#[test]
fn removing_a_feature_that_is_not_enabled_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = ablate(dir.path(), &["--plan", "--feature", "extra"]);

    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("`extra` is not enabled"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_library_without_a_binary_reports_time_only() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("lib/Cargo.toml"),
        &manifest("lib", "0.1.0", "\n[features]\nfoo = []\n"),
    );
    write(&dir.path().join("lib/src/lib.rs"), "pub fn f() {}\n");

    let out = bonsai()
        .args(["ablate", "-p", "lib", "--json", "--manifest-path"])
        .arg(dir.path().join("lib/Cargo.toml"))
        .args(["--features", "foo"])
        .output()
        .unwrap();

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    assert_eq!(value["baseline_bytes"], Value::Null);
    assert_eq!(value["rows"][0]["size_saved_bytes"], Value::Null);
    assert!(value["rows"][0]["time_saved_seconds"].is_f64());
}
