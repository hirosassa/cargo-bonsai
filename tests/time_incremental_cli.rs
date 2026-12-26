//! End-to-end: `cargo bonsai time --incremental` against a real, offline cargo project.
#![expect(clippy::unwrap_used, reason = "test code")]

pub mod support;

use std::fs;
use std::path::Path;
use std::time::SystemTime;

use support::{bonsai, manifest, success_stdout, write};

/// `app` (a binary) depends on `dep` (a library).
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
    write(&root.join("app/src/main.rs"), "fn main() { dep::f() }\n");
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

fn mtime(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

#[test]
fn rebuilding_after_touching_the_root_recompiles_only_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let main = dir.path().join("app/src/main.rs");
    let before = mtime(&main);

    let out = time(dir.path(), &["--incremental"]);

    let stdout = success_stdout(&out);
    assert!(stdout.contains("rebuild after touching"), "{stdout}");
    assert!(stdout.contains("app/src/main.rs"), "{stdout}");
    assert!(
        stdout.contains("recompiled 1 units, 1 were up to date:"),
        "{stdout}"
    );
    assert!(stdout.contains("app v0.1.0 @ app \"bin\""), "{stdout}");
    assert!(!stdout.contains("dep v0.2.0\n"), "{stdout}");
    assert!(stdout.contains("link and other (estimated):"), "{stdout}");
    assert!(stdout.contains("measured once"), "{stdout}");
    assert_eq!(mtime(&main), before, "the modification time is put back");
    assert_eq!(
        fs::read_to_string(&main).unwrap(),
        "fn main() { dep::f() }\n"
    );
    assert!(
        !dir.path().join("app/target").exists(),
        "the user's target directory is left alone"
    );
}

#[test]
fn a_chosen_file_makes_everything_that_depends_on_it_recompile() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let lib = dir.path().join("dep/src/lib.rs");
    let before = mtime(&lib);

    let out = time(
        dir.path(),
        &["--incremental", "--file", lib.to_str().unwrap()],
    );

    let stdout = success_stdout(&out);
    assert!(
        stdout.contains("recompiled 2 units, 0 were up to date:"),
        "{stdout}"
    );
    assert!(stdout.contains("dep v0.2.0\n"), "{stdout}");
    assert!(stdout.contains("app v0.1.0 @ app \"bin\""), "{stdout}");
    assert_eq!(mtime(&lib), before);
}

#[test]
fn json_has_its_own_shape() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = time(dir.path(), &["--incremental", "--json"]);

    let json: serde_json::Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    assert_eq!(json.pointer("/recompiled_units").unwrap(), 1);
    assert_eq!(json.pointer("/fresh_units").unwrap(), 1);
    assert_eq!(json.pointer("/recompiled/0/name").unwrap(), "app");
    assert_eq!(json.pointer("/recompiled/0/target").unwrap(), "app \"bin\"");
    assert!(json.pointer("/total_seconds").unwrap().as_f64().unwrap() > 0.0);
    assert!(json.pointer("/link_and_other_seconds").unwrap().is_number());
    assert!(json.pointer("/link_may_dominate").unwrap().is_boolean());
}

#[test]
fn the_plain_time_output_does_not_change() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = time(dir.path(), &["--json"]);

    let json: serde_json::Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    assert!(json.get("recompiled").is_none());
    assert!(json.get("units").is_some(), "{json}");
}

#[test]
fn a_file_outside_the_build_recompiles_nothing_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let stray = dir.path().join("app/NOTES.md");
    write(&stray, "notes\n");
    let before = mtime(&stray);

    let out = time(
        dir.path(),
        &["--incremental", "--file", stray.to_str().unwrap()],
    );

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("recompiled nothing"), "{stderr}");
    assert_eq!(mtime(&stray), before);
}

#[test]
fn a_missing_file_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let out = time(
        dir.path(),
        &["--incremental", "--file", "/nonexistent/x.rs"],
    );

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot touch /nonexistent/x.rs"),
        "{stderr}"
    );
}

#[test]
fn the_other_time_views_and_file_without_incremental_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    for args in [
        &["--incremental", "--sections"][..],
        &["--incremental", "--by", "kind"],
        &["--incremental", "--what-if", "dep"],
        &["--incremental", "--parallelism"],
        &["--incremental", "--cmd", "check"],
        &["--file", "x.rs"],
        &["--bin", "app"],
    ] {
        let out = time(dir.path(), args);

        assert!(!out.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("cannot be used with") || stderr.contains("required arguments"),
            "{args:?}: {stderr}"
        );
    }
}
