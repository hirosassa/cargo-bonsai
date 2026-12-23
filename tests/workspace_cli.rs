//! End-to-end: `--workspace` on `ablate`, `unused` and `suggest` against a real, offline
//! cargo workspace.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: Value indexing is the idiomatic way to assert on JSON"
)]

pub mod support;

use std::path::Path;

use serde_json::Value;
use support::{bonsai, manifest, success_stdout, write};

/// `app` has an unused feature that pulls in the path dependency `dep`; `other` has a feature
/// that changes nothing; `bare` has no feature at all.
fn workspace(root: &Path) {
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"app\", \"other\", \"bare\", \"dep\"]\n",
    );
    write(&root.join("dep/Cargo.toml"), &manifest("dep", "0.2.0", ""));
    write(&root.join("dep/src/lib.rs"), "pub fn f() -> u32 { 7 }\n");
    write(
        &root.join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[features]\ndefault = [\"extra\"]\nextra = [\"dep\"]\n\n[dependencies]\ndep = { path = \"../dep\", optional = true }\n",
        ),
    );
    write(&root.join("app/src/main.rs"), "fn main() {}\n");
    write(
        &root.join("other/Cargo.toml"),
        &manifest(
            "other",
            "0.1.0",
            "\n[features]\ndefault = [\"x\"]\nx = []\n",
        ),
    );
    write(&root.join("other/src/main.rs"), "fn main() {}\n");
    write(
        &root.join("bare/Cargo.toml"),
        &manifest("bare", "0.1.0", ""),
    );
    write(&root.join("bare/src/main.rs"), "fn main() {}\n");
}

fn run(root: &Path, args: &[&str]) -> std::process::Output {
    bonsai()
        .args(args)
        .args(["--offline", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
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
fn unused_covers_every_member_and_skips_one_with_no_feature() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let out = run(dir.path(), &["unused", "--workspace", "--json"]);

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let mut names: Vec<&str> = value["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["package"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, vec!["app", "bare", "dep", "other"]);
    let app = &member(&value, "app")["result"];
    let candidates = app["candidates"].as_array().unwrap();
    assert!(candidates.iter().any(|c| c["feature"] == "extra"));
    assert_eq!(
        member(&value, "bare")["skipped"],
        "no enabled feature to remove"
    );
    assert_eq!(member(&value, "bare")["result"], Value::Null);
}

#[test]
fn suggest_proposes_per_member() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let out = run(dir.path(), &["suggest", "--workspace", "--json"]);

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let proposals = member(&value, "app")["result"]["proposals"]
        .as_array()
        .unwrap()
        .clone();
    assert!(proposals.iter().any(|p| p["feature"] == "extra"));
}

#[test]
fn ablate_text_groups_the_members_under_headings() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let out = run(dir.path(), &["ablate", "--workspace"]);

    let text = success_stdout(&out);
    assert!(text.contains("== app =="), "{text}");
    assert!(text.contains("== other =="), "{text}");
    assert!(
        text.contains("== bare ==\nskipped: no enabled feature to remove"),
        "{text}"
    );
}

#[test]
fn plan_counts_the_builds_of_every_member_without_building() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    // `unused` and `suggest` have no plan of their own; with --workspace they print this one.
    for command in ["ablate", "unused", "suggest"] {
        let out = run(dir.path(), &[command, "--workspace", "--plan"]);

        let text = success_stdout(&out);
        assert!(text.contains("== app =="), "{text}");
        assert!(
            text.contains("builds across 2 members (nothing was built)."),
            "{text}"
        );
    }
    assert!(!dir.path().join("target").exists());
}

#[test]
fn workspace_cannot_be_combined_with_a_package_choice() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let out = run(dir.path(), &["unused", "--workspace", "-p", "app"]);

    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("cannot be used with"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
