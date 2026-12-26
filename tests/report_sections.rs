//! End-to-end: `cargo bonsai report --by section` on a real (offline, path-only) project.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::process::Output;

use cargo_bonsai::cargo_args::{BuildSelection, ResolutionFlags};
use cargo_bonsai::cargo_build::{TimeOptions, run_for_report};
use cargo_bonsai::symbols::sizes_by_section;

pub mod support;

use support::{bonsai, manifest, success_stdout, write};

/// `app` (binary) with a path dependency `dep`.
fn project(root: &Path) {
    write(&root.join("dep/Cargo.toml"), &manifest("dep", "0.1.0", ""));
    write(
        &root.join("dep/src/lib.rs"),
        "#[inline(never)]\npub fn dep_work(n: u64) -> u64 { (0..n).map(|x| x.wrapping_mul(31)).sum() }\n",
    );
    let app = root.join("app");
    write(
        &app.join("Cargo.toml"),
        &manifest(
            "app",
            "0.1.0",
            "\n[dependencies]\ndep = { path = \"../dep\" }\n",
        ),
    );
    write(
        &app.join("src/main.rs"),
        "fn main() { println!(\"{}\", dep::dep_work(std::env::args().count() as u64)); }\n",
    );
}

fn report(root: &Path, extra: &[&str]) -> Output {
    bonsai()
        .args(["report", "--offline", "--manifest-path"])
        .arg(root.join("app/Cargo.toml"))
        .args(extra)
        .output()
        .unwrap()
}

fn options(root: &Path) -> TimeOptions {
    TimeOptions {
        build: BuildSelection {
            package: Vec::new(),
            manifest_path: Some(root.join("app/Cargo.toml")),
            features: None,
            no_default_features: false,
            all_features: false,
            target: None,
            resolution: ResolutionFlags {
                locked: false,
                offline: true,
            },
        },
        release: false,
        jobs: None,
    }
}

#[test]
fn the_sections_of_a_real_binary_add_up_to_its_file_size() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let binary = run_for_report(&options(dir.path()), None)
        .unwrap()
        .binary
        .unwrap();

    let sections = sizes_by_section(&binary).unwrap();

    let sum = sections.rows.iter().map(|(_, b)| b).sum::<u64>() + sections.debug + sections.other;
    assert_eq!(sum, sections.total);
    assert_eq!(sections.total, u64::try_from(binary.len()).unwrap());
    // ELF says `.text`, Mach-O `__text`; the program's code is the biggest or close to it.
    let text = sections
        .rows
        .iter()
        .find(|(n, _)| n == ".text" || n == "__text");
    assert!(text.is_some_and(|(_, b)| *b > 0), "{:?}", sections.rows);
    assert!(
        sections
            .rows
            .iter()
            .any(|(n, _)| n.ends_with("eh_frame") && !n.contains("hdr")),
        "{:?}",
        sections.rows
    );
}

#[test]
fn by_section_prints_the_table_and_the_default_report_does_not() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let plain = success_stdout(&report(dir.path(), &[]));
    let text = success_stdout(&report(dir.path(), &["--by", "section"]));

    assert!(!plain.contains("size by section"), "{plain}");
    assert!(text.contains("size by section"), "{text}");
    assert!(text.contains("(debug info"), "{text}");
    assert!(text.contains("(other"), "{text}");
}

#[test]
fn json_by_section_has_the_sections_object_and_the_default_json_does_not() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let plain: serde_json::Value =
        serde_json::from_str(&success_stdout(&report(dir.path(), &["--json"]))).unwrap();
    let json: serde_json::Value = serde_json::from_str(&success_stdout(&report(
        dir.path(),
        &["--json", "--by", "section", "--top", "1"],
    )))
    .unwrap();

    assert!(plain.get("sections").is_none(), "{plain}");
    let sections = json.get("sections").unwrap();
    let rows = sections["rows"].as_array().unwrap();
    assert!(rows.len() > 1, "`--top` does not cut sections: {rows:?}");
    let sum: u64 = rows
        .iter()
        .map(|r| r["bytes"].as_u64().unwrap())
        .sum::<u64>()
        + sections["debug_bytes"].as_u64().unwrap()
        + sections["other_bytes"].as_u64().unwrap();
    assert_eq!(sum, sections["total_bytes"].as_u64().unwrap());
}

#[test]
fn by_section_on_a_library_without_a_binary_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    std::fs::remove_file(dir.path().join("app/src/main.rs")).unwrap();
    write(&dir.path().join("app/src/lib.rs"), "pub fn f() {}\n");

    let out = report(dir.path(), &["--by", "section"]);

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--by section"));
}
