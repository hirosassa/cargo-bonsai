//! End-to-end: `cargo bonsai time --what-if` / `--parallelism` against a real, offline cargo
//! project.
#![expect(clippy::unwrap_used, reason = "test code")]

pub mod support;

use std::path::Path;

use support::{bonsai, manifest, success_stdout, write};

/// `app` depends on `dep`, so `dep` is on the only dependency chain.
fn project(root: &Path) {
    write(&root.join("dep/Cargo.toml"), &manifest("dep", "0.2.0", ""));
    write(&root.join("dep/src/lib.rs"), "pub fn f() {}\n");
    write(
        &root.join("app/Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[dependencies]\ndep = { path = \"../dep\" }\n",
        ),
    );
    write(&root.join("app/src/lib.rs"), "pub fn g() { dep::f() }\n");
}

fn time(root: &Path, args: &[&str]) -> std::process::Output {
    bonsai()
        .arg("time")
        .args(args)
        .arg("--manifest-path")
        .arg(root.join("app/Cargo.toml"))
        .output()
        .unwrap()
}

#[test]
fn what_if_names_the_crate_and_both_chains_instead_of_the_table() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = time(dir.path(), &["--what-if", "dep@0.2"]);

    let stdout = success_stdout(&out);
    assert!(
        stdout.contains("what if `dep@0.2` took no time (1 unit set to zero)?"),
        "{stdout}"
    );
    assert!(
        stdout.contains("before: dep v0.2.0 -> app v0.1.0"),
        "{stdout}"
    );
    assert!(
        stdout.contains("after:  dep v0.2.0 -> app v0.1.0"),
        "{stdout}"
    );
    assert!(stdout.contains("not a promise"), "{stdout}");
    assert!(!stdout.contains("build took"), "{stdout}");
}

#[test]
fn what_if_json_has_the_saving() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = time(dir.path(), &["--what-if", "dep", "--json"]);

    let json: serde_json::Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    assert_eq!(json.pointer("/what_if/query").unwrap(), "dep");
    assert_eq!(json.pointer("/what_if/units").unwrap(), 1);
    assert!(
        json.pointer("/what_if/saved_seconds")
            .unwrap()
            .as_f64()
            .unwrap()
            >= 0.0
    );
    assert!(json.get("parallelism").is_none());
}

#[test]
fn an_unknown_crate_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = time(dir.path(), &["--what-if", "nonexistent"]);

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no unit of `nonexistent` in the build"),
        "{stderr}"
    );
}

#[test]
fn parallelism_uses_the_jobs_flag_as_the_thread_count() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = time(dir.path(), &["--parallelism", "-j", "3"]);

    let stdout = success_stdout(&out);
    assert!(stdout.contains("on 3 threads:"), "{stdout}");
    assert!(stdout.contains("verdict:"), "{stdout}");
}

#[test]
fn both_analyses_can_be_asked_for_together() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = time(
        dir.path(),
        &["--what-if", "dep", "--parallelism", "--json", "-j", "2"],
    );

    let json: serde_json::Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    assert_eq!(json.pointer("/parallelism/threads").unwrap(), 2);
    assert!(json.get("what_if").is_some());
}

#[test]
fn the_analyses_do_not_combine_with_sections_or_by() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let cases: [&[&str]; 3] = [
        &["--what-if", "dep", "--sections"],
        &["--parallelism", "--by", "kind"],
        &["--what-if", "dep", "--by", "kind"],
    ];
    for args in cases {
        let out = time(dir.path(), args);

        assert!(!out.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("cannot be used with"), "{args:?}: {stderr}");
    }
}

#[test]
fn plain_time_output_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let text = success_stdout(&time(dir.path(), &[]));
    let json: serde_json::Value =
        serde_json::from_str(&success_stdout(&time(dir.path(), &["--json"]))).unwrap();

    assert!(text.contains("build took"), "{text}");
    assert!(
        !text.contains("what if") && !text.contains("parallelism"),
        "{text}"
    );
    let mut keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["build_seconds", "critical_path", "units"]);
}
