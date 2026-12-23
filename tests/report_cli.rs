//! End-to-end: `cargo bonsai report` on real (offline, path-only) projects.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::fs;
use std::path::Path;
use std::process::Output;

pub mod support;

use support::{bonsai, manifest, success_stdout, write};

fn krate(root: &Path, dir: &str, manifest_tail: &str, lib: &str) {
    write(
        &root.join(dir).join("Cargo.toml"),
        &manifest(dir, "0.1.0", manifest_tail),
    );
    write(&root.join(dir).join("src/lib.rs"), lib);
}

fn report(manifest_path: &Path, extra: &[&str]) -> Output {
    bonsai()
        .args(["report", "--offline", "--manifest-path"])
        .arg(manifest_path)
        .args(extra)
        .output()
        .unwrap()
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
    if with_bin {
        fs::remove_file(app.join("src/lib.rs")).unwrap();
        write(
            &app.join("src/main.rs"),
            "fn main() { dep::f(); other::g(); }\n",
        );
    }
    dir
}

#[test]
fn lists_every_direct_dependency_with_sizes_for_a_binary() {
    let dir = workspace_like(true);

    let text = success_stdout(&report(&dir.path().join("app/Cargo.toml"), &[]));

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

    let text = success_stdout(&report(&dir.path().join("app/Cargo.toml"), &[]));

    assert!(text.contains("dep v0.1.0"), "{text}");
    assert!(!text.contains("excl size"), "{text}");
}

#[test]
fn top_limits_the_rows() {
    let dir = workspace_like(true);

    let text = success_stdout(&report(&dir.path().join("app/Cargo.toml"), &["--top", "1"]));

    let rows = text.lines().filter(|l| l.contains(" v0.1.0")).count();
    // One dependency row plus the header (`dependency of app v0.1.0`).
    assert_eq!(rows, 2, "{text}");
}

#[test]
fn json_output_has_one_entry_per_dependency_with_sizes_for_a_binary() {
    let dir = workspace_like(true);

    let text = success_stdout(&report(&dir.path().join("app/Cargo.toml"), &["--json"]));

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
fn a_dependency_whose_lib_name_differs_from_its_package_name_is_sized() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(
        root,
        "renamed-pkg",
        "\n[lib]\nname = \"other_lib\"\n",
        "#[inline(never)]\npub fn work(n: u64) -> u64 { (0..n).fold(1, |a, b| a.wrapping_mul(b | 1).wrapping_add(17)) }\n",
    );
    krate(
        root,
        "app",
        "\n[dependencies]\nrenamed-pkg = { path = \"../renamed-pkg\" }\n",
        "",
    );
    fs::remove_file(root.join("app/src/lib.rs")).unwrap();
    write(
        &root.join("app/src/main.rs"),
        "fn main() { println!(\"{}\", other_lib::work(std::env::args().count() as u64)); }\n",
    );

    let text = success_stdout(&report(&root.join("app/Cargo.toml"), &["--json"]));

    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json.pointer("/dependencies/0/name").unwrap(), "renamed-pkg");
    let bytes = json
        .pointer("/dependencies/0/exclusive/bytes")
        .unwrap()
        .as_u64()
        .unwrap();
    assert!(bytes > 0, "{text}");
}

#[test]
fn json_output_of_a_library_has_null_sizes() {
    let dir = workspace_like(false);

    let text = success_stdout(&report(&dir.path().join("app/Cargo.toml"), &["--json"]));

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
    write(&app.join("src/bin/second.rs"), "fn main() {}\n");
    let manifest_path = app.join("Cargo.toml");

    let without = report(&manifest_path, &[]);
    let with = report(&manifest_path, &["--bin", "app"]);

    assert!(!without.status.success());
    assert!(
        String::from_utf8_lossy(&without.stderr).contains("several binaries"),
        "{}",
        String::from_utf8_lossy(&without.stderr)
    );
    assert!(success_stdout(&with).contains("excl size"));
}

#[test]
fn a_workspace_without_a_package_selection_fails_before_building() {
    let dir = workspace_like(true);
    write(
        &dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\", \"dep\"]\nresolver = \"2\"\n",
    );

    let out = report(&dir.path().join("Cargo.toml"), &[]);

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr,
        "error: several packages were examined (app, bdep, dep, leaf, macros, other); choose one with -p\n"
    );
    assert!(
        !dir.path().join("target").exists(),
        "no build should have started"
    );
}

#[test]
fn by_module_and_duplicates_add_sections_to_a_binary_report() {
    let dir = workspace_like(true);

    let text = success_stdout(&report(
        &dir.path().join("app/Cargo.toml"),
        &[
            "--by",
            "module",
            "--depth",
            "2",
            "--duplicates",
            "--top",
            "50",
        ],
    ));

    assert!(text.contains("size by module (2 path segments"), "{text}");
    assert!(
        text.contains("generic functions instantiated more than once"),
        "{text}"
    );
    assert!(
        text.contains("excl size"),
        "the dependency table stays: {text}"
    );
}

#[test]
fn default_json_has_no_module_or_duplicate_keys() {
    let dir = workspace_like(true);

    let text = success_stdout(&report(&dir.path().join("app/Cargo.toml"), &["--json"]));

    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(
        json.get("modules").is_none() && json.get("duplicates").is_none(),
        "{text}"
    );
}

#[test]
fn json_by_module_lists_modules_and_duplicates() {
    let dir = workspace_like(true);

    let text = success_stdout(&report(
        &dir.path().join("app/Cargo.toml"),
        &["--json", "--by", "module", "--duplicates"],
    ));

    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json.pointer("/modules/depth").unwrap(), 2);
    assert!(json.pointer("/modules/rows/0/bytes").unwrap().is_u64());
    assert!(json.pointer("/duplicates").unwrap().is_array());
}

#[test]
fn by_module_on_a_library_without_a_binary_is_an_error() {
    let dir = workspace_like(false);

    let out = report(&dir.path().join("app/Cargo.toml"), &["--by", "module"]);

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("need a binary to size"));
}
