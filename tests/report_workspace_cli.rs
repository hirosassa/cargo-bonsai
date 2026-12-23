//! End-to-end: `cargo bonsai report --workspace` on a real, offline cargo workspace.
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

/// `app` is a binary using `dep`; `lib` is a library; `tools` builds two binaries.
fn workspace(root: &Path) {
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"app\", \"lib\", \"tools\", \"dep\"]\n",
    );
    write(&root.join("dep/Cargo.toml"), &manifest("dep", "0.2.0", ""));
    write(&root.join("dep/src/lib.rs"), "pub fn f() -> u32 { 7 }\n");
    write(
        &root.join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[dependencies]\ndep = { path = \"../dep\" }\n",
        ),
    );
    write(
        &root.join("app/src/main.rs"),
        "fn main() { println!(\"{}\", dep::f()); }\n",
    );
    write(&root.join("lib/Cargo.toml"), &manifest("lib", "0.1.0", ""));
    write(&root.join("lib/src/lib.rs"), "pub fn g() {}\n");
    write(
        &root.join("tools/Cargo.toml"),
        &manifest("tools", "0.1.0", ""),
    );
    write(&root.join("tools/src/main.rs"), "fn main() {}\n");
    write(&root.join("tools/src/bin/second.rs"), "fn main() {}\n");
}

fn report(root: &Path, extra: &[&str]) -> Output {
    bonsai()
        .args(["report", "--offline", "--manifest-path"])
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
fn without_workspace_a_root_workspace_still_needs_p() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let out = report(dir.path(), &[]);

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("choose one with -p"));
}

#[test]
fn json_reports_each_member_and_leaves_one_out_that_needs_a_bin_choice() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let value: Value = serde_json::from_str(&success_stdout(&report(
        dir.path(),
        &["--workspace", "--json"],
    )))
    .unwrap();

    let app = &member(&value, "app")["result"];
    assert!(app["package"].as_str().unwrap().starts_with("app v0.1.0"));
    assert_eq!(app["sized"], true);
    assert_eq!(app["dependencies"][0]["name"], "dep");
    let lib = &member(&value, "lib")["result"];
    assert_eq!(lib["sized"], false);
    assert_eq!(member(&value, "dep")["result"]["sized"], false);
    let tools = member(&value, "tools");
    assert_eq!(tools["result"], Value::Null);
    assert!(
        tools["skipped"]
            .as_str()
            .unwrap()
            .contains("several binaries (second, tools)"),
        "{tools}"
    );
}

#[test]
fn a_member_report_equals_the_report_of_that_package_alone() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());
    let all: Value = serde_json::from_str(&success_stdout(&report(
        dir.path(),
        &["--workspace", "--json"],
    )))
    .unwrap();

    let alone: Value = serde_json::from_str(&success_stdout(&report(
        dir.path(),
        &["-p", "app", "--json"],
    )))
    .unwrap();

    // Compile times differ from run to run; everything else must match.
    let mut from_workspace = member(&all, "app")["result"].clone();
    let mut alone = alone;
    for value in [&mut from_workspace, &mut alone] {
        value["own"]["seconds"] = Value::Null;
        for key in ["exclusive", "inclusive"] {
            value["dependencies"][0][key]["seconds"] = Value::Null;
        }
    }
    assert_eq!(from_workspace["dependencies"], alone["dependencies"]);
    assert_eq!(from_workspace["package"], alone["package"]);
    assert_eq!(from_workspace["sized"], alone["sized"]);
    assert_eq!(
        from_workspace["ambiguous_crates"],
        alone["ambiguous_crates"]
    );
}

#[test]
fn text_groups_the_members_under_headings() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let text = success_stdout(&report(dir.path(), &["--workspace"]));

    assert!(text.contains("== app =="), "{text}");
    assert!(text.contains("== lib =="), "{text}");
    assert!(
        text.contains("== tools ==\nskipped: builds several binaries"),
        "{text}"
    );
}

#[test]
fn a_size_view_leaves_out_members_without_a_binary() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    let value: Value = serde_json::from_str(&success_stdout(&report(
        dir.path(),
        &["--workspace", "--by", "module", "--json"],
    )))
    .unwrap();

    assert!(member(&value, "app")["result"]["modules"].is_object());
    assert!(
        member(&value, "lib")["skipped"]
            .as_str()
            .unwrap()
            .contains("builds no binary")
    );
}

#[test]
fn workspace_cannot_be_combined_with_p_or_bin() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());

    for extra in [["-p", "app"], ["--bin", "app"]] {
        let out = report(dir.path(), &["--workspace", extra[0], extra[1]]);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("cannot be used with"),
            "{extra:?}"
        );
    }
}

#[test]
fn a_member_that_cannot_be_examined_stops_the_run_before_any_build() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());
    // Resolution fails for every member, so nothing may be built.
    write(
        &dir.path().join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[dependencies]\nmissing = { path = \"../missing\" }\n",
        ),
    );

    let out = report(dir.path(), &["--workspace"]);

    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("building"));
}
