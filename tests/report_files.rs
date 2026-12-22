//! End-to-end: `cargo bonsai report --by file` on real (offline, path-only) projects.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::process::Output;

use cargo_bonsai::cargo_args::{BuildSelection, ResolutionFlags};
use cargo_bonsai::cargo_build::{TimeOptions, run_for_report, run_for_report_with_lines};
use cargo_bonsai::lines::sizes_by_file;
use cargo_bonsai::symbols::sizes_by_crate;

pub mod support;

use support::{bonsai, manifest, success_stdout, write};

/// `app` (binary) with a path dependency `dep` that sits outside the app's workspace.
///
/// `big.rs` calls an `#[inline(always)]` function from `inl.rs`; `gen.inc` is pulled in by
/// `include!`; `dep` has one function that is never inlined.
fn project(root: &Path) {
    write(&root.join("dep/Cargo.toml"), &manifest("dep", "0.1.0", ""));
    write(
        &root.join("dep/src/lib.rs"),
        "#[inline(never)]\npub fn dep_work(n: u64) -> u64 { (0..n).map(|x| x.wrapping_mul(31).rotate_left(3)).sum() }\n",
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
        "mod big;\nmod inl;\nmod gen { include!(\"../gen.inc\"); }\nfn main() {\n    let a = std::env::args().count() as u64;\n    println!(\"{} {} {}\", big::big(a), gen::generated(a), dep::dep_work(a));\n}\n",
    );
    write(
        &app.join("src/big.rs"),
        "#[inline(never)]\npub fn big(x: u64) -> u64 {\n    let mut s = 0;\n    for i in 0..x { s += crate::inl::tiny(i) % 97 + (i * i) % 13; }\n    s\n}\n",
    );
    write(
        &app.join("src/inl.rs"),
        "#[inline(always)]\npub fn tiny(x: u64) -> u64 { x.wrapping_mul(7).rotate_left(5) ^ 0xdead }\n",
    );
    write(
        &app.join("gen.inc"),
        "#[inline(never)]\npub fn generated(x: u64) -> u64 { (0..x).fold(1, |a, b| a.wrapping_mul(b | 1).wrapping_add(17)) }\n",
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
        release: true,
        jobs: None,
    }
}

#[test]
fn by_file_lists_your_files_by_size_and_the_rest_as_no_line_info() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let text = success_stdout(&report(
        dir.path(),
        &["--release", "--by", "file", "--top", "100"],
    ));

    assert!(text.contains("size by source file"), "{text}");
    assert!(text.contains("  src/main.rs\n"), "{text}");
    assert!(text.contains("  src/big.rs\n"), "{text}");
    assert!(
        text.contains("  library/core/"),
        "std is shown by its source path: {text}"
    );
    assert!(text.contains("(no line info)"), "{text}");
    assert!(
        text.contains("/dep/src/lib.rs\n"),
        "a path dependency outside the workspace keeps its full path: {text}"
    );
}

#[test]
fn include_is_charged_to_the_included_file_and_inlined_code_to_its_caller() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let text = success_stdout(&report(
        dir.path(),
        &["--release", "--by", "file", "--top", "500"],
    ));

    assert!(text.contains("  gen.inc\n"), "{text}");
    assert!(
        !text.contains("src/inl.rs"),
        "an inline(always) function has no size of its own; it counts for big.rs: {text}"
    );
}

#[test]
fn by_file_also_works_for_a_dev_build() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let text = success_stdout(&report(dir.path(), &["--by", "file", "--top", "500"]));

    assert!(text.contains("  src/big.rs\n"), "{text}");
}

#[test]
fn depth_folds_deep_paths_into_directories() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let text = success_stdout(&report(
        dir.path(),
        &["--release", "--by", "file", "--depth", "1", "--top", "500"],
    ));

    assert!(text.contains("folded to 1 path components"), "{text}");
    assert!(text.contains("  src/\n"), "{text}");
    assert!(!text.contains("src/big.rs"), "{text}");
}

#[test]
fn json_by_file_has_the_files_object_and_the_default_json_does_not() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());

    let plain: serde_json::Value =
        serde_json::from_str(&success_stdout(&report(dir.path(), &["--json"]))).unwrap();
    let json: serde_json::Value = serde_json::from_str(&success_stdout(&report(
        dir.path(),
        &["--json", "--release", "--by", "file", "--top", "3"],
    )))
    .unwrap();

    assert!(plain.get("files").is_none(), "{plain}");
    assert!(json.pointer("/files/depth").unwrap().is_null());
    assert_eq!(
        json.pointer("/files/rows")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(json.pointer("/files/rows/0/path").unwrap().is_string());
    assert!(
        json.pointer("/files/omitted/files")
            .unwrap()
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(json.pointer("/files/no_line_info_bytes").unwrap().is_u64());
}

#[test]
fn by_file_on_a_library_without_a_binary_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    std::fs::remove_file(dir.path().join("app/src/main.rs")).unwrap();
    write(&dir.path().join("app/src/lib.rs"), "pub fn f() {}\n");

    let out = report(dir.path(), &["--by", "file"]);

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("need a binary to size"));
}

#[test]
fn asking_for_line_tables_changes_no_symbol_size_and_the_files_add_up_to_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    let options = options(dir.path());

    let plain = run_for_report(&options, None).unwrap();
    let with_lines = run_for_report_with_lines(&options, None).unwrap();

    let plain_sizes = sizes_by_crate(plain.binary.as_ref().unwrap()).unwrap();
    let line_binary = with_lines.binary.as_ref().unwrap();
    // `[other]` is left out: with debug info rustc makes the C `main` shim read its gdb-script
    // section (+8 B) and adds that section's symbol, neither of which is Rust code.
    let without_other = |mut sizes: std::collections::BTreeMap<String, u64>| {
        sizes.remove("[other]");
        sizes
    };
    assert_eq!(
        without_other(sizes_by_crate(line_binary).unwrap()),
        without_other(plain_sizes.clone()),
        "debug info must not change the code, only the crate hash in mangled names"
    );

    let files = sizes_by_file(line_binary, with_lines.debug.as_deref(), &[], None).unwrap();
    let in_files: u64 = files.rows.iter().map(|(_, bytes)| bytes).sum();
    let plain_total = plain_sizes.values().sum::<u64>();
    assert!(
        (in_files + files.no_line_info).abs_diff(plain_total) <= 16,
        "every symbol byte is in exactly one row (up to `main`'s few extra bytes): {in_files} + {} vs {plain_total}",
        files.no_line_info
    );
}

#[test]
fn a_package_name_with_a_hyphen_still_finds_its_line_tables() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("Cargo.toml"),
        &manifest("my-app", "0.1.0", ""),
    );
    write(
        &dir.path().join("src/main.rs"),
        "fn main() { println!(\"{}\", std::env::args().count()); }\n",
    );

    let out = bonsai()
        .args([
            "report",
            "--offline",
            "--release",
            "--by",
            "file",
            "--top",
            "500",
            "--manifest-path",
        ])
        .arg(dir.path().join("Cargo.toml"))
        .output()
        .unwrap();

    assert!(success_stdout(&out).contains("  src/main.rs\n"));
}
