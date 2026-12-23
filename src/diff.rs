//! Compares two `cargo bonsai --json report` outputs and gates CI on growth.
//!
//! Pure: it reads the published JSON schema (not the internal types), so a report saved by an
//! older run stays comparable.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use serde::Deserialize;

/// Wall-clock seconds are rounded to milliseconds in the JSON; smaller differences are noise.
const SECONDS_EPSILON: f64 = 0.0005;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read {path}: {source}")]
    Io { path: String, source: io::Error },
    #[error("{path} is not `cargo bonsai --json report` output: {source}")]
    Parse {
        path: String,
        source: serde_json::Error,
    },
    #[error("a byte count does not fit in a signed 64-bit integer")]
    Overflow,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Amount {
    pub seconds: f64,
    /// `null` when the report had no binary to size.
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Dependency {
    pub name: String,
    pub version: String,
    pub exclusive: Amount,
    pub exclusive_crates: usize,
}

/// The parts of a `report --json` document that `diff` compares; the rest is ignored.
#[derive(Debug, Clone, Deserialize)]
pub struct ReportFile {
    pub package: String,
    pub own: Amount,
    pub sized: bool,
    pub unattributed_bytes: Option<u64>,
    pub dependencies: Vec<Dependency>,
}

/// # Errors
/// Fails when the file cannot be read or is not a `report --json` document.
pub fn load(path: &Path) -> Result<ReportFile, Error> {
    let shown = path.display().to_string();
    let text = fs::read_to_string(path).map_err(|source| Error::Io {
        path: shown.clone(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|source| Error::Parse {
        path: shown,
        source,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct Delta {
    pub seconds: f64,
    /// `None` when sizes are not comparable.
    pub bytes: Option<i64>,
}

impl Delta {
    fn is_zero(&self) -> bool {
        self.seconds.abs() < SECONDS_EPSILON && self.bytes.is_none_or(|b| b == 0)
    }
}

/// An amount in both reports and the change between them.
#[derive(Debug, Clone, Copy)]
pub struct Compared {
    pub base: Amount,
    pub head: Amount,
    pub delta: Delta,
}

fn signed_diff(base: u64, head: u64) -> Result<i64, Error> {
    let to_signed = |n: u64| i64::try_from(n).map_err(|_| Error::Overflow);
    to_signed(head)?
        .checked_sub(to_signed(base)?)
        .ok_or(Error::Overflow)
}

impl Compared {
    fn new(base: Amount, head: Amount, sizes_comparable: bool) -> Result<Self, Error> {
        let bytes = match (base.bytes, head.bytes) {
            (Some(b), Some(h)) if sizes_comparable => Some(signed_diff(b, h)?),
            _ => None,
        };
        Ok(Self {
            base,
            head,
            delta: Delta {
                seconds: rounded(head.seconds - base.seconds),
                bytes,
            },
        })
    }
}

fn rounded(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Added,
    Removed,
    Changed,
}

#[derive(Debug, Clone)]
pub struct DependencyChange {
    /// `name`, or `name@version` when the crate appears in several versions in either report.
    pub name: String,
    pub kind: Kind,
    pub base_version: Option<String>,
    pub head_version: Option<String>,
    /// Change of the exclusive cost; a missing side counts as zero.
    pub exclusive: Delta,
    pub crates: i64,
}

#[derive(Debug)]
pub struct Diff {
    pub base_package: String,
    pub head_package: String,
    /// False when either report has no sizes: byte columns are then left out.
    pub sizes_comparable: bool,
    pub own: Compared,
    /// The package itself plus the exclusive cost of every dependency.
    pub total: Compared,
    pub unattributed_bytes: Option<i64>,
    /// Largest time change first, then largest size change.
    pub changes: Vec<DependencyChange>,
    pub unchanged: usize,
}

fn total(report: &ReportFile) -> Amount {
    let seconds = report.own.seconds
        + report
            .dependencies
            .iter()
            .map(|d| d.exclusive.seconds)
            .sum::<f64>();
    let bytes = report.own.bytes.and_then(|own| {
        report
            .dependencies
            .iter()
            .try_fold(own, |sum, d| Some(sum.saturating_add(d.exclusive.bytes?)))
    });
    Amount { seconds, bytes }
}

fn key(dep: &Dependency, ambiguous: &BTreeSet<&str>) -> String {
    if ambiguous.contains(dep.name.as_str()) {
        format!("{}@{}", dep.name, dep.version)
    } else {
        dep.name.clone()
    }
}

fn index<'a>(
    report: &'a ReportFile,
    ambiguous: &BTreeSet<&str>,
) -> BTreeMap<String, &'a Dependency> {
    report
        .dependencies
        .iter()
        .map(|d| (key(d, ambiguous), d))
        .collect()
}

/// Names that occur more than once in either report: matching them by name alone would pair
/// up unrelated versions.
fn ambiguous_names<'a>(base: &'a ReportFile, head: &'a ReportFile) -> BTreeSet<&'a str> {
    let mut ambiguous = BTreeSet::new();
    for report in [base, head] {
        let mut seen = BTreeSet::new();
        for dep in &report.dependencies {
            if !seen.insert(dep.name.as_str()) {
                ambiguous.insert(dep.name.as_str());
            }
        }
    }
    ambiguous
}

fn side_delta(
    base: Option<&Dependency>,
    head: Option<&Dependency>,
    comparable: bool,
) -> Result<Delta, Error> {
    let zero = Amount {
        seconds: 0.0,
        bytes: Some(0),
    };
    let amount = |d: Option<&Dependency>| d.map_or(zero, |d| d.exclusive);
    Ok(Compared::new(amount(base), amount(head), comparable)?.delta)
}

fn crate_delta(base: Option<&Dependency>, head: Option<&Dependency>) -> Result<i64, Error> {
    let count = |d: Option<&Dependency>| {
        d.map_or(Ok(0), |d| {
            i64::try_from(d.exclusive_crates).map_err(|_| Error::Overflow)
        })
    };
    count(head)?
        .checked_sub(count(base)?)
        .ok_or(Error::Overflow)
}

/// # Errors
/// Fails only when a byte count overflows a signed 64-bit integer.
pub fn compare(base: &ReportFile, head: &ReportFile) -> Result<Diff, Error> {
    let comparable = base.sized && head.sized;
    let ambiguous = ambiguous_names(base, head);
    let base_deps = index(base, &ambiguous);
    let head_deps = index(head, &ambiguous);
    let names: BTreeSet<&String> = base_deps.keys().chain(head_deps.keys()).collect();

    let mut changes = Vec::new();
    let mut unchanged = 0_usize;
    for name in names {
        let (b, h) = (base_deps.get(name).copied(), head_deps.get(name).copied());
        let kind = match (b, h) {
            (None, _) => Kind::Added,
            (_, None) => Kind::Removed,
            _ => Kind::Changed,
        };
        let change = DependencyChange {
            name: name.clone(),
            kind,
            base_version: b.map(|d| d.version.clone()),
            head_version: h.map(|d| d.version.clone()),
            exclusive: side_delta(b, h, comparable)?,
            crates: crate_delta(b, h)?,
        };
        if kind == Kind::Changed
            && change.base_version == change.head_version
            && change.exclusive.is_zero()
            && change.crates == 0
        {
            unchanged = unchanged.saturating_add(1);
        } else {
            changes.push(change);
        }
    }
    changes.sort_by(|a, b| {
        let size = |c: &DependencyChange| c.exclusive.bytes.map_or(0, i64::unsigned_abs);
        b.exclusive
            .seconds
            .abs()
            .total_cmp(&a.exclusive.seconds.abs())
            .then_with(|| size(b).cmp(&size(a)))
            .then_with(|| a.name.cmp(&b.name))
    });

    let unattributed_bytes = match (base.unattributed_bytes, head.unattributed_bytes) {
        (Some(b), Some(h)) if comparable => Some(signed_diff(b, h)?),
        _ => None,
    };
    Ok(Diff {
        base_package: base.package.clone(),
        head_package: head.package.clone(),
        sizes_comparable: comparable,
        own: Compared::new(base.own, head.own, comparable)?,
        total: Compared::new(total(base), total(head), comparable)?,
        unattributed_bytes,
        changes,
        unchanged,
    })
}

/// How much the total may grow before `--fail-on-increase` fails.
#[derive(Debug, Clone, Copy, Default)]
pub struct Gate {
    pub max_bytes: u64,
    pub max_seconds: f64,
}

#[derive(Debug, Clone, Copy)]
pub enum Violation {
    Size { increase: i64, allowed: u64 },
    Time { increase: f64, allowed: f64 },
}

/// A gate and the ways the diff broke it; empty means it passed.
#[derive(Debug)]
pub struct Verdict {
    pub gate: Gate,
    pub violations: Vec<Violation>,
}

impl Verdict {
    #[must_use]
    pub fn passed(&self) -> bool {
        self.violations.is_empty()
    }
}

/// Judges the growth of the total (the package plus the exclusive cost of its dependencies).
#[must_use]
pub fn check(diff: &Diff, gate: Gate) -> Verdict {
    let mut violations = Vec::new();
    // No let chains: they need Rust 1.88 and the MSRV is 1.87.
    let size_increase = diff
        .total
        .delta
        .bytes
        .filter(|increase| *increase > 0 && increase.unsigned_abs() > gate.max_bytes);
    if let Some(increase) = size_increase {
        violations.push(Violation::Size {
            increase,
            allowed: gate.max_bytes,
        });
    }
    let seconds = diff.total.delta.seconds;
    if seconds > gate.max_seconds + SECONDS_EPSILON {
        violations.push(Violation::Time {
            increase: seconds,
            allowed: gate.max_seconds,
        });
    }
    Verdict { gate, violations }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn report(json: &str) -> ReportFile {
        serde_json::from_str(json).unwrap()
    }

    /// `own` 1s/100B; `deps` are `(name, version, seconds, bytes, crates)`.
    fn make(package: &str, sized: bool, deps: &[(&str, &str, f64, u64, usize)]) -> ReportFile {
        let bytes = |n: u64| {
            if sized {
                n.to_string()
            } else {
                "null".to_owned()
            }
        };
        let deps: Vec<String> = deps
            .iter()
            .map(|(name, version, seconds, b, crates)| {
                format!(
                    r#"{{"name":"{name}","version":"{version}","features":[],
                    "exclusive":{{"seconds":{seconds},"bytes":{}}},
                    "inclusive":{{"seconds":9.0,"bytes":{}}},"exclusive_crates":{crates}}}"#,
                    bytes(*b),
                    bytes(*b)
                )
            })
            .collect();
        report(&format!(
            r#"{{"package":"{package}","own":{{"seconds":1.0,"bytes":{}}},"sized":{sized},
            "unattributed_bytes":{},"ambiguous_crates":[],"dependencies":[{}]}}"#,
            bytes(100),
            bytes(10),
            deps.join(",")
        ))
    }

    #[test]
    fn totals_add_the_package_and_the_exclusive_cost_of_each_dependency() {
        let base = make("app v1.0.0", true, &[("a", "1.0.0", 2.0, 50, 1)]);
        let head = make(
            "app v1.0.0",
            true,
            &[("a", "1.0.0", 2.5, 80, 1), ("b", "0.1.0", 1.0, 20, 2)],
        );

        let diff = compare(&base, &head).unwrap();

        assert_eq!(diff.total.base.bytes, Some(150));
        assert_eq!(diff.total.head.bytes, Some(200));
        assert_eq!(diff.total.delta.bytes, Some(50));
        assert!((diff.total.delta.seconds - 1.5).abs() < 1e-9);
        assert_eq!(diff.own.delta.bytes, Some(0));
        assert_eq!(diff.unattributed_bytes, Some(0));
    }

    #[test]
    fn reports_added_removed_and_changed_dependencies_and_counts_the_rest() {
        let base = make(
            "app v1",
            true,
            &[
                ("same", "1.0.0", 1.0, 10, 1),
                ("gone", "1.0.0", 2.0, 20, 3),
                ("grew", "1.0.0", 1.0, 10, 1),
            ],
        );
        let head = make(
            "app v1",
            true,
            &[
                ("same", "1.0.0", 1.0, 10, 1),
                ("new", "0.2.0", 4.0, 40, 2),
                ("grew", "1.1.0", 1.5, 30, 1),
            ],
        );

        let diff = compare(&base, &head).unwrap();

        let rows: Vec<(&str, Kind, f64, Option<i64>, i64)> = diff
            .changes
            .iter()
            .map(|c| {
                (
                    c.name.as_str(),
                    c.kind,
                    c.exclusive.seconds,
                    c.exclusive.bytes,
                    c.crates,
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("new", Kind::Added, 4.0, Some(40), 2),
                ("gone", Kind::Removed, -2.0, Some(-20), -3),
                ("grew", Kind::Changed, 0.5, Some(20), 0),
            ]
        );
        assert_eq!(diff.unchanged, 1);
        let grew = diff.changes.iter().find(|c| c.name == "grew").unwrap();
        assert_eq!(grew.base_version.as_deref(), Some("1.0.0"));
        assert_eq!(grew.head_version.as_deref(), Some("1.1.0"));
    }

    #[test]
    fn a_crate_in_several_versions_is_matched_by_name_and_version() {
        let base = make(
            "app",
            true,
            &[("x", "1.0.0", 1.0, 10, 1), ("x", "2.0.0", 1.0, 10, 1)],
        );
        let head = make("app", true, &[("x", "2.0.0", 1.0, 10, 1)]);

        let diff = compare(&base, &head).unwrap();

        assert_eq!(diff.changes.len(), 1);
        let change = diff.changes.first().unwrap();
        assert_eq!(change.name, "x@1.0.0");
        assert_eq!(change.kind, Kind::Removed);
        assert_eq!(diff.unchanged, 1);
    }

    #[test]
    fn sizes_are_left_out_when_either_report_has_none() {
        let base = make("app", false, &[("a", "1.0.0", 1.0, 0, 1)]);
        let head = make("app", true, &[("a", "1.0.0", 2.0, 10, 1)]);

        let diff = compare(&base, &head).unwrap();

        assert!(!diff.sizes_comparable);
        assert_eq!(diff.total.delta.bytes, None);
        assert_eq!(diff.unattributed_bytes, None);
        assert_eq!(diff.changes.first().unwrap().exclusive.bytes, None);
        assert!((diff.total.delta.seconds - 1.0).abs() < 1e-9);
    }

    #[test]
    fn ignores_fields_it_does_not_compare() {
        let parsed: ReportFile = report(
            r#"{"package":"p","own":{"seconds":1.0,"bytes":null},"sized":false,
            "unattributed_bytes":null,"future_field":[1,2],"dependencies":[]}"#,
        );

        assert_eq!(parsed.package, "p");
    }

    #[test]
    fn other_json_is_rejected() {
        let error =
            serde_json::from_str::<ReportFile>(r#"{"build_seconds":1.0,"units":[]}"#).unwrap_err();

        assert!(error.to_string().contains("missing field"));
    }

    fn grown(seconds: f64, bytes: u64) -> Diff {
        let base = make("app", true, &[]);
        let mut head = make("app", true, &[]);
        head.own.seconds += seconds;
        head.own.bytes = head.own.bytes.map(|b| b.saturating_add(bytes));
        compare(&base, &head).unwrap()
    }

    #[test]
    fn the_default_gate_fails_on_any_growth_and_passes_without_it() {
        assert!(!check(&grown(0.0, 1), Gate::default()).passed());
        assert!(!check(&grown(0.5, 0), Gate::default()).passed());
        assert!(check(&grown(0.0, 0), Gate::default()).passed());
    }

    #[test]
    fn shrinking_never_fails_the_gate() {
        let base = make("app", true, &[("a", "1.0.0", 3.0, 300, 1)]);
        let head = make("app", true, &[]);

        let verdict = check(&compare(&base, &head).unwrap(), Gate::default());

        assert!(verdict.passed());
    }

    #[test]
    fn allowed_increases_are_tolerated_and_larger_ones_name_the_limit_broken() {
        let gate = Gate {
            max_bytes: 100,
            max_seconds: 1.0,
        };

        assert!(check(&grown(1.0, 100), gate).passed());
        let verdict = check(&grown(1.5, 101), gate);
        assert_eq!(verdict.violations.len(), 2);
    }

    #[test]
    fn unsized_reports_are_gated_on_time_only() {
        let base = make("app", false, &[]);
        let head = make("app", false, &[("a", "1.0.0", 0.0, 0, 1)]);

        let verdict = check(&compare(&base, &head).unwrap(), Gate::default());

        assert!(verdict.passed());
    }

    #[test]
    fn load_reports_the_path_of_a_file_that_is_not_a_report() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.json");
        fs::write(&path, r#"{"units":[]}"#).unwrap();

        let error = load(&path).unwrap_err().to_string();

        assert!(error.contains("other.json"), "{error}");
        assert!(error.contains("report"), "{error}");
        assert!(load(&dir.path().join("missing.json")).is_err());
    }
}
