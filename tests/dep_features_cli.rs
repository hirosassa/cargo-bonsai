//! End-to-end: `--dep-features` on `ablate`, `unused` and `suggest` against a real, offline
//! cargo workspace whose dependency lives outside it.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "test code: Value indexing is the idiomatic way to assert on JSON"
)]

pub mod support;

use std::fs;
use std::path::Path;
use std::process::Output;

use serde_json::Value;
use support::{bonsai, manifest, success_stdout, write};

/// `ext` and `leaf` sit next to the workspace `ws`, outside it. `ext` pulls `leaf` in with
/// its `heavy` feature and does not build without `needed`; `app` writes both on its
/// declaration. With `inherit`, the declaration is in `[workspace.dependencies]` instead.
fn project(root: &Path, inherit: bool) {
    write(
        &root.join("leaf/Cargo.toml"),
        &manifest("leaf", "0.1.0", ""),
    );
    write(&root.join("leaf/src/lib.rs"), "pub fn l() -> u32 { 1 }\n");
    write(
        &root.join("ext/Cargo.toml"),
        &manifest(
            "ext",
            "0.1.0",
            "\n[features]\nheavy = [\"dep:leaf\"]\nneeded = []\n\n[dependencies]\nleaf = { path = \"../leaf\", optional = true }\n",
        ),
    );
    write(
        &root.join("ext/src/lib.rs"),
        "#[cfg(not(feature = \"needed\"))]\ncompile_error!(\"needs `needed`\");\n#[cfg(feature = \"heavy\")]\npub fn h() -> u32 { leaf::l() }\n",
    );
    let declaration =
        |up: &str| format!("{{ path = \"{up}ext\", features = [\"heavy\", \"needed\"] }}");
    if inherit {
        write(
            &root.join("ws/Cargo.toml"),
            &format!(
                "[workspace]\nmembers = [\"app\"]\n\n[workspace.dependencies]\next = {}\n",
                declaration("../")
            ),
        );
        write(
            &root.join("ws/app/Cargo.toml"),
            &manifest(
                "app",
                "0.1.0",
                "\n[dependencies]\next = { workspace = true }\n",
            ),
        );
    } else {
        write(
            &root.join("ws/Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\n",
        );
        write(
            &root.join("ws/app/Cargo.toml"),
            &manifest(
                "app",
                "0.1.0",
                &format!("\n[dependencies]\next = {}\n", declaration("../../")),
            ),
        );
    }
    write(&root.join("ws/app/src/main.rs"), "fn main() {}\n");
}

fn run(root: &Path, args: &[&str]) -> Output {
    bonsai()
        .args(args)
        .args(["--offline", "-p", "app", "--manifest-path"])
        .arg(root.join("ws/Cargo.toml"))
        .output()
        .unwrap()
}

fn row<'a>(value: &'a Value, feature: &str) -> &'a Value {
    value["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["feature"] == feature)
        .unwrap_or_else(|| panic!("no row {feature}: {value}"))
}

fn read_manifests(root: &Path) -> Vec<String> {
    ["ws/Cargo.toml", "ws/app/Cargo.toml", "ext/Cargo.toml"]
        .iter()
        .map(|p| fs::read_to_string(root.join(p)).unwrap())
        .collect()
}

#[test]
fn ablate_measures_a_feature_written_on_a_dependency_and_leaves_the_manifests_alone() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), false);
    let before = read_manifests(dir.path());

    let out = run(dir.path(), &["ablate", "--dep-features", "--json"]);

    let value: Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let heavy = row(&value, "ext/heavy");
    assert_eq!(heavy["build_failed"], Value::Null);
    assert_eq!(heavy["removed_crates"], serde_json::json!(["leaf v0.1.0"]));
    assert_eq!(heavy["dependency"]["key"], "ext");
    assert_eq!(heavy["dependency"]["feature"], "heavy");
    assert_eq!(heavy["dependency"]["places"], serde_json::json!(["member"]));
    assert!(
        row(&value, "ext/needed")["build_failed"]
            .as_str()
            .unwrap()
            .contains("needs `needed`")
    );
    assert_eq!(read_manifests(dir.path()), before);
}

#[test]
fn without_the_flag_nothing_about_dependencies_appears() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), false);
    write(
        &dir.path().join("ws/app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[features]\ndefault = [\"x\"]\nx = []\n\n[dependencies]\next = { path = \"../../ext\", features = [\"heavy\", \"needed\"] }\n",
        ),
    );

    let text = success_stdout(&run(dir.path(), &["ablate"]));
    let json = success_stdout(&run(dir.path(), &["ablate", "--json"]));

    assert!(
        !text.contains("ext/") && !text.contains("throw-away"),
        "{text}"
    );
    assert!(!json.contains("dependency"), "{json}");
}

#[test]
fn unused_lists_the_dependency_feature_that_saves_a_crate() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), false);

    let value: Value = serde_json::from_str(&success_stdout(&run(
        dir.path(),
        &["unused", "--dep-features", "--json"],
    )))
    .unwrap();

    let candidates = value["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1, "{value}");
    assert_eq!(candidates[0]["feature"], "ext/heavy");
    assert_eq!(value["skipped"]["required"], 1);
}

#[test]
fn suggest_names_the_member_declaration_to_edit() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), false);

    let text = success_stdout(&run(dir.path(), &["suggest", "--dep-features"]));

    assert!(
        text.contains("remove \"heavy\" from the features of `ext`"),
        "{text}"
    );
}

#[test]
fn a_feature_inherited_from_the_workspace_root_is_marked_as_affecting_other_members() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), true);
    let before = read_manifests(dir.path());

    let text = success_stdout(&run(dir.path(), &["suggest", "--dep-features"]));
    let json: Value = serde_json::from_str(&success_stdout(&run(
        dir.path(),
        &["suggest", "--dep-features", "--json"],
    )))
    .unwrap();

    assert!(
        text.contains("[workspace.dependencies] in the workspace root")
            && text.contains("affects every member that inherits it"),
        "{text}"
    );
    let change = &json["proposals"][0]["changes"][0];
    assert_eq!(change["kind"], "remove_dependency_feature");
    assert_eq!(change["places"], serde_json::json!(["workspace_root"]));
    assert_eq!(read_manifests(dir.path()), before);
}

#[test]
fn a_feature_can_be_picked_by_name_and_the_plan_lists_the_copy_builds() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), false);

    let only: Value = serde_json::from_str(&success_stdout(&run(
        dir.path(),
        &[
            "ablate",
            "--dep-features",
            "--feature",
            "ext/heavy",
            "--json",
        ],
    )))
    .unwrap();
    let plan: Value = serde_json::from_str(&success_stdout(&run(
        dir.path(),
        &["ablate", "--dep-features", "--plan", "--json"],
    )))
    .unwrap();

    assert_eq!(only["rows"].as_array().unwrap().len(), 1);
    assert_eq!(plan["in_copy"], true);
    let builds = plan["builds"].as_array().unwrap();
    assert_eq!(builds.len(), 3, "baseline and two dependency features");
    assert!(
        builds
            .iter()
            .any(|b| b["feature"] == "ext/heavy" && b["dependency"] == true)
    );
}

#[test]
fn an_unknown_dependency_feature_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), false);

    let out = run(
        dir.path(),
        &["ablate", "--dep-features", "--feature", "ext/nope"],
    );

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("ext/nope"));
}
