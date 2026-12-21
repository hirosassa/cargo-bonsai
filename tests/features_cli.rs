//! End-to-end: runs the real binary against real (offline, path-only) cargo projects.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// Writes `Cargo.toml` and an empty `src/lib.rs` for a crate under `root/<dir>`.
fn krate(root: &Path, dir: &str, manifest: &str) {
    let base = root.join(dir);
    fs::create_dir_all(base.join("src")).unwrap();
    fs::write(base.join("Cargo.toml"), manifest).unwrap();
    fs::write(base.join("src/lib.rs"), "").unwrap();
}

fn package(name: &str, version: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n")
}

fn bonsai(app_manifest: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-bonsai"))
        .arg("bonsai")
        .args(args)
        .arg("--manifest-path")
        .arg(app_manifest)
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout.clone()).unwrap()
}

#[test]
fn explains_feature_enabled_through_umbrella_feature() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(
        root,
        "dep",
        &format!(
            "{}\n[features]\ndefault = []\nfull = [\"rt\"]\nrt = []\n",
            package("dep", "0.1.0")
        ),
    );
    krate(
        root,
        "app",
        &format!(
            "{}\n[dependencies]\ndep = {{ path = \"../dep\", default-features = false, features = [\"full\"] }}\n",
            package("app", "0.1.0")
        ),
    );

    let out = bonsai(&root.join("app/Cargo.toml"), &["features", "dep", "rt"]);

    assert_eq!(
        stdout(&out),
        "dep@0.1.0 feature `rt` is enabled because:\n\
         \x20 dep@0.1.0/rt <- enabled by dep@0.1.0/full\n\
         \x20 dep@0.1.0/full <- declared in the manifest of app@0.1.0\n"
    );
}

#[test]
fn reports_a_defined_but_disabled_feature_and_an_undefined_one_differently() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(
        root,
        "dep",
        &format!("{}\n[features]\nrt = []\n", package("dep", "0.1.0")),
    );
    krate(
        root,
        "app",
        &format!(
            "{}\n[dependencies]\ndep = {{ path = \"../dep\" }}\n",
            package("app", "0.1.0")
        ),
    );
    let manifest = root.join("app/Cargo.toml");

    let disabled = bonsai(&manifest, &["features", "dep", "rt"]);
    let undefined = bonsai(&manifest, &["features", "dep", "nope"]);

    assert!(!disabled.status.success());
    assert!(
        String::from_utf8_lossy(&disabled.stderr)
            .contains("feature `rt` is not enabled for `dep@0.1.0`")
    );
    assert!(
        String::from_utf8_lossy(&undefined.stderr).contains("`dep@0.1.0` has no feature `nope`")
    );
}

#[test]
fn dev_dependency_declaration_is_reported_with_its_kind() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(
        root,
        "dep",
        &format!("{}\n[features]\nrt = []\n", package("dep", "0.1.0")),
    );
    krate(
        root,
        "app",
        &format!(
            "{}\n[dependencies]\ndep = {{ path = \"../dep\" }}\n\n[dev-dependencies]\ndep = {{ path = \"../dep\", features = [\"rt\"] }}\n",
            package("app", "0.1.0")
        ),
    );

    let out = bonsai(&root.join("app/Cargo.toml"), &["features", "dep", "rt"]);

    assert_eq!(
        stdout(&out),
        "dep@0.1.0 feature `rt` is enabled because:\n\
         \x20 dep@0.1.0/rt <- declared in the manifest of app@0.1.0 [dev-dependency]\n"
    );
}

#[test]
fn prerelease_path_dependency_keeps_its_edge() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(
        root,
        "dep",
        &format!("{}\n[features]\nrt = []\n", package("dep", "0.1.0-alpha.1")),
    );
    krate(
        root,
        "app",
        &format!(
            "{}\n[dependencies]\ndep = {{ path = \"../dep\", features = [\"rt\"] }}\n",
            package("app", "0.1.0")
        ),
    );

    let out = bonsai(&root.join("app/Cargo.toml"), &["features", "dep", "rt"]);

    assert_eq!(
        stdout(&out),
        "dep@0.1.0-alpha.1 feature `rt` is enabled because:\n\
         \x20 dep@0.1.0-alpha.1/rt <- declared in the manifest of app@0.1.0\n"
    );
}

#[test]
fn same_name_and_version_from_different_sources_stay_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let dup = format!("{}\n[features]\nx = []\ny = []\n", package("dup", "0.1.0"));
    krate(root, "a", &dup);
    krate(root, "b", &dup);
    // cargo rejects two path crates with the same name and version, so serve one over git.
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(root.join("b"))
            .status()
            .unwrap();
        assert!(status.success());
    }
    krate(
        root,
        "app",
        &format!(
            "{}\n[dependencies]\nd1 = {{ package = \"dup\", path = \"../a\", features = [\"x\"] }}\nd2 = {{ package = \"dup\", git = \"file://{}\", features = [\"y\"] }}\n",
            package("app", "0.1.0"),
            root.join("b").display()
        ),
    );
    let manifest = root.join("app/Cargo.toml");

    let ambiguous = bonsai(&manifest, &["features", "dup", "x"]);

    assert!(!ambiguous.status.success());
    let stderr = String::from_utf8_lossy(&ambiguous.stderr).into_owned();
    assert!(stderr.contains("matches several packages"), "{stderr}");
    assert_eq!(stderr.matches("dup@0.1.0 (").count(), 2, "{stderr}");
}

#[test]
fn optional_dependency_is_traced_to_the_feature_that_activates_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(
        root,
        "dep",
        &format!("{}\n[features]\nrt = []\n", package("dep", "0.1.0")),
    );
    krate(
        root,
        "app",
        &format!(
            "{}\n[features]\ndefault = [\"net\"]\nnet = [\"dep:dep\"]\n\n[dependencies]\ndep = {{ path = \"../dep\", optional = true, features = [\"rt\"] }}\n",
            package("app", "0.1.0")
        ),
    );

    let out = bonsai(&root.join("app/Cargo.toml"), &["features", "dep", "rt"]);

    assert_eq!(
        stdout(&out),
        "dep@0.1.0 feature `rt` is enabled because:\n\
         \x20 dep@0.1.0/rt <- enabled by app@0.1.0/dep:dep\n\
         \x20 app@0.1.0/dep:dep <- enabled by app@0.1.0/net\n\
         \x20 app@0.1.0/net <- enabled by app@0.1.0/default\n\
         \x20 app@0.1.0/default <- requested by the user or a workspace member\n"
    );
}
