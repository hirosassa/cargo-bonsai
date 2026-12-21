//! End-to-end: `cargo bonsai report` on real (offline, path-only) projects.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn krate(root: &Path, dir: &str, manifest_tail: &str, lib: &str) {
    let base = root.join(dir);
    fs::create_dir_all(base.join("src")).unwrap();
    fs::write(
        base.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{dir}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{manifest_tail}"
        ),
    )
    .unwrap();
    fs::write(base.join("src/lib.rs"), lib).unwrap();
}

fn report(manifest: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-bonsai"))
        .args(["bonsai", "report", "--offline", "--manifest-path"])
        .arg(manifest)
        .args(extra)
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

/// `app` has `dep` and `other` (both using `leaf`), a proc-macro and a build dependency.
fn workspace_like(with_bin: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(root, "leaf", "", "pub fn leaf() {}\n");
    krate(
        root,
        "dep",
        "\n[dependencies]\nleaf = { path = \"../leaf\" }\n",
        "pub fn f() { leaf::leaf() }\n",
    );
    krate(
        root,
        "other",
        "\n[dependencies]\nleaf = { path = \"../leaf\" }\n",
        "pub fn g() { leaf::leaf() }\n",
    );
    krate(root, "macros", "\n[lib]\nproc-macro = true\n", "");
    krate(root, "bdep", "", "");
    krate(
        root,
        "app",
        "\n[dependencies]\ndep = { path = \"../dep\" }\nother = { path = \"../other\" }\nmacros = { path = \"../macros\" }\n\n[build-dependencies]\nbdep = { path = \"../bdep\" }\n",
        "",
    );
    let app = root.join("app");
    fs::remove_file(app.join("src/lib.rs")).unwrap();
    if with_bin {
        fs::write(
            app.join("src/main.rs"),
            "fn main() { dep::f(); other::g(); }\n",
        )
        .unwrap();
    } else {
        fs::write(app.join("src/lib.rs"), "").unwrap();
    }
    dir
}

#[test]
fn lists_every_direct_dependency_with_sizes_for_a_binary() {
    let dir = workspace_like(true);

    let text = stdout(&report(&dir.path().join("app/Cargo.toml"), &[]));

    for name in ["dep v0.1.0", "other v0.1.0", "macros v0.1.0", "bdep v0.1.0"] {
        assert!(text.contains(name), "{name} missing:\n{text}");
    }
    assert!(text.contains("dependency of app v0.1.0"), "{text}");
    assert!(text.contains("excl size"), "{text}");
    assert!(text.contains("app itself:"), "{text}");
}

#[test]
fn a_library_only_project_has_no_size_columns() {
    let dir = workspace_like(false);

    let text = stdout(&report(&dir.path().join("app/Cargo.toml"), &[]));

    assert!(text.contains("dep v0.1.0"), "{text}");
    assert!(!text.contains("excl size"), "{text}");
}

#[test]
fn top_limits_the_rows() {
    let dir = workspace_like(true);

    let text = stdout(&report(&dir.path().join("app/Cargo.toml"), &["--top", "1"]));

    let rows = text.lines().filter(|l| l.contains(" v0.1.0")).count();
    // One dependency row plus the header (`dependency of app v0.1.0`).
    assert_eq!(rows, 2, "{text}");
}

#[test]
fn json_output_has_one_entry_per_dependency_with_sizes_for_a_binary() {
    let dir = workspace_like(true);

    let text = stdout(&report(&dir.path().join("app/Cargo.toml"), &["--json"]));

    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json.pointer("/sized").unwrap(), true);
    assert!(
        json.pointer("/package")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("app v0.1.0")
    );
    let names: Vec<&str> = json
        .pointer("/dependencies")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.pointer("/name").unwrap().as_str().unwrap())
        .collect();
    for name in ["dep", "other", "macros", "bdep"] {
        assert!(names.contains(&name), "{name} missing: {names:?}");
    }
    assert!(
        json.pointer("/dependencies/0/exclusive/bytes")
            .unwrap()
            .is_u64()
    );
}

#[test]
fn json_output_of_a_library_has_null_sizes() {
    let dir = workspace_like(false);

    let text = stdout(&report(&dir.path().join("app/Cargo.toml"), &["--json"]));

    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json.pointer("/sized").unwrap(), false);
    assert!(
        json.pointer("/dependencies/0/exclusive/bytes")
            .unwrap()
            .is_null()
    );
}

#[test]
fn several_binaries_need_bin_and_then_report_works() {
    let dir = workspace_like(true);
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src/bin")).unwrap();
    fs::write(app.join("src/bin/second.rs"), "fn main() {}\n").unwrap();
    let manifest = app.join("Cargo.toml");

    let without = report(&manifest, &[]);
    let with = report(&manifest, &["--bin", "app"]);

    assert!(!without.status.success());
    assert!(
        String::from_utf8_lossy(&without.stderr).contains("several binaries"),
        "{}",
        String::from_utf8_lossy(&without.stderr)
    );
    assert!(stdout(&with).contains("excl size"));
}

#[test]
fn a_workspace_without_a_package_selection_fails_before_building() {
    let dir = workspace_like(true);
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\", \"dep\"]\nresolver = \"2\"\n",
    )
    .unwrap();

    let out = report(&dir.path().join("Cargo.toml"), &[]);

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("choose one with -p"), "{stderr}");
    assert!(
        !dir.path().join("target").exists(),
        "no build should have started"
    );
}
