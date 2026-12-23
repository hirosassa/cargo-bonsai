//! End-to-end: `cargo bonsai versions` on real (offline, path-only) projects.
#![expect(clippy::unwrap_used, clippy::indexing_slicing, reason = "test code")]

use std::path::Path;
use std::process::Output;

pub mod support;

use support::{bonsai, manifest, success_stdout, write};

/// A library `dir` whose package is `name` at `version`, depending on `deps` (TOML lines).
fn krate(root: &Path, dir: &str, name: &str, version: &str, deps: &[&str]) {
    let tail = if deps.is_empty() {
        String::new()
    } else {
        format!("\n[dependencies]\n{}\n", deps.join("\n"))
    };
    write(
        &root.join(dir).join("Cargo.toml"),
        &manifest(name, version, &tail),
    );
    write(&root.join(dir).join("src/lib.rs"), "");
}

fn versions(manifest_path: &Path, extra: &[&str]) -> Output {
    bonsai()
        .args(["versions", "--offline", "--manifest-path"])
        .arg(manifest_path)
        .args(extra)
        .output()
        .unwrap()
}

/// `app` uses `dep_a` (leaf 0.1.0) and `dep_b` (leaf 0.2.0): two versions that cannot unify
/// without a bump. `ok` is shared by both and appears once.
fn two_leaf_versions(second_leaf: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(root, "ok", "ok", "1.0.0", &[]);
    krate(root, "leaf_old", "leaf", "0.1.0", &[]);
    krate(root, "leaf_new", "leaf", second_leaf, &[]);
    let ok = "ok = { path = \"../ok\" }";
    krate(
        root,
        "dep_a",
        "dep_a",
        "0.1.0",
        &[ok, "leaf = { path = \"../leaf_old\" }"],
    );
    krate(
        root,
        "dep_b",
        "dep_b",
        "0.1.0",
        &[ok, "leaf = { path = \"../leaf_new\" }"],
    );
    krate(
        root,
        "app",
        "app",
        "0.1.0",
        &[
            "dep_a = { path = \"../dep_a\" }",
            "dep_b = { path = \"../dep_b\" }",
        ],
    );
    dir
}

#[test]
fn lists_each_version_with_who_pulls_it_in() {
    let dir = two_leaf_versions("0.2.0");

    let out = success_stdout(&versions(&dir.path().join("app/Cargo.toml"), &[]));

    assert!(out.contains("leaf: 2 versions"), "{out}");
    assert!(out.contains("leaf v0.1.0"), "{out}");
    assert!(out.contains("pulled in by: dep_a v0.1.0"), "{out}");
    assert!(out.contains("pulled in by: dep_b v0.1.0"), "{out}");
    assert!(
        out.contains("not compatible with 0.2.0"),
        "0.1 and 0.2 are different caret ranges: {out}"
    );
    assert!(
        !out.contains("ok: "),
        "a shared crate is not a duplicate: {out}"
    );
}

#[test]
fn semver_compatible_versions_get_the_cargo_update_command() {
    let dir = two_leaf_versions("0.1.5");

    let out = success_stdout(&versions(&dir.path().join("app/Cargo.toml"), &[]));

    assert!(
        out.contains("compatible: cargo update -p leaf@0.1.0 --precise 0.1.5"),
        "{out}"
    );
}

#[test]
fn json_lists_versions_parents_and_the_size_note() {
    let dir = two_leaf_versions("0.2.0");

    let out = bonsai()
        .args(["--json", "versions", "--offline", "--manifest-path"])
        .arg(dir.path().join("app/Cargo.toml"))
        .output()
        .unwrap();

    let value: serde_json::Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    assert_eq!(value["duplicate_crates"], 1);
    assert_eq!(value["extra_versions"], 1);
    let leaf = &value["crates"][0];
    assert_eq!(leaf["name"], "leaf");
    assert_eq!(leaf["versions"][0]["version"], "0.1.0");
    assert_eq!(
        leaf["versions"][0]["parents"][0]
            .as_str()
            .unwrap()
            .split(' ')
            .next(),
        Some("dep_a")
    );
    assert_eq!(leaf["versions"][0]["unify"], "needs_bump");
    assert_eq!(leaf["versions"][1]["unify"], "target");
    assert!(value["notes"][0].as_str().unwrap().contains("Binary size"));
}

#[test]
fn a_build_without_repeats_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(root, "leaf", "leaf", "0.1.0", &[]);
    krate(
        root,
        "app",
        "app",
        "0.1.0",
        &["leaf = { path = \"../leaf\" }"],
    );

    let out = success_stdout(&versions(&root.join("app/Cargo.toml"), &[]));

    assert_eq!(out, "No crate is built in more than one version.\n");
}

#[test]
fn workspace_covers_versions_spread_over_different_members() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Outside the workspace: a path dependency inside it would become a member itself, and
    // two members cannot share the name `leaf`.
    krate(root, "leaf_old", "leaf", "0.1.0", &[]);
    krate(root, "leaf_new", "leaf", "0.2.0", &[]);
    let ws = root.join("ws");
    krate(
        &ws,
        "m1",
        "m1",
        "0.1.0",
        &["leaf = { path = \"../../leaf_old\" }"],
    );
    krate(
        &ws,
        "m2",
        "m2",
        "0.1.0",
        &["leaf = { path = \"../../leaf_new\" }"],
    );
    write(
        &ws.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"m1\", \"m2\"]\n",
    );

    let each = success_stdout(&versions(&ws.join("Cargo.toml"), &["-p", "m1"]));
    let all = success_stdout(&versions(&ws.join("Cargo.toml"), &["--workspace"]));

    assert!(each.contains("No crate"), "m1 alone has one leaf: {each}");
    assert!(all.contains("leaf: 2 versions"), "{all}");
    assert!(all.contains("pulled in by: m1 v0.1.0"), "{all}");
    assert!(all.contains("pulled in by: m2 v0.1.0"), "{all}");
}

#[test]
fn workspace_and_package_cannot_be_combined() {
    let dir = two_leaf_versions("0.2.0");

    let out = versions(
        &dir.path().join("app/Cargo.toml"),
        &["--workspace", "-p", "app"],
    );

    assert!(!out.status.success());
}

#[test]
fn time_adds_compile_times_and_the_saving_of_dropping_the_old_version() {
    let dir = two_leaf_versions("0.2.0");

    let out = success_stdout(&versions(
        &dir.path().join("app/Cargo.toml"),
        &["--time", "--jobs", "1"],
    ));

    assert!(
        out.contains("leaf: 2 versions, unifying saves about "),
        "{out}"
    );
    assert!(
        out.contains("dropping it saves about ") && out.contains("1 packages"),
        "{out}"
    );
    // The highest version stays, so it has a time but no saving.
    let target = out
        .lines()
        .skip_while(|l| !l.contains("leaf v0.2.0"))
        .nth(3);
    assert!(
        target.is_some_and(|l| l.starts_with("    compile time: ") && !l.contains("dropping")),
        "{out}"
    );
    assert!(out.contains("wall-clock sums"), "{out}");
}

#[test]
fn json_with_time_carries_the_savings_and_the_time_note() {
    let dir = two_leaf_versions("0.2.0");

    let out = bonsai()
        .args([
            "--json",
            "versions",
            "--time",
            "--offline",
            "--manifest-path",
        ])
        .arg(dir.path().join("app/Cargo.toml"))
        .output()
        .unwrap();

    let value: serde_json::Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    assert_eq!(value["saving"]["crates"], 1);
    assert!(value["saving"]["seconds"].as_f64().unwrap() >= 0.0);
    let versions = &value["crates"][0]["versions"];
    assert_eq!(versions[0]["saving"]["crates"], 1);
    assert!(versions[0]["time_seconds"].is_number());
    assert!(versions[1].get("saving").is_none());
    assert_eq!(value["notes"].as_array().unwrap().len(), 2);
}

#[test]
fn time_with_workspace_builds_every_member() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(root, "leaf_old", "leaf", "0.1.0", &[]);
    krate(root, "leaf_new", "leaf", "0.2.0", &[]);
    let ws = root.join("ws");
    krate(
        &ws,
        "m1",
        "m1",
        "0.1.0",
        &["leaf = { path = \"../../leaf_old\" }"],
    );
    krate(
        &ws,
        "m2",
        "m2",
        "0.1.0",
        &["leaf = { path = \"../../leaf_new\" }"],
    );
    write(
        &ws.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"m1\", \"m2\"]\n",
    );

    let out = success_stdout(&versions(
        &ws.join("Cargo.toml"),
        &["--workspace", "--time"],
    ));

    assert!(
        out.contains("leaf: 2 versions, unifying saves about "),
        "{out}"
    );
    assert!(out.contains("compile time: "), "{out}");
}

#[test]
fn time_without_duplicates_does_not_build() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(root, "leaf", "leaf", "0.1.0", &[]);
    krate(
        root,
        "app",
        "app",
        "0.1.0",
        &["leaf = { path = \"../leaf\" }"],
    );
    // A source error would fail a build, so success shows that none was run.
    write(&root.join("app/src/lib.rs"), "this is not rust");

    let out = success_stdout(&versions(&root.join("app/Cargo.toml"), &["--time"]));

    assert_eq!(out, "No crate is built in more than one version.\n");
}

#[test]
fn release_and_jobs_need_time() {
    let dir = two_leaf_versions("0.2.0");

    let release = versions(&dir.path().join("app/Cargo.toml"), &["--release"]);
    let jobs = versions(&dir.path().join("app/Cargo.toml"), &["--jobs", "2"]);

    assert!(!release.status.success());
    assert!(!jobs.status.success());
}
