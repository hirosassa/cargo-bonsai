//! End-to-end: `cargo bonsai diff` on `report --json` files, including the CI gate's exit code.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: Value indexing is the idiomatic way to assert on JSON"
)]

pub mod support;

use std::path::Path;
use std::process::Output;

use serde_json::Value;
use support::{bonsai, success_stdout, write};

/// A `report --json` document whose only dependency `dep` costs `seconds` and `bytes`.
fn report(seconds: f64, bytes: u64) -> String {
    format!(
        r#"{{"package":"app v0.1.0","own":{{"seconds":1.0,"bytes":1000}},"sized":true,
        "unattributed_bytes":0,"ambiguous_crates":[],"dependencies":[
        {{"name":"dep","version":"0.1.0","features":[],
          "exclusive":{{"seconds":{seconds},"bytes":{bytes}}},
          "inclusive":{{"seconds":{seconds},"bytes":{bytes}}},"exclusive_crates":1}}]}}"#
    )
}

fn diff(root: &Path, args: &[&str], base: &str, head: &str) -> Output {
    write(&root.join("base.json"), base);
    write(&root.join("head.json"), head);
    bonsai()
        .arg("diff")
        .arg(root.join("base.json"))
        .arg(root.join("head.json"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn shows_what_grew_and_succeeds_without_a_gate() {
    let dir = tempfile::tempdir().unwrap();

    let out = diff(dir.path(), &[], &report(1.0, 1000), &report(2.0, 5000));

    let text = success_stdout(&out);
    assert!(text.contains("changed"), "{text}");
    assert!(text.contains("dep v0.1.0"), "{text}");
    assert!(text.contains("+1.00s"), "{text}");
    assert!(!text.contains("gate"), "{text}");
}

#[test]
fn fail_on_increase_exits_with_failure_after_printing_the_verdict() {
    let dir = tempfile::tempdir().unwrap();

    let out = diff(
        dir.path(),
        &["--fail-on-increase"],
        &report(1.0, 1000),
        &report(2.0, 5000),
    );

    assert!(!out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("gate FAILED"), "{text}");
}

#[test]
fn fail_on_increase_passes_when_nothing_grew_or_within_the_allowance() {
    let dir = tempfile::tempdir().unwrap();

    let shrunk = diff(
        dir.path(),
        &["--fail-on-increase"],
        &report(2.0, 5000),
        &report(1.0, 1000),
    );
    let tolerated = diff(
        dir.path(),
        &[
            "--fail-on-increase",
            "--max-increase-bytes",
            "4000",
            "--max-increase-seconds",
            "1.5",
        ],
        &report(1.0, 1000),
        &report(2.0, 5000),
    );

    assert!(success_stdout(&shrunk).contains("gate passed"));
    assert!(success_stdout(&tolerated).contains("gate passed"));
}

#[test]
fn json_output_carries_the_gate_verdict() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("base.json"), &report(1.0, 1000));
    write(&dir.path().join("head.json"), &report(2.0, 5000));

    let out = bonsai()
        .args(["--json", "diff", "--fail-on-increase"])
        .arg(dir.path().join("base.json"))
        .arg(dir.path().join("head.json"))
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["gate"]["passed"], false);
    assert_eq!(value["total"]["delta"]["bytes"], 4000);
}

#[test]
fn the_allowance_flags_need_the_gate() {
    let dir = tempfile::tempdir().unwrap();

    let out = diff(
        dir.path(),
        &["--max-increase-bytes", "1"],
        &report(1.0, 1000),
        &report(1.0, 1000),
    );

    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--fail-on-increase"));
}

#[test]
fn a_file_that_is_not_a_report_is_an_error_naming_it() {
    let dir = tempfile::tempdir().unwrap();

    let out = diff(dir.path(), &[], r#"{"units":[]}"#, &report(1.0, 1000));

    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("base.json"), "{stderr}");
}

#[test]
fn markdown_prints_a_comment_that_still_carries_the_gate_exit_code() {
    let dir = tempfile::tempdir().unwrap();

    let out = diff(
        dir.path(),
        &["--markdown", "--fail-on-increase"],
        &report(1.0, 1000),
        &report(2.0, 5000),
    );

    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("### cargo-bonsai diff"), "{text}");
    assert!(text.contains("| changed | dep v0.1.0 |"), "{text}");
    assert!(text.contains(":x: **gate failed**"), "{text}");
}

#[test]
fn markdown_and_json_cannot_be_combined() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("a.json"), &report(1.0, 1000));

    let out = bonsai()
        .args(["--json", "diff", "--markdown"])
        .arg(dir.path().join("a.json"))
        .arg(dir.path().join("a.json"))
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"");
}

#[test]
fn exit_status_tells_success_gate_failure_and_error_apart() {
    let dir = tempfile::tempdir().unwrap();
    let gate = ["--fail-on-increase"];

    let passed = diff(dir.path(), &gate, &report(1.0, 1000), &report(1.0, 1000));
    let failed_gate = diff(dir.path(), &gate, &report(1.0, 1000), &report(2.0, 5000));
    let error = diff(dir.path(), &gate, "not json", &report(1.0, 1000));

    assert_eq!(passed.status.code(), Some(0));
    assert_eq!(failed_gate.status.code(), Some(1));
    assert_eq!(error.status.code(), Some(2));
    assert_eq!(error.stdout, b"");
}
