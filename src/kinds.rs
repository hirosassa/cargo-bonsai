//! Splits the time of a build by what each unit is: a normal compile, a build script (compiled
//! or run) or a proc-macro. Pure; the proc-macro flags come from `cargo metadata`.

use std::collections::{BTreeMap, BTreeSet};

use crate::timings::{Timings, Unit};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Compile,
    BuildScriptCompile,
    BuildScriptRun,
    ProcMacro,
    /// A library only proc-macros and build scripts need (`syn` when no normal code uses it);
    /// only told apart with host sides (`time --by kind --host-deps`).
    HostDependency,
    /// Not a build script and absent from `cargo metadata`, so it cannot be told apart.
    Unknown,
}

impl UnitKind {
    pub const ALL: [UnitKind; 6] = [
        UnitKind::Compile,
        UnitKind::BuildScriptCompile,
        UnitKind::BuildScriptRun,
        UnitKind::ProcMacro,
        UnitKind::HostDependency,
        UnitKind::Unknown,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            UnitKind::Compile => "compile",
            UnitKind::BuildScriptCompile => "build script compile",
            UnitKind::BuildScriptRun => "build script run",
            UnitKind::ProcMacro => "proc-macro",
            UnitKind::HostDependency => "host dependency",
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
            UnitKind::HostDependency => "host_dependency",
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

/// Which side of a `--target` build a library that is not a proc-macro serves, when it is not
/// plain target code. Packages the map does not list are target code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Only proc-macros and build scripts (directly or through each other) need it.
    HostOnly,
    /// Needed by both host-side and normal code, e.g. `syn` also used by a normal library.
    Shared,
}

/// `(package name, version)` -> its [`Side`], where it is not target code.
pub type HostSides = BTreeMap<(String, String), Side>;

/// What `unit` is. Build scripts are recognised by the timings report itself; proc-macros only
/// by the metadata, since the report lists them like any other library.
#[must_use]
pub fn classify(unit: &Unit, flags: &ProcMacroFlags) -> UnitKind {
    classify_with_sides(unit, flags, &HostSides::new())
}

/// [`classify`] that also tells host-only libraries apart from normal compiles.
#[must_use]
pub fn classify_with_sides(unit: &Unit, flags: &ProcMacroFlags, sides: &HostSides) -> UnitKind {
    if unit.mode == "run-custom-build" || unit.target == "build-script (run)" {
        return UnitKind::BuildScriptRun;
    }
    if unit.target == "build-script" {
        return UnitKind::BuildScriptCompile;
    }
    let key = (unit.name.clone(), unit.version.clone());
    match flags.get(&key) {
        None => UnitKind::Unknown,
        Some(true) if unit.target.is_empty() => UnitKind::ProcMacro,
        Some(_) if unit.target.is_empty() && sides.get(&key) == Some(&Side::HostOnly) => {
            UnitKind::HostDependency
        }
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
    /// Libraries host-side code shares with normal code (empty without host sides).
    pub shared_with_host: Vec<SharedWithHost>,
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
        .filter(|t| !matches!(t.kind, UnitKind::Unknown | UnitKind::HostDependency) || t.units > 0)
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

/// One resolved dependency edge, by the kinds of dependency it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEdge {
    pub to: String,
    /// A `[dependencies]` edge.
    pub normal: bool,
    /// A `[build-dependencies]` edge.
    pub build: bool,
}

/// The package graph as cargo resolved it, with just what the host / target split needs.
/// Dev-dependency edges are left out by whoever builds it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostGraph {
    pub proc_macros: BTreeSet<String>,
    pub edges: BTreeMap<String, Vec<HostEdge>>,
    pub roots: Vec<String>,
}

/// Which packages are host-only or shared between the host and the target, by package id.
///
/// Target code is what the roots reach through normal edges without going into a proc-macro.
/// Host code starts at proc-macros and build dependencies and follows every edge from there.
/// A package only the host reaches is [`Side::HostOnly`]; one both reach is [`Side::Shared`].
#[must_use]
pub fn host_sides(graph: &HostGraph) -> BTreeMap<String, Side> {
    let children = |id: &str, wanted: fn(&HostEdge) -> bool| -> Vec<&str> {
        graph
            .edges
            .get(id)
            .into_iter()
            .flatten()
            .filter(|e| wanted(e))
            .map(|e| e.to.as_str())
            .collect()
    };
    let mut target: BTreeSet<&str> = BTreeSet::new();
    let mut entries: BTreeSet<&str> = BTreeSet::new();
    let mut pending: Vec<&str> = Vec::new();
    for root in &graph.roots {
        if graph.proc_macros.contains(root) {
            entries.insert(root);
        } else {
            pending.push(root);
        }
    }
    while let Some(id) = pending.pop() {
        if !target.insert(id) {
            continue;
        }
        entries.extend(children(id, |e| e.build));
        for child in children(id, |e| e.normal) {
            if graph.proc_macros.contains(child) {
                target.insert(child);
                entries.insert(child);
            } else {
                pending.push(child);
            }
        }
    }
    let mut host: BTreeSet<&str> = BTreeSet::new();
    let mut pending: Vec<&str> = entries.into_iter().collect();
    while let Some(id) = pending.pop() {
        if host.insert(id) {
            pending.extend(children(id, |e| e.normal || e.build));
        }
    }
    host.into_iter()
        .map(|id| {
            let side = if target.contains(id) {
                Side::Shared
            } else {
                Side::HostOnly
            };
            (id.to_owned(), side)
        })
        .collect()
}

/// A library counted as a normal compile although host-side code needs it too.
#[derive(Debug, Clone, PartialEq)]
pub struct SharedWithHost {
    pub name: String,
    pub version: String,
    pub seconds: f64,
}

/// The packages `sides` calls [`Side::Shared`] that were compiled, slowest first. Their time
/// stays in `compile`: it is not split between the two sides.
fn shared_with_host(
    classified: &[(&Unit, UnitKind)],
    sides: &HostSides,
    top: usize,
) -> Vec<SharedWithHost> {
    let mut seconds: BTreeMap<(&str, &str), f64> = BTreeMap::new();
    for (unit, kind) in classified {
        let key = (unit.name.clone(), unit.version.clone());
        if *kind == UnitKind::Compile
            && unit.target.is_empty()
            && sides.get(&key) == Some(&Side::Shared)
        {
            *seconds.entry((&unit.name, &unit.version)).or_insert(0.0) += unit.duration;
        }
    }
    let mut shared: Vec<SharedWithHost> = seconds
        .into_iter()
        .map(|((name, version), seconds)| SharedWithHost {
            name: name.to_owned(),
            version: version.to_owned(),
            seconds,
        })
        .collect();
    shared.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
    shared.truncate(top);
    shared
}

/// Splits the build by [`UnitKind`], listing the `top` slowest build scripts and proc-macros.
#[must_use]
pub fn by_kind<'a>(timings: &'a Timings, flags: &ProcMacroFlags, top: usize) -> ByKind<'a> {
    by_kind_with_sides(timings, flags, &HostSides::new(), top)
}

/// [`by_kind`] that also separates host-only libraries and lists the shared ones.
#[must_use]
pub fn by_kind_with_sides<'a>(
    timings: &'a Timings,
    flags: &ProcMacroFlags,
    sides: &HostSides,
    top: usize,
) -> ByKind<'a> {
    let classified: Vec<(&Unit, UnitKind)> = timings
        .units
        .iter()
        .map(|u| (u, classify_with_sides(u, flags, sides)))
        .collect();
    let critical: Vec<(&Unit, UnitKind)> = timings
        .critical_units()
        .into_iter()
        .map(|u| (u, classify_with_sides(u, flags, sides)))
        .collect();
    ByKind {
        shared_with_host: shared_with_host(&classified, sides, top),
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

    fn graph(proc_macros: &[&str], roots: &[&str], edges: &[(&str, &str, &str)]) -> HostGraph {
        let mut graph = HostGraph {
            proc_macros: proc_macros.iter().map(|s| (*s).to_owned()).collect(),
            roots: roots.iter().map(|s| (*s).to_owned()).collect(),
            ..HostGraph::default()
        };
        for (from, to, kind) in edges {
            graph
                .edges
                .entry((*from).to_owned())
                .or_default()
                .push(HostEdge {
                    to: (*to).to_owned(),
                    normal: kind.contains("normal"),
                    build: kind.contains("build"),
                });
        }
        graph
    }

    fn side(sides: &BTreeMap<String, Side>, id: &str) -> Option<Side> {
        sides.get(id).copied()
    }

    #[test]
    fn a_library_only_a_proc_macro_needs_is_host_only() {
        let g = graph(
            &["derive"],
            &["app"],
            &[
                ("app", "derive", "normal"),
                ("derive", "syn", "normal"),
                ("syn", "quote", "normal"),
            ],
        );

        let sides = host_sides(&g);

        assert_eq!(side(&sides, "syn"), Some(Side::HostOnly));
        assert_eq!(side(&sides, "quote"), Some(Side::HostOnly));
        assert_eq!(side(&sides, "app"), None);
    }

    #[test]
    fn a_library_normal_code_also_uses_is_shared_not_host_only() {
        let g = graph(
            &["derive"],
            &["app"],
            &[
                ("app", "derive", "normal"),
                ("app", "lib", "normal"),
                ("derive", "syn", "normal"),
                ("lib", "syn", "normal"),
            ],
        );

        let sides = host_sides(&g);

        assert_eq!(side(&sides, "syn"), Some(Side::Shared));
        assert_eq!(side(&sides, "lib"), None);
    }

    #[test]
    fn build_dependencies_and_what_they_need_are_host_only() {
        let g = graph(
            &[],
            &["app"],
            &[
                ("app", "cc", "build"),
                ("cc", "shlex", "normal"),
                ("app", "lib", "normal"),
            ],
        );

        let sides = host_sides(&g);

        assert_eq!(side(&sides, "cc"), Some(Side::HostOnly));
        assert_eq!(side(&sides, "shlex"), Some(Side::HostOnly));
    }

    #[test]
    fn a_crate_that_is_both_a_dependency_and_a_build_dependency_is_shared() {
        let g = graph(&[], &["app"], &[("app", "both", "normal build")]);

        assert_eq!(side(&host_sides(&g), "both"), Some(Side::Shared));
    }

    #[test]
    fn packages_nothing_reaches_are_not_listed_and_a_proc_macro_root_serves_the_host() {
        let g = graph(
            &["derive"],
            &["derive", "other"],
            &[("derive", "syn", "normal"), ("other", "dev_only", "")],
        );

        let sides = host_sides(&g);

        assert_eq!(side(&sides, "syn"), Some(Side::HostOnly));
        assert_eq!(side(&sides, "dev_only"), None);
    }

    #[test]
    fn host_only_libraries_get_their_own_kind_and_shared_ones_are_listed() {
        let t = timings(&[
            unit(0, "syn", "todo", "", 2.0, &[]),
            unit(1, "shared", "todo", "", 1.0, &[]),
            unit(2, "plain", "todo", "", 4.0, &[]),
        ]);
        let flags = flags(&[("syn", false), ("shared", false), ("plain", false)]);
        let sides: HostSides = [
            (("syn".to_owned(), "1.0.0".to_owned()), Side::HostOnly),
            (("shared".to_owned(), "1.0.0".to_owned()), Side::Shared),
        ]
        .into_iter()
        .collect();

        let split = by_kind_with_sides(&t, &flags, &sides, 5);
        let plain = by_kind(&t, &flags, 5);

        let host = split
            .totals
            .iter()
            .find(|x| x.kind == UnitKind::HostDependency)
            .unwrap();
        let compile = split
            .totals
            .iter()
            .find(|x| x.kind == UnitKind::Compile)
            .unwrap();
        assert!(close(host.seconds, 2.0) && close(compile.seconds, 5.0));
        let shared: Vec<&str> = split
            .shared_with_host
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(shared, ["shared"]);
        assert!(
            plain
                .totals
                .iter()
                .all(|x| x.kind != UnitKind::HostDependency)
        );
        assert_eq!(plain.shared_with_host.len(), 0);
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
