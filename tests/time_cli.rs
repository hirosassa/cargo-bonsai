//! End-to-end: `cargo bonsai time` against a real, offline cargo project.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::fs;
use std::process::Command;

fn project(root: &std::path::Path, dir: &str, manifest: &str, lib: &str) {
    let base = root.join(dir);
    fs::create_dir_all(base.join("src")).unwrap();
    fs::write(base.join("Cargo.toml"), manifest).unwrap();
    fs::write(base.join("src/lib.rs"), lib).unwrap();
}

#[test]
fn lists_every_compiled_crate_with_its_features_and_leaves_target_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(
        root,
        "dep",
        "[package]\nname = \"dep\"\nversion = \"0.2.0\"\nedition = \"2021\"\n\n[features]\nrt = []\n",
        "pub fn f() {}\n",
    );
    project(
        root,
        "app",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep = { path = \"../dep\", features = [\"rt\"] }\n",
        "pub fn g() { dep::f() }\n",
    );

    let out = Command::new(env!("CARGO_BIN_EXE_cargo-bonsai"))
        .args(["bonsai", "time", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .output()
        .unwrap();

    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("dep v0.2.0  [rt]"), "{stdout}");
    assert!(stdout.contains("app v0.1.0"), "{stdout}");
    assert!(stdout.contains("build took"), "{stdout}");
    assert!(
        !root.join("app/target").exists(),
        "user's target/ must be untouched"
    );
}

#[test]
fn a_failing_build_reports_cargos_error() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(
        root,
        "app",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        "this is not rust\n",
    );

    let out = Command::new(env!("CARGO_BIN_EXE_cargo-bonsai"))
        .args(["bonsai", "time", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("`cargo build` failed"));
}

#[test]
fn package_and_release_flags_reach_cargo_build() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let manifest = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
    };
    project(root, "a", &manifest("only_a"), "pub fn f() {}\n");
    project(root, "b", &manifest("only_b"), "pub fn f() {}\n");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_cargo-bonsai"))
        .args([
            "bonsai",
            "time",
            "-p",
            "only_a",
            "--release",
            "--manifest-path",
        ])
        .arg(root.join("Cargo.toml"))
        .output()
        .unwrap();

    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("only_a v0.1.0"), "{stdout}");
    assert!(!stdout.contains("only_b"), "{stdout}");
}

#[test]
fn json_output_has_units_and_the_critical_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(
        root,
        "app",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        "pub fn g() {}\n",
    );

    let out = Command::new(env!("CARGO_BIN_EXE_cargo-bonsai"))
        .args(["bonsai", "time", "--json", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json.pointer("/units/0/name").unwrap(), "app");
    assert!(json.pointer("/units/0/seconds").unwrap().as_f64().unwrap() > 0.0);
    assert_eq!(json.pointer("/critical_path/0").unwrap(), "app v0.1.0");
}
