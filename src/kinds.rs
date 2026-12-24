//! Splits the time of a build by what each unit is: a normal compile, a build script (compiled
//! or run) or a proc-macro. Pure; the proc-macro flags come from `cargo metadata`.

use std::collections::BTreeMap;

use crate::timings::{Timings, Unit};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Compile,
    BuildScriptCompile,
    BuildScriptRun,
    ProcMacro,
    /// Not a build script and absent from `cargo metadata`, so it cannot be told apart.
    Unknown,
}

impl UnitKind {
    pub const ALL: [UnitKind; 5] = [
        UnitKind::Compile,
        UnitKind::BuildScriptCompile,
        UnitKind::BuildScriptRun,
        UnitKind::ProcMacro,
        UnitKind::Unknown,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            UnitKind::Compile => "compile",
            UnitKind::BuildScriptCompile => "build script compile",
            UnitKind::BuildScriptRun => "build script run",
            UnitKind::ProcMacro => "proc-macro",
            UnitKind::Unknown => "unknown",
        }
    }

    /// The identifier used in JSON output.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            UnitKind::Compile => "compile",
            UnitKind::BuildScriptCompile => "build_script_compile",
            UnitKind::BuildScriptRun => "build_script_run",
            UnitKind::ProcMacro => "proc_macro",
            UnitKind::Unknown => "unknown",
        }
    }

    fn is_build_script(self) -> bool {
        matches!(
            self,
            UnitKind::BuildScriptCompile | UnitKind::BuildScriptRun
        )
    }
}

/// `(package name, version)` -> whether the package is a proc-macro, from `cargo metadata`.
pub type ProcMacroFlags = BTreeMap<(String, String), bool>;

/// What `unit` is. Build scripts are recognised by the timings report itself; proc-macros only
/// by the metadata, since the report lists them like any other library.
#[must_use]
pub fn classify(unit: &Unit, flags: &ProcMacroFlags) -> UnitKind {
    if unit.mode == "run-custom-build" || unit.target == "build-script (run)" {
        return UnitKind::BuildScriptRun;
    }
    if unit.target == "build-script" {
        return UnitKind::BuildScriptCompile;
    }
    match flags.get(&(unit.name.clone(), unit.version.clone())) {
        None => UnitKind::Unknown,
        Some(true) if unit.target.is_empty() => UnitKind::ProcMacro,
        Some(_) => UnitKind::Compile,
    }
}

/// The build script and proc-macro parts of a package's compile time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KindSeconds {
    pub build_script: f64,
    pub proc_macro: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KindTotal {
    pub kind: UnitKind,
    pub units: usize,
    /// Sum of the units' wall-clock durations; units overlap, so it exceeds the build time.
    pub seconds: f64,
}

/// A package whose library was built several times in one build.
#[derive(Debug, Clone, PartialEq)]
pub struct Rebuilt {
    pub name: String,
    pub version: String,
    pub units: usize,
    /// Sum of all its units' durations.
    pub seconds: f64,
    /// `seconds` without the first unit of the report: what the repeated builds cost on top.
    pub extra_seconds: f64,
}

/// Packages whose library appears as several units, slowest total first.
///
/// With `--target`, a crate needed by both proc-macros / build scripts (built for the host) and
/// the target is compiled twice, and the timings report does not say which side a unit is on.
/// Build scripts and binaries or tests (which have a `target`) are not counted: a package
/// legitimately has one of each next to its library.
#[must_use]
pub fn built_more_than_once(timings: &Timings) -> Vec<Rebuilt> {
    let mut by_package: BTreeMap<(&str, &str), Vec<&Unit>> = BTreeMap::new();
    for unit in timings
        .units
        .iter()
        .filter(|u| u.target.is_empty() && u.mode != "run-custom-build")
    {
        by_package
            .entry((&unit.name, &unit.version))
            .or_default()
            .push(unit);
    }
    let mut rebuilt: Vec<Rebuilt> = by_package
        .into_iter()
        .filter(|(_, units)| units.len() > 1)
        .map(|((name, version), mut units)| {
            units.sort_by_key(|u| u.index);
            let seconds = units.iter().fold(0.0, |acc, u| acc + u.duration);
            let first = units.first().map_or(0.0, |u| u.duration);
            Rebuilt {
                name: name.to_owned(),
                version: version.to_owned(),
                units: units.len(),
                seconds,
                extra_seconds: seconds - first,
            }
        })
        .collect();
    rebuilt.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
    rebuilt
}

#[derive(Debug, Clone, PartialEq)]
pub struct ByKind<'a> {
    pub build_seconds: f64,
    /// One entry per kind in [`UnitKind::ALL`] order; `Unknown` only when some unit is.
    pub totals: Vec<KindTotal>,
    pub slowest_build_scripts: Vec<(&'a Unit, UnitKind)>,
    pub slowest_proc_macros: Vec<&'a Unit>,
    /// The same split restricted to the critical path.
    pub critical_totals: Vec<KindTotal>,
    pub critical_units: Vec<(&'a Unit, UnitKind)>,
    /// Packages built more than once, at most `top` of them.
    pub rebuilt: Vec<Rebuilt>,
}

impl ByKind<'_> {
    #[must_use]
    pub fn total_seconds(&self) -> f64 {
        self.totals.iter().fold(0.0, |acc, t| acc + t.seconds)
    }

    #[must_use]
    pub fn critical_seconds(&self) -> f64 {
        self.critical_totals
            .iter()
            .fold(0.0, |acc, t| acc + t.seconds)
    }
}

/// `part` as a fraction of `whole`; 0 when there is nothing to divide by.
#[must_use]
pub fn share(part: f64, whole: f64) -> f64 {
    if whole > 0.0 { part / whole } else { 0.0 }
}

fn totals(units: &[(&Unit, UnitKind)]) -> Vec<KindTotal> {
    UnitKind::ALL
        .into_iter()
        .map(|kind| {
            let of_kind = units.iter().filter(move |(_, k)| *k == kind);
            KindTotal {
                kind,
                units: of_kind.clone().count(),
                // `sum()` of nothing is -0.0, which prints as `-0.00s`.
                seconds: of_kind.fold(0.0, |acc, (u, _)| acc + u.duration),
            }
        })
        .filter(|t| t.kind != UnitKind::Unknown || t.units > 0)
        .collect()
}

fn slowest<'a>(
    units: impl Iterator<Item = (&'a Unit, UnitKind)>,
    top: usize,
) -> Vec<(&'a Unit, UnitKind)> {
    let mut units: Vec<_> = units.collect();
    units.sort_by(|a, b| b.0.duration.total_cmp(&a.0.duration));
    units.truncate(top);
    units
}

/// Splits the build by [`UnitKind`], listing the `top` slowest build scripts and proc-macros.
#[must_use]
pub fn by_kind<'a>(timings: &'a Timings, flags: &ProcMacroFlags, top: usize) -> ByKind<'a> {
    let classified: Vec<(&Unit, UnitKind)> = timings
        .units
        .iter()
        .map(|u| (u, classify(u, flags)))
        .collect();
    let critical: Vec<(&Unit, UnitKind)> = timings
        .critical_units()
        .into_iter()
        .map(|u| (u, classify(u, flags)))
        .collect();
    ByKind {
        build_seconds: timings.total(),
        totals: totals(&classified),
        slowest_build_scripts: slowest(
            classified
                .iter()
                .copied()
                .filter(|(_, k)| k.is_build_script()),
            top,
        ),
        slowest_proc_macros: slowest(
            classified
                .iter()
                .copied()
                .filter(|(_, k)| *k == UnitKind::ProcMacro),
            top,
        )
        .into_iter()
        .map(|(u, _)| u)
        .collect(),
        critical_totals: totals(&critical),
        critical_units: critical,
        rebuilt: built_more_than_once(timings)
            .into_iter()
            .take(top)
            .collect(),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_support;

    fn unit(
        i: usize,
        name: &str,
        mode: &str,
        target: &str,
        duration: f64,
        unblocks: &[usize],
    ) -> String {
        format!(
            r#"{{"i":{i},"name":"{name}","version":"1.0.0","mode":"{mode}","target":"{target}","features":[],"start":0.0,"duration":{duration},"unblocked_units":{unblocks:?},"unblocked_rmeta_units":[],"sections":null}}"#
        )
    }

    fn flags(entries: &[(&str, bool)]) -> ProcMacroFlags {
        entries
            .iter()
            .map(|(name, proc_macro)| (((*name).to_owned(), "1.0.0".to_owned()), *proc_macro))
            .collect()
    }

    fn timings(units: &[String]) -> Timings {
        test_support::timings_of(&units.join(","))
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn build_scripts_are_told_apart_by_the_report_alone() {
        let t = timings(&[
            unit(0, "a", "todo", " build-script", 1.0, &[]),
            unit(1, "a", "run-custom-build", " build-script (run)", 1.0, &[]),
        ]);

        let kinds: Vec<UnitKind> = t
            .units
            .iter()
            .map(|u| classify(u, &ProcMacroFlags::new()))
            .collect();

        assert_eq!(
            kinds,
            [UnitKind::BuildScriptCompile, UnitKind::BuildScriptRun]
        );
    }

    #[test]
    fn proc_macros_come_from_the_metadata_flags() {
        let t = timings(&[
            unit(0, "derive", "todo", "", 1.0, &[]),
            unit(1, "plain", "todo", "", 1.0, &[]),
            unit(2, "app", "todo", " app \\\"bin\\\"", 1.0, &[]),
        ]);
        let flags = flags(&[("derive", true), ("plain", false), ("app", false)]);

        let kinds: Vec<UnitKind> = t.units.iter().map(|u| classify(u, &flags)).collect();

        assert_eq!(
            kinds,
            [UnitKind::ProcMacro, UnitKind::Compile, UnitKind::Compile]
        );
    }

    #[test]
    fn a_unit_missing_from_the_metadata_is_unknown_not_compile() {
        let t = timings(&[unit(0, "ghost", "todo", "", 1.0, &[])]);

        assert_eq!(
            classify(t.units.first().unwrap(), &ProcMacroFlags::new()),
            UnitKind::Unknown
        );
    }

    #[test]
    fn a_build_script_of_an_unlisted_package_is_still_a_build_script() {
        let t = timings(&[unit(
            0,
            "ghost",
            "run-custom-build",
            " build-script (run)",
            1.0,
            &[],
        )]);

        assert_eq!(
            classify(t.units.first().unwrap(), &ProcMacroFlags::new()),
            UnitKind::BuildScriptRun
        );
    }

    #[test]
    fn totals_sum_units_and_seconds_per_kind_and_hide_an_empty_unknown() {
        let t = timings(&[
            unit(0, "derive", "todo", "", 2.0, &[]),
            unit(1, "plain", "todo", "", 1.0, &[]),
            unit(2, "plain", "todo", "", 0.5, &[]),
        ]);

        let split = by_kind(&t, &flags(&[("derive", true), ("plain", false)]), 5);

        let kinds: Vec<UnitKind> = split.totals.iter().map(|x| x.kind).collect();
        assert_eq!(
            kinds,
            [
                UnitKind::Compile,
                UnitKind::BuildScriptCompile,
                UnitKind::BuildScriptRun,
                UnitKind::ProcMacro
            ]
        );
        let seconds: Vec<f64> = split.totals.iter().map(|x| x.seconds).collect();
        assert_eq!(split.totals.first().map(|x| x.units), Some(2));
        assert!(close(seconds.first().copied().unwrap(), 1.5));
        assert!(close(seconds.get(3).copied().unwrap(), 2.0));
        assert!(close(split.total_seconds(), 3.5));
    }

    #[test]
    fn unknown_units_get_their_own_total() {
        let t = timings(&[unit(0, "ghost", "todo", "", 1.0, &[])]);

        let split = by_kind(&t, &ProcMacroFlags::new(), 5);

        let unknown = split.totals.last().unwrap();
        assert_eq!((unknown.kind, unknown.units), (UnitKind::Unknown, 1));
    }

    #[test]
    fn slowest_lists_are_sorted_truncated_and_kind_specific() {
        let t = timings(&[
            unit(0, "d1", "todo", "", 1.0, &[]),
            unit(1, "d2", "todo", "", 3.0, &[]),
            unit(2, "d3", "todo", "", 2.0, &[]),
            unit(3, "bs", "run-custom-build", " build-script (run)", 0.5, &[]),
            unit(4, "bs", "todo", " build-script", 0.7, &[]),
            unit(5, "plain", "todo", "", 9.0, &[]),
        ]);
        let flags = flags(&[("d1", true), ("d2", true), ("d3", true), ("plain", false)]);

        let split = by_kind(&t, &flags, 2);

        let macros: Vec<&str> = split
            .slowest_proc_macros
            .iter()
            .map(|u| u.name.as_str())
            .collect();
        assert_eq!(macros, ["d2", "d3"]);
        let scripts: Vec<UnitKind> = split
            .slowest_build_scripts
            .iter()
            .map(|(_, k)| *k)
            .collect();
        assert_eq!(
            scripts,
            [UnitKind::BuildScriptCompile, UnitKind::BuildScriptRun]
        );
    }

    #[test]
    fn the_critical_path_is_split_by_kind_too() {
        // bs run (1.0) unblocks derive (2.0) unblocks app (4.0); "side" is off the path.
        let t = timings(&[
            unit(
                0,
                "bs",
                "run-custom-build",
                " build-script (run)",
                1.0,
                &[1],
            ),
            unit(1, "derive", "todo", "", 2.0, &[2]),
            unit(2, "app", "todo", "", 4.0, &[]),
            unit(3, "side", "todo", "", 0.1, &[]),
        ]);
        let flags = flags(&[("derive", true), ("app", false), ("side", false)]);

        let split = by_kind(&t, &flags, 5);

        let path: Vec<&str> = split
            .critical_units
            .iter()
            .map(|(u, _)| u.name.as_str())
            .collect();
        assert_eq!(path, ["bs", "derive", "app"]);
        assert!(close(split.critical_seconds(), 7.0));
        let run = split
            .critical_totals
            .iter()
            .find(|x| x.kind == UnitKind::BuildScriptRun)
            .unwrap();
        assert!(close(run.seconds, 1.0));
        assert!(
            split
                .critical_totals
                .iter()
                .all(|x| x.kind != UnitKind::Unknown)
        );
    }

    #[test]
    fn a_kind_without_units_has_positive_zero_seconds() {
        let t = timings(&[unit(0, "plain", "todo", "", 1.0, &[])]);

        let split = by_kind(&t, &flags(&[("plain", false)]), 5);

        let proc_macro = split
            .totals
            .iter()
            .find(|x| x.kind == UnitKind::ProcMacro)
            .unwrap();
        assert!(proc_macro.seconds.is_sign_positive());
    }

    fn lib_unit(i: usize, name: &str, features: &str, duration: f64) -> String {
        format!(
            r#"{{"i":{i},"name":"{name}","version":"1.0.0","mode":"todo","target":"","features":[{features}],"start":0.0,"duration":{duration},"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}}"#
        )
    }

    #[test]
    fn a_library_built_twice_is_reported_with_its_extra_cost() {
        let t = timings(&[
            lib_unit(0, "proc-macro2", "\"proc-macro\"", 0.2),
            lib_unit(1, "proc-macro2", "", 0.15),
            lib_unit(2, "once", "", 5.0),
        ]);

        let rebuilt = built_more_than_once(&t);

        assert_eq!(rebuilt.len(), 1);
        let only = rebuilt.first().unwrap();
        assert_eq!((only.name.as_str(), only.units), ("proc-macro2", 2));
        assert!(close(only.seconds, 0.35));
        assert!(close(only.extra_seconds, 0.15));
    }

    #[test]
    fn a_library_with_a_build_script_and_a_binary_is_not_built_twice() {
        let t = timings(&[
            unit(0, "pkg", "todo", "", 1.0, &[]),
            unit(1, "pkg", "todo", " build-script", 1.0, &[]),
            unit(
                2,
                "pkg",
                "run-custom-build",
                " build-script (run)",
                1.0,
                &[],
            ),
            unit(3, "pkg", "todo", " pkg \\\"bin\\\"", 1.0, &[]),
        ]);

        assert_eq!(built_more_than_once(&t).len(), 0);
    }

    #[test]
    fn different_versions_are_different_packages() {
        let t = timings(&[
            unit(0, "dup", "todo", "", 1.0, &[]),
            r#"{"i":1,"name":"dup","version":"2.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}"#.to_owned(),
        ]);

        assert_eq!(built_more_than_once(&t).len(), 0);
    }

    #[test]
    fn rebuilt_packages_are_sorted_by_total_and_cut_at_top() {
        let t = timings(&[
            lib_unit(0, "small", "", 0.1),
            lib_unit(1, "small", "\"x\"", 0.1),
            lib_unit(2, "big", "", 2.0),
            lib_unit(3, "big", "\"x\"", 2.0),
        ]);

        let split = by_kind(&t, &ProcMacroFlags::new(), 1);

        let names: Vec<&str> = split.rebuilt.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["big"]);
    }

    #[test]
    fn a_share_of_nothing_is_zero() {
        assert!(close(share(1.0, 0.0), 0.0));
        assert!(close(share(1.0, 4.0), 0.25));
    }

    #[test]
    fn an_empty_build_gives_empty_lists() {
        let t = timings(&[]);

        let split = by_kind(&t, &ProcMacroFlags::new(), 5);

        assert_eq!(split.critical_units.len(), 0);
        assert!(close(split.total_seconds(), 0.0));
    }
}
