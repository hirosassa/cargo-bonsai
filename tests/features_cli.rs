//! End-to-end: runs the real binary against real (offline, path-only) cargo projects.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::process::Output;

pub mod support;

use support::{bonsai, manifest, success_stdout, write};

/// Writes `Cargo.toml` and an empty `src/lib.rs` for a crate under `root/<dir>`.
fn krate(root: &Path, dir: &str, manifest: &str) {
    write(&root.join(dir).join("Cargo.toml"), manifest);
    write(&root.join(dir).join("src/lib.rs"), "");
}

fn features(app_manifest: &Path, args: &[&str]) -> Output {
    bonsai()
        .args(args)
        .arg("--manifest-path")
        .arg(app_manifest)
        .output()
        .unwrap()
}

/// Asserts the output has one line per fragment, each line containing its fragment.
fn assert_chain(out: &Output, fragments: &[&str]) {
    let text = success_stdout(out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), fragments.len(), "output:\n{text}");
    for (line, fragment) in lines.iter().zip(fragments) {
        assert!(
            line.contains(fragment),
            "`{line}` lacks `{fragment}`\noutput:\n{text}"
        );
    }
}

fn app_and_dep(
    dep_manifest_tail: &str,
    app_manifest_tail: &str,
    dep_version: &str,
) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    krate(
        dir.path(),
        "dep",
        &manifest("dep", dep_version, dep_manifest_tail),
    );
    krate(
        dir.path(),
        "app",
        &manifest("app", "0.1.0", app_manifest_tail),
    );
    dir
}

#[test]
fn explains_feature_enabled_through_umbrella_feature() {
    let dir = app_and_dep(
        "\n[features]\ndefault = []\nfull = [\"rt\"]\nrt = []\n",
        "\n[dependencies]\ndep = { path = \"../dep\", default-features = false, features = [\"full\"] }\n",
        "0.1.0",
    );

    let out = features(
        &dir.path().join("app/Cargo.toml"),
        &["features", "dep", "rt"],
    );

    assert_chain(
        &out,
        &[
            "dep v0.1.0 (",
            "<- dep v0.1.0 (",
            "<- app v0.1.0 (",
            "<- app v0.1.0 (",
        ],
    );
    let text = success_stdout(&out);
    assert!(text.contains("feature \"rt\""), "{text}");
    assert!(text.contains("feature \"full\""), "{text}");
    assert!(
        text.trim_end().ends_with("[requested on the command line]"),
        "{text}"
    );
}

#[test]
fn a_feature_named_like_its_optional_dependency_is_explained() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(
        root,
        "tok",
        &manifest("tok", "0.1.0", "\n[features]\nrt = []\n"),
    );
    krate(
        root,
        "hy",
        &manifest(
            "hy",
            "0.1.0",
            "\n[dependencies]\ntok = { path = \"../tok\", optional = true }\n\
             [features]\ntok = [\"dep:tok\", \"tok/rt\"]\n",
        ),
    );
    krate(
        root,
        "app",
        &manifest(
            "app",
            "0.1.0",
            "\n[dependencies]\nhy = { path = \"../hy\", features = [\"tok\"] }\n",
        ),
    );

    let out = features(&root.join("app/Cargo.toml"), &["features", "tok", "rt"]);

    let text = success_stdout(&out);
    assert!(text.contains("hy v0.1.0 ("), "{text}");
    assert!(text.contains("feature \"tok\""), "{text}");
}

#[test]
fn colored_cargo_output_does_not_break_parsing() {
    let dir = app_and_dep(
        "\n[features]\ndefault = []\nfull = [\"rt\"]\nrt = []\n",
        "\n[dependencies]\ndep = { path = \"../dep\", default-features = false, features = [\"full\"] }\n",
        "0.1.0",
    );

    let out = bonsai()
        .env("CARGO_TERM_COLOR", "always")
        .args(["features", "dep", "rt", "--manifest-path"])
        .arg(dir.path().join("app/Cargo.toml"))
        .output()
        .unwrap();

    let text = success_stdout(&out);
    assert!(!text.contains('\u{1b}'), "{text}");
    assert_eq!(text.lines().count(), 4, "{text}");
}

#[test]
fn a_feature_that_is_not_enabled_is_an_error() {
    let dir = app_and_dep(
        "\n[features]\nrt = []\n",
        "\n[dependencies]\ndep = { path = \"../dep\" }\n",
        "0.1.0",
    );

    let out = features(
        &dir.path().join("app/Cargo.toml"),
        &["features", "dep", "rt"],
    );

    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("feature `rt` of `dep` is not enabled (or does not exist)")
    );
}

#[test]
fn dev_dependencies_count_only_with_the_with_dev_flag() {
    let dir = app_and_dep(
        "\n[features]\nrt = []\n",
        "\n[dependencies]\ndep = { path = \"../dep\" }\n\n[dev-dependencies]\ndep = { path = \"../dep\", features = [\"rt\"] }\n",
        "0.1.0",
    );
    let manifest_path = dir.path().join("app/Cargo.toml");

    let without = features(&manifest_path, &["features", "dep", "rt"]);
    let with = features(&manifest_path, &["features", "dep", "rt", "--with-dev"]);

    assert!(!without.status.success());
    assert_chain(
        &with,
        &["dep v0.1.0 (", "<- app v0.1.0 (", "<- app v0.1.0 ("],
    );
}

#[test]
fn prerelease_path_dependency_is_explained() {
    let dir = app_and_dep(
        "\n[features]\nrt = []\n",
        "\n[dependencies]\ndep = { path = \"../dep\", features = [\"rt\"] }\n",
        "0.1.0-alpha.1",
    );

    let out = features(
        &dir.path().join("app/Cargo.toml"),
        &["features", "dep", "rt"],
    );

    assert_chain(
        &out,
        &["dep v0.1.0-alpha.1 (", "<- app v0.1.0 (", "<- app v0.1.0 ("],
    );
}

#[test]
fn optional_dependency_is_traced_through_its_declaring_package() {
    let dir = app_and_dep(
        "\n[features]\nrt = []\n",
        "\n[features]\ndefault = [\"net\"]\nnet = [\"dep:dep\"]\n\n[dependencies]\ndep = { path = \"../dep\", optional = true, features = [\"rt\"] }\n",
        "0.1.0",
    );

    let out = features(
        &dir.path().join("app/Cargo.toml"),
        &["features", "dep", "rt"],
    );

    assert_chain(
        &out,
        &["dep v0.1.0 (", "<- app v0.1.0 (", "<- app v0.1.0 ("],
    );
}

#[test]
fn feature_flags_are_passed_through_to_cargo() {
    let dir = app_and_dep(
        "\n[features]\nrt = []\n",
        "\n[features]\nfast = [\"dep/rt\"]\n\n[dependencies]\ndep = { path = \"../dep\" }\n",
        "0.1.0",
    );
    let manifest_path = dir.path().join("app/Cargo.toml");

    let off = features(&manifest_path, &["features", "dep", "rt"]);
    let on = features(
        &manifest_path,
        &["features", "dep", "rt", "--features", "fast"],
    );

    assert!(!off.status.success());
    assert!(success_stdout(&on).contains("app v0.1.0"));
}

#[test]
fn a_package_that_cargo_does_not_know_is_reported() {
    let dir = app_and_dep(
        "",
        "\n[dependencies]\ndep = { path = \"../dep\" }\n",
        "0.1.0",
    );

    let out = features(
        &dir.path().join("app/Cargo.toml"),
        &["features", "nope", "rt"],
    );

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("nope"));
}

#[test]
fn package_flag_scopes_the_answer_to_that_members_build() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    krate(
        root,
        "dep",
        &manifest("dep", "0.1.0", "\n[features]\nrt = []\n"),
    );
    krate(
        root,
        "uses_rt",
        &manifest(
            "uses_rt",
            "0.1.0",
            "\n[dependencies]\ndep = { path = \"../dep\", features = [\"rt\"] }\n",
        ),
    );
    krate(
        root,
        "plain",
        &manifest(
            "plain",
            "0.1.0",
            "\n[dependencies]\ndep = { path = \"../dep\" }\n",
        ),
    );
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"dep\", \"uses_rt\", \"plain\"]\nresolver = \"2\"\n",
    );
    let manifest_path = root.join("Cargo.toml");

    let uses = features(&manifest_path, &["features", "dep", "rt", "-p", "uses_rt"]);
    let plain = features(&manifest_path, &["features", "dep", "rt", "-p", "plain"]);

    assert!(success_stdout(&uses).contains("uses_rt v0.1.0"));
    assert!(!plain.status.success());
}

#[test]
fn json_output_lists_the_chain_with_the_requested_flag() {
    let dir = app_and_dep(
        "\n[features]\ndefault = []\nfull = [\"rt\"]\nrt = []\n",
        "\n[dependencies]\ndep = { path = \"../dep\", default-features = false, features = [\"full\"] }\n",
        "0.1.0",
    );

    let out = features(
        &dir.path().join("app/Cargo.toml"),
        &["features", "dep", "rt", "--json"],
    );

    let json: serde_json::Value = serde_json::from_str(&success_stdout(&out)).unwrap();
    let first = json.pointer("/chain/0/id").unwrap().as_str().unwrap();
    assert!(first.contains("feature \"rt\""), "{json}");
    assert_eq!(json.pointer("/chain/0/requested").unwrap(), false);
    assert_eq!(json.pointer("/chain/3/requested").unwrap(), true);
}

#[cfg(unix)]
#[test]
fn a_parse_error_is_printed_as_one_error_line() {
    let dir = tempfile::tempdir().unwrap();
    let fake_cargo = dir.path().join("fake-cargo");
    write(&fake_cargo, "#!/bin/sh\necho garbage\n");
    std::fs::set_permissions(
        &fake_cargo,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();

    let out = bonsai()
        .env("CARGO", &fake_cargo)
        .args(["features", "serde", "std"])
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "error: malformed line in `cargo tree` output: `garbage`\n"
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}
