//! Joins the dependency graph, the build timings and the binary's symbol sizes into one
//! row per direct dependency of the examined package.

use std::collections::{BTreeMap, BTreeSet};

use crate::cost::{self, Cost, CostError, DependencyCost};
use crate::dep_graph::{DepGraph, Package};
use crate::kinds::{KindSeconds, ProcMacroFlags, UnitKind, classify};
use crate::timings::Timings;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("`cargo tree` listed no package")]
    NoRoot,
    #[error("several packages were examined ({0}); choose one with -p")]
    SeveralRoots(String),
    #[error(transparent)]
    Cost(#[from] CostError),
}

#[derive(Debug, PartialEq)]
pub struct Row {
    pub cost: DependencyCost,
    /// Features the build enabled on the dependency itself.
    pub features: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub struct Breakdown {
    pub root: Package,
    /// The package's own compile time (and size, when sized).
    pub root_cost: Cost,
    /// Whether `bytes` mean anything: false for a library-only build.
    pub sized: bool,
    /// Whether the costs carry build script and proc-macro seconds (`report --kinds`).
    pub kinds: bool,
    pub rows: Vec<Row>,
    /// Binary bytes no package in the graph claims: std/core/alloc, generics instantiated
    /// from them, C code.
    pub unattributed_bytes: u64,
    /// Crates present in several versions. Symbols carry no version, so their bytes are
    /// left unattributed rather than charged in full to each version.
    pub ambiguous_crates: Vec<String>,
}

impl Breakdown {
    /// The `top` dependencies with the largest exclusive build time, largest first.
    #[must_use]
    pub fn costliest(&self, top: usize) -> Vec<&Row> {
        let mut rows: Vec<&Row> = self.rows.iter().collect();
        rows.sort_by(|a, b| {
            b.cost
                .exclusive
                .seconds
                .total_cmp(&a.cost.exclusive.seconds)
        });
        rows.truncate(top);
        rows
    }
}

/// The single package a report is about.
///
/// # Errors
/// Fails when the graph has no root, or several (a workspace without `-p`).
pub fn single_root(graph: &DepGraph) -> Result<&Package, Error> {
    match graph.roots() {
        [] => Err(Error::NoRoot),
        [only] => Ok(only),
        several => Err(Error::SeveralRoots(
            several
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        )),
    }
}

/// What the timing report says about one package, summed over all its units.
#[derive(Debug, Default)]
struct PackageUnits<'a> {
    seconds: f64,
    build_script_seconds: f64,
    proc_macro_seconds: f64,
    features: BTreeSet<&'a str>,
}

/// Totals every package's units in one pass, so a cost lookup does not rescan them all.
///
/// With `flags` (see [`crate::cargo_metadata::proc_macros`]) the build script and proc-macro
/// parts of the time are split out too; without, they stay 0.
fn units_by_package<'a>(
    timings: &'a Timings,
    flags: Option<&ProcMacroFlags>,
) -> BTreeMap<(&'a str, &'a str), PackageUnits<'a>> {
    let mut by_package: BTreeMap<(&str, &str), PackageUnits<'_>> = BTreeMap::new();
    for unit in &timings.units {
        let entry = by_package
            .entry((unit.name.as_str(), unit.version.as_str()))
            .or_default();
        // Summing from `0.0` in unit order keeps the result bit-identical to a fold per
        // package; `Iterator::sum` would start from -0.0, which prints as `-0.00`.
        entry.seconds += unit.duration;
        if let Some(flags) = flags {
            match classify(unit, flags) {
                UnitKind::BuildScriptCompile | UnitKind::BuildScriptRun => {
                    entry.build_script_seconds += unit.duration;
                }
                UnitKind::ProcMacro => entry.proc_macro_seconds += unit.duration,
                UnitKind::Compile | UnitKind::HostDependency | UnitKind::Unknown => {}
            }
        }
        entry
            .features
            .extend(unit.features.iter().map(String::as_str));
    }
    by_package
}

/// Compile time of every package the build compiled, by name and version.
#[must_use]
pub fn seconds_by_package(timings: &Timings) -> BTreeMap<(String, String), f64> {
    units_by_package(timings, None)
        .into_iter()
        .map(|((name, version), units)| ((name.to_owned(), version.to_owned()), units.seconds))
        .collect()
}

/// The build script and proc-macro seconds of every package, by name and version.
#[must_use]
pub fn kind_seconds_by_package(
    timings: &Timings,
    flags: &ProcMacroFlags,
) -> BTreeMap<(String, String), KindSeconds> {
    units_by_package(timings, Some(flags))
        .into_iter()
        .map(|((name, version), units)| {
            (
                (name.to_owned(), version.to_owned()),
                KindSeconds {
                    build_script: units.build_script_seconds,
                    proc_macro: units.proc_macro_seconds,
                },
            )
        })
        .collect()
}

/// `breakdown_with_lib_names` for packages whose library is named after the package.
///
/// # Errors
/// Fails when the graph does not have exactly one root, or the sizes overflow.
pub fn breakdown(
    graph: &DepGraph,
    timings: &Timings,
    sizes: Option<&BTreeMap<String, u64>>,
) -> Result<Breakdown, Error> {
    breakdown_with_lib_names(graph, timings, sizes, &BTreeMap::new())
}

/// `sizes` is per crate with `_` in names (see `symbols::sizes_by_crate`); `None` when
/// there is no binary to size. `lib_names` maps a package name to its library name where
/// the two differ (see `cargo_metadata::lib_names`); others are looked up by package name.
///
/// # Errors
/// Fails when the graph does not have exactly one root, or the sizes overflow.
pub fn breakdown_with_lib_names(
    graph: &DepGraph,
    timings: &Timings,
    sizes: Option<&BTreeMap<String, u64>>,
    lib_names: &BTreeMap<String, String>,
) -> Result<Breakdown, Error> {
    breakdown_with_kinds(graph, timings, sizes, lib_names, None)
}

/// [`breakdown_with_lib_names`] that, given `flags`, also splits out each cost's build script
/// and proc-macro seconds (and sets [`Breakdown::kinds`]).
///
/// # Errors
/// Fails when the graph does not have exactly one root, or the sizes overflow.
pub fn breakdown_with_kinds(
    graph: &DepGraph,
    timings: &Timings,
    sizes: Option<&BTreeMap<String, u64>>,
    lib_names: &BTreeMap<String, String>,
    flags: Option<&ProcMacroFlags>,
) -> Result<Breakdown, Error> {
    let root = single_root(graph)?;

    let mut versions: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for package in graph.packages() {
        versions
            .entry(&package.name)
            .or_default()
            .insert(&package.version);
    }
    let ambiguous: BTreeSet<&str> = versions
        .iter()
        .filter(|(_, v)| v.len() > 1)
        .map(|(name, _)| *name)
        .collect();
    let size_of = |name: &str| {
        sizes
            .filter(|_| !ambiguous.contains(name))
            .and_then(|s| match lib_names.get(name) {
                Some(lib) => s.get(lib),
                None => s.get(&name.replace('-', "_")),
            })
            .copied()
            .unwrap_or(0)
    };

    let units = units_by_package(timings, flags);
    let cost_of = |package: &Package| {
        let unit = units.get(&(package.name.as_str(), package.version.as_str()));
        Cost {
            seconds: unit.map_or(0.0, |u| u.seconds),
            bytes: size_of(&package.name),
            build_script_seconds: unit.map_or(0.0, |u| u.build_script_seconds),
            proc_macro_seconds: unit.map_or(0.0, |u| u.proc_macro_seconds),
        }
    };

    let rows = cost::attribute(graph, root, cost_of)?
        .into_iter()
        .map(|cost| {
            let features = units
                .get(&(cost.package.name.as_str(), cost.package.version.as_str()))
                .map_or_else(Vec::new, |u| {
                    u.features.iter().map(|f| (*f).to_owned()).collect()
                });
            Row { cost, features }
        })
        .collect();

    let unattributed_bytes = match sizes {
        Some(all) => {
            let claimed = versions
                .keys()
                .try_fold(0_u64, |sum, name| sum.checked_add(size_of(name)))
                .ok_or(CostError::Overflow)?;
            let total = all
                .values()
                .try_fold(0_u64, |sum, bytes| sum.checked_add(*bytes))
                .ok_or(CostError::Overflow)?;
            total.checked_sub(claimed).ok_or(CostError::Overflow)?
        }
        None => 0,
    };
    Ok(Breakdown {
        root: root.clone(),
        root_cost: cost_of(root),
        sized: sizes.is_some(),
        kinds: flags.is_some(),
        rows,
        unattributed_bytes,
        ambiguous_crates: ambiguous.into_iter().map(str::to_owned).collect(),
    })
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::dep_graph::parse;
    use crate::test_support;

    fn unit(i: usize, name: &str, features: &str, duration: f64) -> String {
        format!(
            r#"{{"i":{i},"name":"{name}","version":"1.0.0","mode":"todo","target":"","features":[{features}],"start":0.0,"duration":{duration},"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}}"#
        )
    }

    fn timings_of(units: &[String]) -> Timings {
        test_support::timings_of(&units.join(","))
    }

    fn raw_unit(i: usize, name: &str, mode: &str, target: &str, duration: f64) -> String {
        format!(
            r#"{{"i":{i},"name":"{name}","version":"1.0.0","mode":"{mode}","target":"{target}","features":[],"start":0.0,"duration":{duration},"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}}"#
        )
    }

    fn kind_timings() -> Timings {
        test_support::timings_of(
            &[
                raw_unit(0, "app", "todo", "", 1.0),
                raw_unit(1, "dep", "todo", "", 2.0),
                raw_unit(2, "dep", "todo", " build-script", 0.5),
                raw_unit(3, "dep", "run-custom-build", " build-script (run)", 1.5),
                raw_unit(4, "derive", "todo", "", 3.0),
            ]
            .join(","),
        )
    }

    fn kind_flags() -> ProcMacroFlags {
        [("app", false), ("dep", false), ("derive", true)]
            .into_iter()
            .map(|(n, p)| ((n.to_owned(), "1.0.0".to_owned()), p))
            .collect()
    }

    #[test]
    fn kinds_split_each_costs_build_script_and_proc_macro_seconds() {
        let graph = parse("0app v1.0.0\n1dep v1.0.0\n1derive v1.0.0\n").unwrap();

        let result = breakdown_with_kinds(
            &graph,
            &kind_timings(),
            None,
            &BTreeMap::new(),
            Some(&kind_flags()),
        )
        .unwrap();

        let dep = result
            .rows
            .iter()
            .find(|r| r.cost.package.name == "dep")
            .unwrap();
        let derive = result
            .rows
            .iter()
            .find(|r| r.cost.package.name == "derive")
            .unwrap();
        assert!(result.kinds);
        assert!((dep.cost.exclusive.seconds - 4.0).abs() < 1e-9);
        assert!((dep.cost.exclusive.build_script_seconds - 2.0).abs() < 1e-9);
        assert!((derive.cost.exclusive.proc_macro_seconds - 3.0).abs() < 1e-9);
        assert!((result.root_cost.build_script_seconds).abs() < 1e-9);
    }

    #[test]
    fn without_flags_the_kind_parts_stay_zero_and_kinds_is_off() {
        let graph = parse("0app v1.0.0\n1dep v1.0.0\n1derive v1.0.0\n").unwrap();

        let result = breakdown(&graph, &kind_timings(), None).unwrap();

        assert!(!result.kinds);
        assert!(
            result
                .rows
                .iter()
                .all(|r| r.cost.exclusive.build_script_seconds.abs() < 1e-9)
        );
    }

    #[test]
    fn kind_seconds_by_package_sums_build_script_compile_and_run() {
        let by = kind_seconds_by_package(&kind_timings(), &kind_flags());

        let dep = by.get(&("dep".to_owned(), "1.0.0".to_owned())).unwrap();
        assert!((dep.build_script - 2.0).abs() < 1e-9);
        assert!(dep.proc_macro.abs() < 1e-9);
    }

    #[test]
    fn seconds_are_summed_per_name_and_version() {
        let timings = test_support::timings_of(&format!(
            "{},{}",
            unit(0, "dep", "", 1.5),
            unit(1, "dep", "", 2.0)
        ));

        let seconds = seconds_by_package(&timings);

        assert_eq!(
            seconds.get(&("dep".to_owned(), "1.0.0".to_owned())),
            Some(&3.5)
        );
        assert_eq!(seconds.len(), 1);
    }

    #[test]
    fn a_crate_is_sized_by_its_lib_name_when_that_differs_from_the_package_name() {
        let graph = parse("0app v1.0.0\n1my-pkg v1.0.0\n").unwrap();
        let sizes = BTreeMap::from([("app".to_owned(), 5), ("other_name".to_owned(), 70)]);
        let lib_names = BTreeMap::from([("my-pkg".to_owned(), "other_name".to_owned())]);

        let result =
            breakdown_with_lib_names(&graph, &timings_of(&[]), Some(&sizes), &lib_names).unwrap();

        assert_eq!(result.rows.first().unwrap().cost.exclusive.bytes, 70);
        assert_eq!(result.unattributed_bytes, 0);
    }

    #[test]
    fn without_a_lib_name_the_package_name_with_underscores_is_used() {
        let graph = parse("0app v1.0.0\n1my-pkg v1.0.0\n").unwrap();
        let sizes = BTreeMap::from([("my_pkg".to_owned(), 9)]);

        let result =
            breakdown_with_lib_names(&graph, &timings_of(&[]), Some(&sizes), &BTreeMap::new())
                .unwrap();

        assert_eq!(result.rows.first().unwrap().cost.exclusive.bytes, 9);
    }

    #[test]
    fn rows_carry_time_size_and_features_per_dependency() {
        let graph = parse("0app v1.0.0\n1my-dep v1.0.0\n2leaf v1.0.0\n").unwrap();
        let timings = timings_of(&[
            unit(0, "app", "", 1.0),
            unit(1, "my-dep", r#""rt","net""#, 2.0),
            unit(2, "leaf", "", 3.0),
        ]);
        let sizes = BTreeMap::from([
            ("app".to_owned(), 5),
            ("my_dep".to_owned(), 100),
            ("leaf".to_owned(), 20),
        ]);

        let result = breakdown(&graph, &timings, Some(&sizes)).unwrap();

        assert_eq!(result.root.name, "app");
        assert!((result.root_cost.seconds - 1.0).abs() < f64::EPSILON);
        assert_eq!(result.root_cost.bytes, 5);
        assert!(result.sized);
        let row = result.rows.first().unwrap();
        assert_eq!(row.features, ["net", "rt"]);
        assert!((row.cost.exclusive.seconds - 5.0).abs() < f64::EPSILON);
        assert_eq!(row.cost.exclusive.bytes, 120);
        assert_eq!(row.cost.exclusive_crates, 2);
    }

    #[test]
    fn units_of_one_package_are_summed() {
        let graph = parse("0app v1.0.0\n1dep v1.0.0\n").unwrap();
        // A library unit plus its build script.
        let timings = timings_of(&[unit(0, "dep", "", 1.5), unit(1, "dep", "", 0.5)]);

        let result = breakdown(&graph, &timings, None).unwrap();

        let row = result.rows.first().unwrap();
        assert!((row.cost.inclusive.seconds - 2.0).abs() < f64::EPSILON);
        assert!(!result.sized);
        assert_eq!(row.cost.inclusive.bytes, 0);
    }

    #[test]
    fn a_package_without_units_costs_positive_zero() {
        let graph = parse("0app v1.0.0\n1dep v1.0.0\n").unwrap();

        let result = breakdown(&graph, &timings_of(&[]), None).unwrap();

        let row = result.rows.first().unwrap();
        assert_eq!(row.cost.exclusive.seconds.to_bits(), 0.0_f64.to_bits());
        assert_eq!(result.root_cost.seconds.to_bits(), 0.0_f64.to_bits());
    }

    #[test]
    fn features_are_unioned_across_units_and_sorted() {
        let graph = parse("0app v1.0.0\n1dep v1.0.0\n").unwrap();
        let timings = timings_of(&[
            unit(0, "dep", r#""rt","net""#, 1.0),
            unit(1, "dep", r#""alloc","net""#, 1.0),
        ]);

        let result = breakdown(&graph, &timings, None).unwrap();

        assert_eq!(
            result.rows.first().unwrap().features,
            ["alloc", "net", "rt"]
        );
    }

    #[test]
    fn several_roots_are_rejected() {
        let graph = parse("0a v1.0.0\n0b v1.0.0\n").unwrap();

        assert_eq!(
            breakdown(&graph, &timings_of(&[]), None).unwrap_err(),
            Error::SeveralRoots("a, b".to_owned())
        );
    }

    #[test]
    fn an_empty_graph_has_no_root() {
        let graph = parse("").unwrap();

        assert_eq!(
            breakdown(&graph, &timings_of(&[]), None).unwrap_err(),
            Error::NoRoot
        );
    }

    #[test]
    fn a_crate_in_two_versions_is_not_charged_to_either() {
        let graph = parse("0app v1.0.0\n1x v1.0.0\n1y v1.0.0\n2x v2.0.0\n").unwrap();
        let sizes = BTreeMap::from([("x".to_owned(), 500), ("y".to_owned(), 70)]);

        let result = breakdown(&graph, &timings_of(&[]), Some(&sizes)).unwrap();

        assert_eq!(result.ambiguous_crates, ["x"]);
        let x = result.rows.first().unwrap();
        assert_eq!(x.cost.inclusive.bytes, 0);
        assert_eq!(result.unattributed_bytes, 500);
    }

    #[test]
    fn bytes_no_package_claims_are_reported_as_unattributed() {
        let graph = parse("0app v1.0.0\n1dep v1.0.0\n").unwrap();
        let sizes = BTreeMap::from([
            ("app".to_owned(), 10),
            ("dep".to_owned(), 20),
            ("std".to_owned(), 300),
            ("[other]".to_owned(), 5),
        ]);

        let result = breakdown(&graph, &timings_of(&[]), Some(&sizes)).unwrap();

        assert_eq!(result.unattributed_bytes, 305);
    }

    #[test]
    fn costliest_orders_by_exclusive_seconds() {
        let graph = parse("0app v1.0.0\n1small v1.0.0\n1big v1.0.0\n1mid v1.0.0\n").unwrap();
        let timings = timings_of(&[
            unit(0, "app", "", 1.0),
            unit(1, "small", "", 0.5),
            unit(2, "big", "", 3.0),
            unit(3, "mid", "", 2.0),
        ]);
        let result = breakdown(&graph, &timings, None).unwrap();

        let names: Vec<&str> = result
            .costliest(2)
            .iter()
            .map(|r| r.cost.package.name.as_str())
            .collect();

        assert_eq!(names, ["big", "mid"]);
    }
}
