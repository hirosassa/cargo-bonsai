//! Explains why a crate feature is enabled in a resolved dependency graph.

use std::collections::{BTreeMap, BTreeSet, VecDeque, btree_map};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackageId(pub String);

impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepKind {
    Normal,
    Build,
    Dev,
}

/// A dependency edge as declared in the dependent's manifest.
#[derive(Debug, Clone)]
pub struct Dependency {
    pub target: PackageId,
    /// Name used in the dependent's feature table (`name/feature`), i.e. the rename if any.
    pub local_name: String,
    pub features: Vec<String>,
    pub uses_default: bool,
    /// Optional dependencies only take effect once the dependent activates them.
    pub optional: bool,
    pub kind: DepKind,
    /// The `cfg(..)` / target triple the dependency is restricted to, if any.
    pub target_cfg: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Package {
    pub id: PackageId,
    pub name: String,
    pub version: String,
    pub is_member: bool,
    pub feature_table: BTreeMap<String, Vec<String>>,
    pub enabled: BTreeSet<String>,
    pub dependencies: Vec<Dependency>,
}

#[derive(Debug, Default)]
pub struct FeatureGraph {
    packages: BTreeMap<PackageId, Package>,
}

/// Matches `dep/feature` and `dep?/feature` entries of a feature table.
fn is_forward(entry: &str, dep_name: &str, feature: &str) -> bool {
    entry
        .strip_prefix(dep_name)
        .map(|rest| rest.strip_prefix('?').unwrap_or(rest))
        .and_then(|rest| rest.strip_prefix('/'))
        == Some(feature)
}

/// Whether a feature-table entry switches `feature` on within the same package.
///
/// Besides the exact name, `dep/feat` (without `?`) also activates the optional
/// dependency `dep`, i.e. its implicit feature `dep` and the activation marker `dep:dep`.
fn entry_enables(entry: &str, feature: &str) -> bool {
    if entry == feature {
        return true;
    }
    match entry.split_once('/') {
        Some((dep, _)) if !dep.ends_with('?') => {
            dep == feature || feature.strip_prefix("dep:") == Some(dep)
        }
        _ => false,
    }
}

/// Enabled features of `pkg` whose table entries satisfy `implies`.
fn enabling_features<'a>(
    pkg: &'a Package,
    implies: impl Fn(&str) -> bool + 'a,
) -> impl Iterator<Item = Because> + 'a {
    pkg.feature_table
        .iter()
        .filter(move |(name, entries)| {
            pkg.enabled.contains(*name) && entries.iter().any(|e| implies(e))
        })
        .map(|(name, _)| Because::Feature {
            package: pkg.id.clone(),
            feature: name.clone(),
        })
}

impl FeatureGraph {
    #[must_use]
    pub fn new(packages: Vec<Package>) -> Self {
        Self {
            packages: packages.into_iter().map(|p| (p.id.clone(), p)).collect(),
        }
    }

    /// Resolves a user-supplied crate name (or `name@version` / exact id) to a unique package.
    ///
    /// # Errors
    /// Fails when nothing matches, or when several packages match.
    pub fn resolve(&self, query: &str) -> Result<PackageId, Error> {
        let exact = PackageId(query.to_owned());
        if self.packages.contains_key(&exact) {
            return Ok(exact);
        }
        let matches: Vec<&PackageId> = self
            .packages
            .values()
            .filter(|p| p.name == query || format!("{}@{}", p.name, p.version) == query)
            .map(|p| &p.id)
            .collect();
        match matches.as_slice() {
            [only] => Ok((*only).clone()),
            [] => Err(Error::UnknownPackage(query.to_owned())),
            _ => Err(Error::AmbiguousPackage {
                name: query.to_owned(),
                candidates: matches.iter().map(|id| id.0.clone()).collect(),
            }),
        }
    }

    /// Direct reasons `feature` of `pkg` is switched on.
    fn causes(&self, pkg: &Package, feature: &str) -> Vec<Because> {
        let mut out: Vec<Because> = enabling_features(pkg, |e| entry_enables(e, feature)).collect();

        for dependent in self.packages.values() {
            for dep in dependent.dependencies.iter().filter(|d| d.target == pkg.id) {
                let declared = dep.features.iter().any(|f| f == feature)
                    || (feature == "default" && dep.uses_default);
                if declared {
                    out.push(if dep.optional {
                        // The declaration only counts once the dependent activates the dependency.
                        Because::Feature {
                            package: dependent.id.clone(),
                            feature: format!("dep:{}", dep.local_name),
                        }
                    } else {
                        Because::Declaration {
                            dependent: dependent.id.clone(),
                            kind: dep.kind,
                            target_cfg: dep.target_cfg.clone(),
                        }
                    });
                }
                out.extend(enabling_features(dependent, |e| {
                    is_forward(e, &dep.local_name, feature)
                }));
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Because {
    /// Another feature (possibly of another crate) turns this one on.
    /// `dep:name` marks the activation of an optional dependency.
    Feature { package: PackageId, feature: String },
    /// A dependent's manifest asks for it (explicitly, or through default features).
    Declaration {
        dependent: PackageId,
        kind: DepKind,
        target_cfg: Option<String>,
    },
    /// The user asked for it on the command line / a workspace member's own feature set.
    Requested,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub package: PackageId,
    pub feature: String,
    pub because: Because,
}

/// From the queried feature (first) to the root cause (last).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    pub steps: Vec<Step>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("package `{0}` is not in the dependency graph")]
    UnknownPackage(String),
    #[error("`{name}` matches several packages: {}", candidates.join(", "))]
    AmbiguousPackage {
        name: String,
        candidates: Vec<String>,
    },
    #[error("`{package}` has no feature `{feature}`")]
    UnknownFeature { package: String, feature: String },
    #[error("feature `{feature}` is not enabled for `{package}`")]
    FeatureNotEnabled { package: String, feature: String },
    #[error("could not find what enables feature `{feature}` of `{package}`")]
    NoEnabler { package: String, feature: String },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Node {
    package: PackageId,
    feature: String,
}

/// Finds the shortest chain explaining why `feature` of `package` is enabled.
///
/// # Errors
/// Fails when the package is unknown, the feature is unknown or not enabled, or no cause can be found.
pub fn explain(graph: &FeatureGraph, package: &PackageId, feature: &str) -> Result<Chain, Error> {
    let target = graph
        .packages
        .get(package)
        .ok_or_else(|| Error::UnknownPackage(package.0.clone()))?;
    if !target.enabled.contains(feature) {
        let (package, feature) = (package.0.clone(), feature.to_owned());
        return Err(if target.feature_table.contains_key(&feature) {
            Error::FeatureNotEnabled { package, feature }
        } else {
            Error::UnknownFeature { package, feature }
        });
    }

    let start = Node {
        package: package.clone(),
        feature: feature.to_owned(),
    };
    // Each visited node maps to the node that led to it (None for the start).
    let mut parents: BTreeMap<Node, Option<Node>> = BTreeMap::new();
    parents.insert(start.clone(), None);
    let mut queue = VecDeque::from([start]);

    while let Some(node) = queue.pop_front() {
        let Some(pkg) = graph.packages.get(&node.package) else {
            continue;
        };
        let causes = graph.causes(pkg, &node.feature);

        let root_cause = causes
            .iter()
            .find(|c| matches!(c, Because::Declaration { .. }))
            .cloned()
            .or_else(|| (pkg.is_member && causes.is_empty()).then_some(Because::Requested));
        if let Some(because) = root_cause {
            return Ok(build_chain(&parents, node, because));
        }

        for cause in causes {
            if let Because::Feature { package, feature } = cause {
                let next = Node { package, feature };
                if let btree_map::Entry::Vacant(slot) = parents.entry(next.clone()) {
                    slot.insert(Some(node.clone()));
                    queue.push_back(next);
                }
            }
        }
    }

    Err(Error::NoEnabler {
        package: package.0.clone(),
        feature: feature.to_owned(),
    })
}

/// Walks `parents` from the root cause back to the queried feature, then orders the
/// steps from the queried feature outward.
fn build_chain(parents: &BTreeMap<Node, Option<Node>>, root: Node, because: Because) -> Chain {
    let mut steps = vec![Step {
        package: root.package.clone(),
        feature: root.feature.clone(),
        because,
    }];
    let mut current = root;
    while let Some(Some(prev)) = parents.get(&current) {
        steps.push(Step {
            package: prev.package.clone(),
            feature: prev.feature.clone(),
            because: Because::Feature {
                package: current.package.clone(),
                feature: current.feature.clone(),
            },
        });
        current = prev.clone();
    }
    steps.reverse();
    Chain { steps }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn id(s: &str) -> PackageId {
        PackageId(s.to_owned())
    }

    fn pkg(name: &str, is_member: bool) -> Package {
        Package {
            id: id(name),
            name: name.to_owned(),
            version: "0.1.0".to_owned(),
            is_member,
            feature_table: BTreeMap::new(),
            enabled: BTreeSet::new(),
            dependencies: Vec::new(),
        }
    }

    fn with_features(mut p: Package, table: &[(&str, &[&str])], enabled: &[&str]) -> Package {
        p.feature_table = table
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.iter().map(|s| (*s).to_owned()).collect()))
            .collect();
        p.enabled = enabled.iter().map(|s| (*s).to_owned()).collect();
        p
    }

    fn depends(mut p: Package, target: &str, features: &[&str], uses_default: bool) -> Package {
        p.dependencies.push(Dependency {
            target: id(target),
            local_name: target.to_owned(),
            features: features.iter().map(|s| (*s).to_owned()).collect(),
            uses_default,
            optional: false,
            kind: DepKind::Normal,
            target_cfg: None,
        });
        p
    }

    fn with_last_dep(mut p: Package, edit: impl FnOnce(&mut Dependency)) -> Package {
        edit(p.dependencies.last_mut().unwrap());
        p
    }

    fn step(package: &str, feature: &str, because: Because) -> Step {
        Step {
            package: id(package),
            feature: feature.to_owned(),
            because,
        }
    }

    fn declared_by(dependent: &str) -> Because {
        Because::Declaration {
            dependent: id(dependent),
            kind: DepKind::Normal,
            target_cfg: None,
        }
    }

    fn feature_of(package: &str, feature: &str) -> Because {
        Because::Feature {
            package: id(package),
            feature: feature.to_owned(),
        }
    }

    #[test]
    fn explicit_declaration_by_member() {
        let root = depends(pkg("app", true), "tokio", &["rt"], false);
        let tokio = with_features(pkg("tokio", false), &[("rt", &[])], &["rt"]);
        let graph = FeatureGraph::new(vec![root, tokio]);

        let chain = explain(&graph, &id("tokio"), "rt").unwrap();

        assert_eq!(chain.steps, vec![step("tokio", "rt", declared_by("app"))]);
    }

    #[test]
    fn default_feature_pulls_in_member_of_default_set() {
        let root = depends(pkg("app", true), "tokio", &[], true);
        let tokio = with_features(
            pkg("tokio", false),
            &[("default", &["std"]), ("std", &[])],
            &["default", "std"],
        );
        let graph = FeatureGraph::new(vec![root, tokio]);

        let chain = explain(&graph, &id("tokio"), "std").unwrap();

        assert_eq!(
            chain.steps,
            vec![
                step("tokio", "std", feature_of("tokio", "default")),
                step("tokio", "default", declared_by("app")),
            ]
        );
    }

    #[test]
    fn feature_enabled_through_umbrella_feature() {
        let root = depends(pkg("app", true), "tokio", &["full"], false);
        let tokio = with_features(
            pkg("tokio", false),
            &[("full", &["rt", "net"]), ("rt", &[]), ("net", &[])],
            &["full", "rt", "net"],
        );
        let graph = FeatureGraph::new(vec![root, tokio]);

        let chain = explain(&graph, &id("tokio"), "net").unwrap();

        assert_eq!(
            chain.steps,
            vec![
                step("tokio", "net", feature_of("tokio", "full")),
                step("tokio", "full", declared_by("app")),
            ]
        );
    }

    #[test]
    fn forwarded_by_dependent_feature_ending_at_requested_member_feature() {
        let root = with_features(
            depends(pkg("app", true), "tokio", &[], false),
            &[("fast", &["tokio/rt"])],
            &["fast"],
        );
        let tokio = with_features(pkg("tokio", false), &[("rt", &[])], &["rt"]);
        let graph = FeatureGraph::new(vec![root, tokio]);

        let chain = explain(&graph, &id("tokio"), "rt").unwrap();

        assert_eq!(
            chain.steps,
            vec![
                step("tokio", "rt", feature_of("app", "fast")),
                step("app", "fast", Because::Requested),
            ]
        );
    }

    #[test]
    fn optional_forwarding_syntax_is_recognised() {
        let root = with_features(
            depends(pkg("app", true), "tokio", &[], false),
            &[("fast", &["tokio?/rt"])],
            &["fast"],
        );
        let tokio = with_features(pkg("tokio", false), &[("rt", &[])], &["rt"]);
        let graph = FeatureGraph::new(vec![root, tokio]);

        let chain = explain(&graph, &id("tokio"), "rt").unwrap();

        assert_eq!(
            chain.steps.first().unwrap().because,
            feature_of("app", "fast")
        );
    }

    #[test]
    fn declaration_by_non_member_dependency_is_reported_as_root_cause() {
        let root = depends(pkg("app", true), "hyper", &[], false);
        let hyper = depends(pkg("hyper", false), "tokio", &["rt"], false);
        let tokio = with_features(pkg("tokio", false), &[("rt", &[])], &["rt"]);
        let graph = FeatureGraph::new(vec![root, hyper, tokio]);

        let chain = explain(&graph, &id("tokio"), "rt").unwrap();

        assert_eq!(chain.steps, vec![step("tokio", "rt", declared_by("hyper"))]);
    }

    #[test]
    fn shortest_chain_wins_when_several_causes_exist() {
        let root = depends(
            depends(pkg("app", true), "tokio", &["full"], false),
            "tokio",
            &["rt"],
            false,
        );
        let tokio = with_features(
            pkg("tokio", false),
            &[("full", &["rt"]), ("rt", &[])],
            &["full", "rt"],
        );
        let graph = FeatureGraph::new(vec![root, tokio]);

        let chain = explain(&graph, &id("tokio"), "rt").unwrap();

        assert_eq!(chain.steps.len(), 1);
    }

    #[test]
    fn disabled_feature_is_an_error() {
        let root = depends(pkg("app", true), "tokio", &[], false);
        let tokio = with_features(pkg("tokio", false), &[("rt", &[])], &[]);
        let graph = FeatureGraph::new(vec![root, tokio]);

        let err = explain(&graph, &id("tokio"), "rt").unwrap_err();

        assert_eq!(
            err,
            Error::FeatureNotEnabled {
                package: "tokio".to_owned(),
                feature: "rt".to_owned()
            }
        );
    }

    #[test]
    fn unknown_package_is_an_error() {
        let graph = FeatureGraph::new(vec![pkg("app", true)]);

        let err = explain(&graph, &id("nope"), "rt").unwrap_err();

        assert_eq!(err, Error::UnknownPackage("nope".to_owned()));
    }

    #[test]
    fn dependency_cycle_through_features_terminates() {
        let a = with_features(pkg("a", true), &[("x", &["y"]), ("y", &["x"])], &["x", "y"]);
        let graph = FeatureGraph::new(vec![a]);

        let err = explain(&graph, &id("a"), "x").unwrap_err();

        assert!(matches!(err, Error::NoEnabler { .. }));
    }

    #[test]
    fn resolve_finds_package_by_name_or_by_id() {
        let mut named = pkg("tokio@1.0.0", false);
        named.name = "tokio".to_owned();
        named.version = "1.0.0".to_owned();
        let graph = FeatureGraph::new(vec![named]);

        assert_eq!(graph.resolve("tokio").unwrap(), id("tokio@1.0.0"));
        assert_eq!(graph.resolve("tokio@1.0.0").unwrap(), id("tokio@1.0.0"));
    }

    #[test]
    fn resolve_rejects_ambiguous_name() {
        let mut v1 = pkg("syn@1.0.0", false);
        v1.name = "syn".to_owned();
        v1.version = "1.0.0".to_owned();
        let mut v2 = pkg("syn@2.0.0", false);
        v2.name = "syn".to_owned();
        v2.version = "2.0.0".to_owned();
        let graph = FeatureGraph::new(vec![v1, v2]);

        let err = graph.resolve("syn").unwrap_err();

        assert_eq!(
            err,
            Error::AmbiguousPackage {
                name: "syn".to_owned(),
                candidates: vec!["syn@1.0.0".to_owned(), "syn@2.0.0".to_owned()],
            }
        );
        assert_eq!(graph.resolve("syn@2.0.0").unwrap(), id("syn@2.0.0"));
    }

    #[test]
    fn resolve_unknown_name_is_an_error() {
        let graph = FeatureGraph::new(vec![]);

        assert_eq!(
            graph.resolve("x").unwrap_err(),
            Error::UnknownPackage("x".to_owned())
        );
    }

    #[test]
    fn resolve_by_name_and_version_when_sources_make_ids_differ() {
        let mut a = pkg("dup@0.1.0 (/a)", false);
        a.name = "dup".to_owned();
        let mut b = pkg("dup@0.1.0 (/b)", false);
        b.name = "dup".to_owned();
        let graph = FeatureGraph::new(vec![a, b]);

        let err = graph.resolve("dup@0.1.0").unwrap_err();

        assert!(matches!(err, Error::AmbiguousPackage { .. }));
        assert_eq!(
            graph.resolve("dup@0.1.0 (/b)").unwrap(),
            id("dup@0.1.0 (/b)")
        );
    }

    #[test]
    fn renamed_dependency_is_matched_through_its_local_name() {
        let root = with_features(
            with_last_dep(depends(pkg("app", true), "tokio", &[], false), |d| {
                d.local_name = "rt_lib".to_owned();
            }),
            &[("fast", &["rt_lib/rt"])],
            &["fast"],
        );
        let tokio = with_features(pkg("tokio", false), &[("rt", &[])], &["rt"]);
        let graph = FeatureGraph::new(vec![root, tokio]);

        let chain = explain(&graph, &id("tokio"), "rt").unwrap();

        assert_eq!(
            chain.steps.first().unwrap().because,
            feature_of("app", "fast")
        );
    }

    #[test]
    fn optional_dependency_declaration_is_traced_to_the_feature_that_activates_it() {
        let app = with_features(
            with_last_dep(depends(pkg("app", true), "dep", &["rt"], false), |d| {
                d.optional = true;
            }),
            &[("default", &["net"]), ("net", &["dep:dep"])],
            &["default", "net"],
        );
        let dep = with_features(pkg("dep", false), &[("rt", &[])], &["rt"]);
        let graph = FeatureGraph::new(vec![app, dep]);

        let chain = explain(&graph, &id("dep"), "rt").unwrap();

        assert_eq!(
            chain.steps,
            vec![
                step("dep", "rt", feature_of("app", "dep:dep")),
                step("app", "dep:dep", feature_of("app", "net")),
                step("app", "net", feature_of("app", "default")),
                step("app", "default", Because::Requested),
            ]
        );
    }

    #[test]
    fn dep_slash_feature_activates_the_implicit_feature_of_an_optional_dependency() {
        let app = with_features(
            pkg("app", true),
            &[("fast", &["dep/rt"]), ("dep", &["dep:dep"])],
            &["fast", "dep"],
        );
        let graph = FeatureGraph::new(vec![app]);

        let chain = explain(&graph, &id("app"), "dep").unwrap();

        assert_eq!(
            chain.steps.first().unwrap().because,
            feature_of("app", "fast")
        );
    }

    #[test]
    fn declaration_reports_dependency_kind_and_target() {
        let root = with_last_dep(depends(pkg("app", true), "dep", &["rt"], false), |d| {
            d.kind = DepKind::Dev;
            d.target_cfg = Some("cfg(windows)".to_owned());
        });
        let dep = with_features(pkg("dep", false), &[("rt", &[])], &["rt"]);
        let graph = FeatureGraph::new(vec![root, dep]);

        let chain = explain(&graph, &id("dep"), "rt").unwrap();

        assert_eq!(
            chain.steps.first().unwrap().because,
            Because::Declaration {
                dependent: id("app"),
                kind: DepKind::Dev,
                target_cfg: Some("cfg(windows)".to_owned()),
            }
        );
    }

    #[test]
    fn a_feature_the_crate_does_not_define_is_reported_as_unknown() {
        let dep = with_features(pkg("dep", false), &[("rt", &[])], &[]);
        let graph = FeatureGraph::new(vec![pkg("app", true), dep]);

        let err = explain(&graph, &id("dep"), "nope").unwrap_err();

        assert_eq!(
            err,
            Error::UnknownFeature {
                package: "dep".to_owned(),
                feature: "nope".to_owned()
            }
        );
    }
}
