//! End-to-end: `cargo bonsai tune --workspace` on a real, offline cargo workspace.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: Value indexing is the idiomatic way to assert on JSON"
)]

pub mod support;

use std::path::Path;
use std::process::Output;

use serde_json::Value;
use support::{bonsai, manifest, success_stdout, write};

/// `app` builds one binary; `lib` none; `tools` two.
fn workspace(root: &Path) {
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"app\", \"lib\", \"tools\"]\n",
    );
    write(&root.join("app/Cargo.toml"), &manifest("app", "0.1.0", ""));
    write(&root.join("app/src/main.rs"), "fn main() {}\n");
    write(&root.join("lib/Cargo.toml"), &manifest("lib", "0.1.0", ""));
    write(&root.join("lib/src/lib.rs"), "pub fn g() {}\n");
    write(
        &root.join("tools/Cargo.toml"),
        &manifest("tools", "0.1.0", ""),
    );
    write(&root.join("tools/src/main.rs"), "fn main() {}\n");
    write(&root.join("tools/src/bin/second.rs"), "fn main() {}\n");
}

fn tune(root: &Path, extra: &[&str]) -> Output {
    bonsai()
        .args(["tune", "--offline", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .args(extra)
        .output()
        .unwrap()
}

fn member<'a>(value: &'a Value, package: &str) -> &'a Value {
    value["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["package"] == package)
        .unwrap()
}

#[test]
fn plan_lists_the_builds_of_each_member_that_would_run_and_builds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let out = tune(dir.path(), &["--workspace", "--plan"]);

    let stdout = success_stdout(&out);
    assert!(stdout.contains("== app =="), "{stdout}");
    assert!(stdout.contains("-p app"), "{stdout}");
    assert!(
        stdout.contains("== lib ==\nskipped: builds no binary"),
        "{stdout}"
    );
    assert!(
        stdout.contains("== tools ==\nskipped: builds several binaries ("),
        "{stdout}"
    );
    assert!(
        stdout.ends_with("9 builds across 1 members (nothing was built).\n"),
        "{stdout}"
    );
    assert!(!dir.path().join("target").exists());
}

#[test]
fn json_wraps_the_single_package_result_per_member_and_names_why_one_was_skipped() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let out = tune(dir.path(), &["--workspace", "--json"]);

    let json: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let app = member(&json, "app");
    assert!(app["skipped"].is_null());
    assert_eq!(app["result"]["profile"], "release");
    assert!(app["result"]["baseline_bytes"].as_u64().unwrap() > 0);
    assert_eq!(app["result"]["rows"].as_array().unwrap().len(), 8);
    let lib = member(&json, "lib");
    assert!(lib["result"].is_null());
    assert!(
        lib["skipped"].as_str().unwrap().contains("no binary"),
        "{lib}"
    );
    assert!(
        member(&json, "tools")["skipped"]
            .as_str()
            .unwrap()
            .contains("several binaries")
    );
}

#[test]
fn a_member_whose_baseline_fails_stops_the_whole_run() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());
    write(
        &dir.path().join("app/src/main.rs"),
        "compile_error!(\"broken\");\nfn main() {}\n",
    );

    let out = tune(dir.path(), &["--workspace"]);

    assert!(!out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("the baseline build failed"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn workspace_cannot_be_combined_with_p_or_bin() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    assert!(
        !tune(dir.path(), &["--workspace", "-p", "app"])
            .status
            .success()
    );
    assert!(
        !tune(dir.path(), &["--workspace", "--bin", "app"])
            .status
            .success()
    );
}

#[test]
fn an_unusable_profile_fails_even_when_every_member_is_left_out() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());
    std::fs::remove_dir_all(dir.path().join("app")).unwrap();
    write(
        &dir.path().join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"lib\"]\n",
    );

    let out = tune(
        dir.path(),
        &["--workspace", "--plan", "--profile", "bad name"],
    );

    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("not a usable profile name"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
