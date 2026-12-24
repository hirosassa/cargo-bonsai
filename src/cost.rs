//! Attributes build time and binary size to each direct dependency of a root package.
//!
//! *Exclusive* counts only crates reachable through that dependency alone, so it is what
//! removing the dependency would save. *Inclusive* counts everything underneath it,
//! shared crates included.

use std::collections::{BTreeMap, BTreeSet};

use crate::dep_graph::{DepGraph, Package};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Cost {
    pub seconds: f64,
    pub bytes: u64,
    /// The part of `seconds` spent compiling or running build scripts.
    pub build_script_seconds: f64,
    /// The part of `seconds` spent compiling proc-macros.
    pub proc_macro_seconds: f64,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CostError {
    #[error("the summed binary size overflows u64")]
    Overflow,
}

impl Cost {
    fn add(self, other: Self) -> Result<Self, CostError> {
        Ok(Self {
            seconds: self.seconds + other.seconds,
            build_script_seconds: self.build_script_seconds + other.build_script_seconds,
            proc_macro_seconds: self.proc_macro_seconds + other.proc_macro_seconds,
            bytes: self
                .bytes
                .checked_add(other.bytes)
                .ok_or(CostError::Overflow)?,
        })
    }
}

#[derive(Debug, PartialEq)]
pub struct DependencyCost {
    pub package: Package,
    pub exclusive: Cost,
    /// Number of crates behind `exclusive`.
    pub exclusive_crates: usize,
    pub inclusive: Cost,
}

/// `package` and everything it transitively depends on.
fn reach<'a>(graph: &'a DepGraph, package: &'a Package) -> BTreeSet<&'a Package> {
    let mut seen = BTreeSet::new();
    let mut pending = vec![package];
    while let Some(next) = pending.pop() {
        if seen.insert(next) {
            pending.extend(graph.children(next));
        }
    }
    seen
}

fn total<'a>(
    mut packages: impl Iterator<Item = &'a Package>,
    cost_of: &impl Fn(&Package) -> Cost,
) -> Result<Cost, CostError> {
    packages.try_fold(Cost::default(), |sum, p| sum.add(cost_of(p)))
}

/// One entry per direct dependency of `root`, in the order cargo lists them.
///
/// # Errors
/// Fails when the summed sizes overflow.
pub fn attribute(
    graph: &DepGraph,
    root: &Package,
    cost_of: impl Fn(&Package) -> Cost,
) -> Result<Vec<DependencyCost>, CostError> {
    let direct = graph.children(root);
    let reaches: Vec<BTreeSet<&Package>> = direct.iter().map(|d| reach(graph, d)).collect();
    // How many direct dependencies reach each package: exclusive means exactly one.
    let mut reached_by: BTreeMap<&Package, usize> = BTreeMap::new();
    for package in reaches.iter().flatten().copied() {
        let count = reached_by.entry(package).or_default();
        *count = count.saturating_add(1);
    }

    direct
        .iter()
        .zip(&reaches)
        .map(|(package, own)| {
            let exclusive: Vec<&Package> = own
                .iter()
                .copied()
                .filter(|p| reached_by.get(p).copied() == Some(1))
                .collect();
            Ok(DependencyCost {
                package: package.clone(),
                exclusive: total(exclusive.iter().copied(), &cost_of)?,
                exclusive_crates: exclusive.len(),
                inclusive: total(own.iter().copied(), &cost_of)?,
            })
        })
        .collect()
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::dep_graph::parse;

    /// 1s and 10 bytes per crate, so costs equal crate counts.
    fn unit(_: &Package) -> Cost {
        Cost {
            seconds: 1.0,
            bytes: 10,
            ..Cost::default()
        }
    }

    fn attribute_tree(tree: &str) -> Vec<DependencyCost> {
        let graph = parse(tree).unwrap();
        let root = graph.roots().first().unwrap();
        attribute(&graph, root, unit).unwrap()
    }

    #[test]
    fn a_chain_counts_fully_as_exclusive() {
        let costs = attribute_tree("0app v1.0.0\n1a v1.0.0\n2b v1.0.0\n3c v1.0.0\n");

        let a = costs.first().unwrap();
        assert_eq!(a.exclusive_crates, 3);
        assert_eq!(a.exclusive.bytes, 30);
        assert_eq!(a.inclusive.bytes, 30);
    }

    #[test]
    fn a_shared_crate_is_inclusive_for_both_but_exclusive_for_neither() {
        let costs = attribute_tree(
            "0app v1.0.0\n1a v1.0.0\n2shared v1.0.0\n1b v1.0.0\n2shared v1.0.0 (*)\n",
        );

        for dep in &costs {
            assert_eq!(dep.exclusive_crates, 1, "{}", dep.package);
            assert_eq!(dep.inclusive.bytes, 20, "{}", dep.package);
        }
    }

    #[test]
    fn a_dependency_also_pulled_in_by_a_sibling_is_not_exclusive() {
        let costs = attribute_tree("0app v1.0.0\n1a v1.0.0\n2b v1.0.0\n1b v1.0.0\n");

        let a = costs.first().unwrap();
        let b = costs.get(1).unwrap();
        assert_eq!(a.exclusive_crates, 1);
        assert_eq!(b.exclusive_crates, 0);
        assert!((b.exclusive.seconds).abs() < f64::EPSILON);
        assert_eq!(b.inclusive.bytes, 10);
    }

    #[test]
    fn costs_come_from_the_lookup() {
        let graph = parse("0app v1.0.0\n1a v1.0.0\n").unwrap();
        let root = graph.roots().first().unwrap();

        let costs = attribute(&graph, root, |p| Cost {
            seconds: 2.5,
            bytes: if p.name == "a" { 7 } else { 0 },
            ..Cost::default()
        })
        .unwrap();

        let a = costs.first().unwrap();
        assert!((a.exclusive.seconds - 2.5).abs() < f64::EPSILON);
        assert_eq!(a.exclusive.bytes, 7);
    }

    #[test]
    fn the_build_script_and_proc_macro_parts_add_up_like_the_total() {
        let graph = parse("0app v1.0.0\n1a v1.0.0\n2b v1.0.0\n").unwrap();
        let root = graph.roots().first().unwrap();

        let costs = attribute(&graph, root, |p| Cost {
            seconds: 3.0,
            build_script_seconds: if p.name == "b" { 1.0 } else { 0.5 },
            proc_macro_seconds: 0.25,
            ..Cost::default()
        })
        .unwrap();

        let a = costs.first().unwrap();
        assert!((a.inclusive.build_script_seconds - 1.5).abs() < 1e-9);
        assert!((a.inclusive.proc_macro_seconds - 0.5).abs() < 1e-9);
        assert!((a.exclusive.seconds - 6.0).abs() < 1e-9);
    }

    #[test]
    fn overflowing_sizes_are_an_error() {
        let graph = parse("0app v1.0.0\n1a v1.0.0\n2b v1.0.0\n").unwrap();
        let root = graph.roots().first().unwrap();

        let err = attribute(&graph, root, |_| Cost {
            bytes: u64::MAX,
            ..Cost::default()
        })
        .unwrap_err();

        assert_eq!(err, CostError::Overflow);
    }
}
