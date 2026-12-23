//! Joins the dependency graph, the build timings and the binary's symbol sizes into one
//! row per direct dependency of the examined package.

use std::collections::{BTreeMap, BTreeSet};

use crate::cost::{self, Cost, CostError, DependencyCost};
use crate::dep_graph::{DepGraph, Package};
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
    features: BTreeSet<&'a str>,
}

/// Totals every package's units in one pass, so a cost lookup does not rescan them all.
fn units_by_package(timings: &Timings) -> BTreeMap<(&str, &str), PackageUnits<'_>> {
    let mut by_package: BTreeMap<(&str, &str), PackageUnits<'_>> = BTreeMap::new();
    for unit in &timings.units {
        let entry = by_package
            .entry((unit.name.as_str(), unit.version.as_str()))
            .or_default();
        // Summing from `0.0` in unit order keeps the result bit-identical to a fold per
        // package; `Iterator::sum` would start from -0.0, which prints as `-0.00`.
        entry.seconds += unit.duration;
        entry
            .features
            .extend(unit.features.iter().map(String::as_str));
    }
    by_package
}

/// Compile time of every package the build compiled, by name and version.
#[must_use]
pub fn seconds_by_package(timings: &Timings) -> BTreeMap<(String, String), f64> {
    units_by_package(timings)
        .into_iter()
        .map(|((name, version), units)| ((name.to_owned(), version.to_owned()), units.seconds))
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

    let units = units_by_package(timings);
    let cost_of = |package: &Package| Cost {
        seconds: units
            .get(&(package.name.as_str(), package.version.as_str()))
            .map_or(0.0, |u| u.seconds),
        bytes: size_of(&package.name),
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
