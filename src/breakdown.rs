//! Joins the dependency graph, the build timings and the binary's symbol sizes into one
//! row per direct dependency of the examined package.

use std::collections::{BTreeMap, BTreeSet};

use crate::cost::{self, Cost, CostError, DependencyCost};
use crate::dep_graph::{DepGraph, Package};
use crate::timings::{Timings, Unit};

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
    /// from them, C code, crates whose library name differs from the package name.
    pub unattributed_bytes: u64,
    /// Crates present in several versions. Symbols carry no version, so their bytes are
    /// left unattributed rather than charged in full to each version.
    pub ambiguous_crates: Vec<String>,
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

fn is_this_unit(unit: &Unit, package: &Package) -> bool {
    unit.name == package.name && unit.version == package.version
}

/// `sizes` is per crate with `_` in names (see `symbols::sizes_by_crate`); `None` when
/// there is no binary to size.
///
/// # Errors
/// Fails when the graph does not have exactly one root, or the sizes overflow.
pub fn breakdown(
    graph: &DepGraph,
    timings: &Timings,
    sizes: Option<&BTreeMap<String, u64>>,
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
            .and_then(|s| s.get(&name.replace('-', "_")))
            .copied()
            .unwrap_or(0)
    };

    let cost_of = |package: &Package| Cost {
        seconds: timings
            .units
            .iter()
            .filter(|u| is_this_unit(u, package))
            // `Iterator::sum` starts from -0.0, which prints as `-0.00`.
            .fold(0.0, |total, u| total + u.duration),
        bytes: size_of(&package.name),
    };

    let rows = cost::attribute(graph, root, cost_of)?
        .into_iter()
        .map(|cost| {
            let features: BTreeSet<&String> = timings
                .units
                .iter()
                .filter(|u| is_this_unit(u, &cost.package))
                .flat_map(|u| &u.features)
                .collect();
            Row {
                features: features.into_iter().cloned().collect(),
                cost,
            }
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
    use crate::timings;

    fn unit(i: usize, name: &str, features: &str, duration: f64) -> String {
        format!(
            r#"{{"i":{i},"name":"{name}","version":"1.0.0","mode":"todo","target":"","features":[{features}],"start":0.0,"duration":{duration},"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}}"#
        )
    }

    fn timings_of(units: &[String]) -> Timings {
        timings::parse(&format!("const UNIT_DATA = [{}];\n", units.join(","))).unwrap()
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
}
