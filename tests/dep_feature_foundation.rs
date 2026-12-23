//! End-to-end: find a feature written on a dependency, remove it in a copy of the project and
//! build the copy with a real (offline) cargo, leaving the original untouched.
#![expect(clippy::unwrap_used, reason = "test code")]

pub mod support;

use std::fs;
use std::process::Command;

use cargo_bonsai::dep_features::{self, Place};
use cargo_bonsai::project_copy::ProjectCopy;
use support::{manifest, write};

fn cargo(args: &[&str], manifest_path: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO"))
        .args(args)
        .args(["--offline", "--manifest-path"])
        .arg(manifest_path)
        .output()
        .unwrap()
}

#[test]
fn a_written_feature_is_found_removed_in_the_copy_and_the_original_stays_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // `ext` is outside the workspace; it refuses to build with `fancy`.
    write(
        &root.join("ext/Cargo.toml"),
        &manifest("ext", "0.1.0", "\n[features]\nfancy = []\n"),
    );
    write(
        &root.join("ext/src/lib.rs"),
        "#[cfg(feature = \"fancy\")]\ncompile_error!(\"fancy is on\");\n",
    );
    let app_manifest = manifest(
        "app",
        "0.1.0",
        "\n[dependencies]\next = { path = \"../../ext\", features = [\"fancy\"] }\n",
    );
    write(
        &root.join("ws/Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\n",
    );
    write(&root.join("ws/app/Cargo.toml"), &app_manifest);
    write(&root.join("ws/app/src/lib.rs"), "");
    let original_manifest = root.join("ws/app/Cargo.toml");
    assert!(!cargo(&["build"], &original_manifest).status.success());

    let metadata = cargo(
        &["metadata", "--format-version", "1", "--no-deps"],
        &original_manifest,
    );
    let candidates =
        dep_features::parse_candidates(&String::from_utf8(metadata.stdout).unwrap(), "app")
            .unwrap();
    assert_eq!(
        candidates
            .iter()
            .map(|c| (c.key.as_str(), c.feature.as_str()))
            .collect::<Vec<_>>(),
        vec![("ext", "fancy")]
    );

    let copy = ProjectCopy::create(&root.join("ws")).unwrap();
    let copied = copy.path_of(&original_manifest).unwrap();
    let removal =
        dep_features::remove_feature(&fs::read_to_string(&copied).unwrap(), None, "ext", "fancy")
            .unwrap();
    assert_eq!(removal.places, vec![Place::Member]);
    fs::write(&copied, removal.member).unwrap();
    let built = cargo(&["build"], &copied);

    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    assert_eq!(
        fs::read_to_string(&original_manifest).unwrap(),
        app_manifest
    );
    let copy_root = copy.root().to_path_buf();
    drop(copy);
    assert!(!copy_root.exists());
}
