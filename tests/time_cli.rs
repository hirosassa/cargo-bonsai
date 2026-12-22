//! End-to-end: `cargo bonsai time` against a real, offline cargo project.
#![expect(clippy::unwrap_used, reason = "test code")]

pub mod support;

use support::{bonsai, manifest, success_stdout, write};

#[test]
fn lists_every_compiled_crate_with_its_features_and_leaves_target_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        &root.join("dep/Cargo.toml"),
        &manifest("dep", "0.2.0", "\n[features]\nrt = []\n"),
    );
    write(&root.join("dep/src/lib.rs"), "pub fn f() {}\n");
    write(
        &root.join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[dependencies]\ndep = { path = \"../dep\", features = [\"rt\"] }\n",
        ),
    );
    write(&root.join("app/src/lib.rs"), "pub fn g() { dep::f() }\n");

    let out = bonsai()
        .args(["time", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .output()
        .unwrap();

    let stdout = success_stdout(&out);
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
    write(&root.join("app/Cargo.toml"), &manifest("app", "0.1.0", ""));
    write(&root.join("app/src/lib.rs"), "this is not rust\n");

    let out = bonsai()
        .args(["time", "--manifest-path"])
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
    write(&root.join("a/Cargo.toml"), &manifest("only_a", "0.1.0", ""));
    write(&root.join("a/src/lib.rs"), "pub fn f() {}\n");
    write(&root.join("b/Cargo.toml"), &manifest("only_b", "0.1.0", ""));
    write(&root.join("b/src/lib.rs"), "pub fn f() {}\n");
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
    );

    let out = bonsai()
        .args(["time", "-p", "only_a", "--release", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .output()
        .unwrap();

    let stdout = success_stdout(&out);
    assert!(stdout.contains("only_a v0.1.0"), "{stdout}");
    assert!(!stdout.contains("only_b"), "{stdout}");
}

#[test]
fn json_output_has_units_and_the_critical_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(&root.join("app/Cargo.toml"), &manifest("app", "0.1.0", ""));
    write(&root.join("app/src/lib.rs"), "pub fn g() {}\n");

    let out = bonsai()
        .args(["time", "--json", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .output()
        .unwrap();

    let json: serde_json::Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    assert_eq!(json.pointer("/units/0/name").unwrap(), "app");
    assert!(json.pointer("/units/0/seconds").unwrap().as_f64().unwrap() > 0.0);
    assert_eq!(json.pointer("/critical_path/0").unwrap(), "app v0.1.0");
}

#[test]
fn a_failing_cargo_run_is_printed_as_one_error_line() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope/Cargo.toml");

    let out = bonsai()
        .args(["time", "--manifest-path"])
        .arg(&missing)
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("error: `cargo build` failed: "),
        "{stderr}"
    );
    assert!(stderr.contains("does not exist"), "{stderr}");
    assert!(
        stderr.ends_with('\n') && !stderr.trim_end().contains("\nerror: "),
        "{stderr}"
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}

#[test]
fn sections_break_a_single_crate_down_into_frontend_and_codegen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(&root.join("app/Cargo.toml"), &manifest("app", "0.1.0", ""));
    write(&root.join("app/src/lib.rs"), "pub fn g() {}\n");
    let manifest_path = root.join("app/Cargo.toml");

    let text = bonsai()
        .args(["time", "--sections", "--manifest-path"])
        .arg(&manifest_path)
        .output()
        .unwrap();
    let json = bonsai()
        .args(["time", "--sections", "--json", "--manifest-path"])
        .arg(&manifest_path)
        .output()
        .unwrap();

    // Cargo's section names are an implementation detail: this fails if they change.
    let stdout = success_stdout(&text);
    assert!(
        stdout.contains("frontend ") && stdout.contains("codegen "),
        "{stdout}"
    );
    let json: serde_json::Value = serde_json::from_str(&success_stdout(&json)).unwrap();
    let names: Vec<&str> = json
        .pointer("/units/0/sections")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"frontend") && names.contains(&"codegen"),
        "{names:?}"
    );
}
