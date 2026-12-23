//! End-to-end: `cargo bonsai suggest` against real, offline cargo projects.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: Value indexing is the idiomatic way to assert on JSON"
)]

pub mod support;

use std::path::Path;

use serde_json::{Value, json};
use support::{bonsai, manifest, success_stdout, write};

/// `app` enables `extra` (which pulls in an optional path dependency the code never calls)
/// through `default`, next to `std`.
fn project(root: &Path) {
    write(&root.join("dep/Cargo.toml"), &manifest("dep", "0.2.0", ""));
    write(&root.join("dep/src/lib.rs"), "pub fn f() -> u32 { 7 }\n");
    write(
        &root.join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[features]\ndefault = [\"std\", \"extra\"]\nstd = []\nextra = [\"dep\"]\n\n[dependencies]\ndep = { path = \"../dep\", optional = true }\n",
        ),
    );
    write(
        &root.join("app/src/main.rs"),
        r#"
fn main() {
    #[cfg(feature = "std")]
    println!("std");
}
"#,
    );
}

fn suggest(root: &Path, extra: &[&str]) -> std::process::Output {
    bonsai()
        .args(["suggest", "-p", "app", "--offline", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn proposes_removing_the_unused_feature_from_default() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = suggest(dir.path(), &["--json"]);

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let proposals = value["proposals"].as_array().unwrap();
    let extra = proposals.iter().find(|p| p["feature"] == "extra").unwrap();
    assert_eq!(
        extra["changes"],
        json!([{"kind": "remove_from_feature", "owner": "default", "entry": "extra",
                "remaining": ["std"], "feature": null}])
    );
    assert_eq!(extra["removed_crates"], json!(["dep v0.2.0"]));
    assert_eq!(
        value["not_proposed"],
        json!({"other_package": 0, "untraced": 0})
    );
}

#[test]
fn a_feature_passed_on_the_command_line_is_dropped_from_the_flag() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = suggest(
        dir.path(),
        &["--no-default-features", "--features", "std,extra", "--json"],
    );

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let extra = value["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["feature"] == "extra")
        .unwrap();
    assert_eq!(
        extra["changes"],
        json!([{"kind": "drop_from_features_flag", "owner": null, "entry": null,
                "remaining": null, "feature": "extra"}])
    );
}

#[test]
fn the_text_says_nothing_was_changed_and_leaves_the_manifest_alone() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let before = std::fs::read_to_string(dir.path().join("app/Cargo.toml")).unwrap();

    let out = suggest(dir.path(), &[]);

    let stdout = success_stdout(&out);
    assert!(stdout.contains("nothing was changed"), "{stdout}");
    assert!(
        stdout.contains("[features] remove \"extra\" from `default`: default = [\"std\"]"),
        "{stdout}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("app/Cargo.toml")).unwrap(),
        before
    );
}

#[test]
fn plan_is_refused_with_a_pointer_to_ablate() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = suggest(dir.path(), &["--plan"]);

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("ablate --plan"), "{stderr}");
}
