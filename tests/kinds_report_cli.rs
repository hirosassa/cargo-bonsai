//! End-to-end: `--kinds` on `report` and `versions --time` against real (offline, path-only)
//! projects with a build script and a proc-macro.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "test code"
)]

use std::path::Path;

pub mod support;

use support::{bonsai, manifest, success_stdout, write};

/// `app` depends on `with_script` (has a build.rs) and `derive_it` (a proc-macro).
fn report_project(root: &Path) {
    write(
        &root.join("with_script/Cargo.toml"),
        &manifest("with_script", "0.1.0", "build = \"build.rs\"\n"),
    );
    write(&root.join("with_script/build.rs"), "fn main() {}\n");
    write(&root.join("with_script/src/lib.rs"), "pub fn f() {}\n");
    write(
        &root.join("derive_it/Cargo.toml"),
        &manifest("derive_it", "0.2.0", "\n[lib]\nproc-macro = true\n"),
    );
    write(
        &root.join("derive_it/src/lib.rs"),
        "extern crate proc_macro;\nuse proc_macro::TokenStream;\n\
         #[proc_macro]\npub fn nothing(_: TokenStream) -> TokenStream { TokenStream::new() }\n",
    );
    write(
        &root.join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[dependencies]\nwith_script = { path = \"../with_script\" }\nderive_it = { path = \"../derive_it\" }\n",
        ),
    );
    write(
        &root.join("app/src/lib.rs"),
        "derive_it::nothing!();\npub fn g() { with_script::f() }\n",
    );
}

fn report(root: &Path, extra: &[&str]) -> std::process::Output {
    bonsai()
        .args(["report", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .args(extra)
        .output()
        .unwrap()
}

fn column_values(line: &str) -> Vec<f64> {
    line.split_whitespace()
        .filter_map(|word| word.strip_suffix('s'))
        .filter_map(|n| n.parse().ok())
        .collect()
}

#[test]
fn report_kinds_attributes_build_script_and_proc_macro_time_to_their_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    report_project(dir.path());

    let out = success_stdout(&report(dir.path(), &["--kinds"]));

    let line = |name: &str| {
        out.lines()
            .find(|l| l.contains(&format!("{name} v")) && !l.contains("itself"))
            .unwrap_or_else(|| panic!("no `{name}` row in:\n{out}"))
            .to_owned()
    };
    // excl, incl, excl script, excl macro
    let script = column_values(&line("with_script"));
    let derive = column_values(&line("derive_it"));
    assert!(out.contains("excl script  excl macro"), "{out}");
    assert!(script[2] > 0.0 && script[3].abs() < 1e-9, "{out}");
    assert!(derive[3] > 0.0 && derive[2].abs() < 1e-9, "{out}");
}

#[test]
fn report_without_kinds_is_unchanged_and_json_only_has_kind_fields_with_kinds() {
    let dir = tempfile::tempdir().unwrap();
    report_project(dir.path());

    let plain = success_stdout(&report(dir.path(), &[]));
    let plain_json = success_stdout(
        &bonsai()
            .args(["--json", "report", "--manifest-path"])
            .arg(dir.path().join("app/Cargo.toml"))
            .output()
            .unwrap(),
    );
    let kinds_json = success_stdout(
        &bonsai()
            .args(["--json", "report", "--kinds", "--manifest-path"])
            .arg(dir.path().join("app/Cargo.toml"))
            .output()
            .unwrap(),
    );

    assert!(!plain.contains("excl script"), "{plain}");
    let plain_json: serde_json::Value = serde_json::from_str(&plain_json).unwrap();
    let kinds_json: serde_json::Value = serde_json::from_str(&kinds_json).unwrap();
    assert!(plain_json["own"].get("build_script_seconds").is_none());
    assert!(kinds_json["own"]["build_script_seconds"].is_number());
    assert!(kinds_json["dependencies"][0]["exclusive"]["proc_macro_seconds"].is_number());
}

/// Two versions of `leaf`, the old one with a build script.
fn two_leaf_versions(root: &Path) {
    write(
        &root.join("leaf_old/Cargo.toml"),
        &manifest("leaf", "0.1.0", "build = \"build.rs\"\n"),
    );
    write(&root.join("leaf_old/build.rs"), "fn main() {}\n");
    write(&root.join("leaf_old/src/lib.rs"), "");
    write(
        &root.join("leaf_new/Cargo.toml"),
        &manifest("leaf", "0.2.0", ""),
    );
    write(&root.join("leaf_new/src/lib.rs"), "");
    for (dir, leaf) in [("dep_a", "leaf_old"), ("dep_b", "leaf_new")] {
        write(
            &root.join(dir).join("Cargo.toml"),
            &manifest(
                dir,
                "0.1.0",
                &format!("\n[dependencies]\nleaf = {{ path = \"../{leaf}\" }}\n"),
            ),
        );
        write(&root.join(dir).join("src/lib.rs"), "");
    }
    write(
        &root.join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[dependencies]\ndep_a = { path = \"../dep_a\" }\ndep_b = { path = \"../dep_b\" }\n",
        ),
    );
    write(&root.join("app/src/lib.rs"), "");
}

fn versions(root: &Path, extra: &[&str]) -> std::process::Output {
    bonsai()
        .args(["versions", "--offline", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn versions_time_kinds_splits_each_versions_time() {
    let dir = tempfile::tempdir().unwrap();
    two_leaf_versions(dir.path());

    let out = success_stdout(&versions(dir.path(), &["--time", "--kinds", "--jobs", "1"]));
    let plain = success_stdout(&versions(dir.path(), &["--time", "--jobs", "1"]));

    let old = out
        .lines()
        .skip_while(|l| !l.contains("leaf v0.1.0"))
        .find(|l| l.contains("compile time"))
        .unwrap();
    assert!(old.contains("(build script "), "{out}");
    assert!(old.contains(", proc-macro 0.00s)"), "{out}");
    assert!(!plain.contains("build script"), "{plain}");
}

#[test]
fn versions_kinds_needs_time() {
    let dir = tempfile::tempdir().unwrap();
    two_leaf_versions(dir.path());

    let out = versions(dir.path(), &["--kinds"]);

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--time"));
}
