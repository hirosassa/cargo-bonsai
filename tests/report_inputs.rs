//! The raw inputs of `report`, produced by real cargo runs on tiny offline projects.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::fs;
use std::path::Path;

use cargo_bonsai::cargo_args::{BuildSelection, ResolutionFlags};
use cargo_bonsai::cargo_build::{TimeOptions, run_for_report};
use cargo_bonsai::cargo_tree::run_forward;

fn project(root: &Path, main_rs: Option<&str>) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    match main_rs {
        Some(code) => fs::write(root.join("src/main.rs"), code).unwrap(),
        None => fs::write(root.join("src/lib.rs"), "").unwrap(),
    }
}

fn selection(root: &Path) -> BuildSelection {
    BuildSelection {
        manifest_path: Some(root.join("Cargo.toml")),
        package: Vec::new(),
        features: None,
        no_default_features: false,
        all_features: false,
        target: None,
        resolution: ResolutionFlags {
            locked: false,
            offline: true,
        },
    }
}

#[test]
fn a_binary_project_yields_timings_and_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), Some("fn main() { println!(\"hi\"); }\n"));
    let options = TimeOptions {
        build: selection(dir.path()),
        release: false,
        jobs: None,
    };

    let built = run_for_report(&options, None).unwrap();

    assert!(built.timings_html.contains("UNIT_DATA"));
    let binary = built.binary.unwrap();
    assert!(binary.len() > 1000, "{}", binary.len());
}

#[test]
fn a_library_project_has_no_binary() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), None);
    let options = TimeOptions {
        build: selection(dir.path()),
        release: false,
        jobs: None,
    };

    let built = run_for_report(&options, None).unwrap();

    assert!(built.timings_html.contains("UNIT_DATA"));
    assert!(built.binary.is_none());
}

#[test]
fn the_forward_tree_starts_at_the_package() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path(), None);
    let text = run_forward(&selection(dir.path()), false).unwrap();

    assert!(text.starts_with("0app v0.1.0 ("), "{text}");
}
