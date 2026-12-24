//! End-to-end: `cargo bonsai time --by kind` against a real, offline cargo project with a
//! build script and a proc-macro.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test code"
)]

pub mod support;

use std::path::Path;

use support::{bonsai, manifest, success_stdout, write};

/// `app` depends on `with_script` (has a build.rs) and `derive_it` (a proc-macro).
fn project(root: &Path) {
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

#[test]
fn separates_build_scripts_and_proc_macros_from_normal_compiles() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = bonsai()
        .args(["time", "--by", "kind", "--manifest-path"])
        .arg(dir.path().join("app/Cargo.toml"))
        .output()
        .unwrap();

    let stdout = success_stdout(&out);
    let row = |label: &str| {
        stdout
            .lines()
            .find(|l| l.starts_with(label))
            .unwrap_or_else(|| panic!("no `{label}` row in:\n{stdout}"))
            .to_owned()
    };
    // app and with_script are normal compiles; with_script's build.rs is compiled and run once.
    assert!(row("compile ").contains("  2  "), "{stdout}");
    assert!(row("build script compile").contains("  1  "), "{stdout}");
    assert!(row("build script run").contains("  1  "), "{stdout}");
    assert!(row("proc-macro ").contains("  1  "), "{stdout}");
    assert!(
        stdout.contains("derive_it v0.2.0\n"),
        "proc-macro listed by name: {stdout}"
    );
    assert!(
        stdout.contains("with_script v0.1.0 @ build-script (run)"),
        "{stdout}"
    );
    assert!(stdout.contains("critical path"), "{stdout}");
    assert!(!dir.path().join("app/target").exists());
}

#[test]
fn json_has_the_kind_schema_and_the_default_output_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let manifest_path = dir.path().join("app/Cargo.toml");

    let by_kind = bonsai()
        .args(["--json", "time", "--by", "kind", "--manifest-path"])
        .arg(&manifest_path)
        .output()
        .unwrap();
    let plain = bonsai()
        .args(["time", "--manifest-path"])
        .arg(&manifest_path)
        .output()
        .unwrap();

    let value: serde_json::Value = serde_json::from_str(&success_stdout(&by_kind)).unwrap();
    let kinds: Vec<&str> = value["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "compile",
            "build_script_compile",
            "build_script_run",
            "proc_macro"
        ]
    );
    assert_eq!(value["slowest_proc_macros"][0]["name"], "derive_it");
    assert_eq!(value["unknown_units"], 0);
    assert_eq!(value["built_more_than_once"], serde_json::json!([]));
    let plain = success_stdout(&plain);
    assert!(
        !plain.contains("share") && !plain.contains("slowest"),
        "{plain}"
    );
}

#[test]
fn an_explicit_target_still_classifies_and_reports_no_repeated_builds_for_the_host() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let host = std::process::Command::new("rustc")
        .arg("-vV")
        .output()
        .unwrap();
    let host = String::from_utf8(host.stdout)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_owned))
        .unwrap();

    let out = bonsai()
        .args(["time", "--by", "kind", "--target", &host, "--manifest-path"])
        .arg(dir.path().join("app/Cargo.toml"))
        .output()
        .unwrap();

    let stdout = success_stdout(&out);
    assert!(stdout.contains("proc-macro "), "{stdout}");
    assert!(stdout.contains("derive_it v0.2.0"), "{stdout}");
    assert!(!stdout.contains("built more than once"), "{stdout}");
}

#[test]
fn by_kind_cannot_be_combined_with_sections() {
    let out = bonsai()
        .args(["time", "--by", "kind", "--sections"])
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be used with"));
}

#[test]
fn an_unreadable_manifest_fails_before_any_build() {
    let dir = tempfile::tempdir().unwrap();

    let out = bonsai()
        .args(["time", "--by", "kind", "--manifest-path"])
        .arg(dir.path().join("missing/Cargo.toml"))
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("cargo metadata"));
}

/// `derive_it` (a proc-macro) uses `hostonly` and `shared`; `app` uses `derive_it` and `shared`.
fn host_project(root: &Path) {
    for name in ["hostonly", "shared"] {
        write(
            &root.join(name).join("Cargo.toml"),
            &manifest(name, "0.3.0", ""),
        );
        write(&root.join(name).join("src/lib.rs"), "pub fn f() {}\n");
    }
    write(
        &root.join("derive_it/Cargo.toml"),
        &manifest(
            "derive_it",
            "0.2.0",
            "\n[lib]\nproc-macro = true\n\n[dependencies]\nhostonly = { path = \"../hostonly\" }\nshared = { path = \"../shared\" }\n",
        ),
    );
    write(
        &root.join("derive_it/src/lib.rs"),
        "extern crate proc_macro;\nuse proc_macro::TokenStream;\n\
         #[proc_macro]\npub fn nothing(_: TokenStream) -> TokenStream {\n    hostonly::f();\n    shared::f();\n    TokenStream::new()\n}\n",
    );
    write(
        &root.join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[dependencies]\nderive_it = { path = \"../derive_it\" }\nshared = { path = \"../shared\" }\n",
        ),
    );
    write(
        &root.join("app/src/lib.rs"),
        "derive_it::nothing!();\npub fn g() { shared::f() }\n",
    );
}

#[test]
fn host_deps_separates_host_only_libraries_and_lists_the_shared_ones() {
    let dir = tempfile::tempdir().unwrap();
    host_project(dir.path());
    let manifest_path = dir.path().join("app/Cargo.toml");

    let out = bonsai()
        .args(["time", "--by", "kind", "--host-deps", "--manifest-path"])
        .arg(&manifest_path)
        .output()
        .unwrap();
    let plain = bonsai()
        .args(["time", "--by", "kind", "--manifest-path"])
        .arg(&manifest_path)
        .output()
        .unwrap();

    let stdout = success_stdout(&out);
    let row = |label: &str| {
        stdout
            .lines()
            .find(|l| l.starts_with(label))
            .unwrap_or_else(|| panic!("no `{label}` row in:\n{stdout}"))
            .to_owned()
    };
    assert!(row("host dependency").contains("  1  "), "{stdout}");
    // app and the shared library stay normal compiles.
    assert!(row("compile ").contains("  2  "), "{stdout}");
    let (_, shared) = stdout.split_once("shared with the host side").unwrap();
    assert!(shared.contains("shared v0.3.0"), "{stdout}");
    assert!(!shared.contains("hostonly"), "{stdout}");
    let plain = success_stdout(&plain);
    assert!(!plain.contains("host dependency"), "{plain}");
    assert!(
        plain
            .lines()
            .any(|l| l.starts_with("compile ") && l.contains("  3  ")),
        "{plain}"
    );
}

#[test]
fn host_deps_needs_by_kind() {
    let out = bonsai().args(["time", "--host-deps"]).output().unwrap();

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--by"));
}
