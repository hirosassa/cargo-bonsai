//! Parses `cargo tree -e features --invert --prefix depth` output into a graph of
//! "what enables what", and finds the shortest chain from a feature to its root cause.
//!
//! In the inverted tree, the children of a line are the things that enable it.

use std::collections::{BTreeMap, BTreeSet, VecDeque, btree_map};
use std::fmt;

use crate::tree_lines::{Line, split_lines};

pub use crate::tree_lines::ParseError;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeId(String);

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    Package,
    Feature { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: NodeId,
    pub kind: NodeKind,
    /// Crate name of the package (or of the package owning the feature).
    pub package_name: String,
    /// Marked `(command-line)`: requested by the user's invocation.
    pub requested: bool,
    /// The package line this node belongs to (itself for a package; for a feature, the
    /// package it was resolved to, or just the crate name when that is unknown).
    owner: NodeId,
}

#[derive(Debug, Default)]
pub struct EnablerGraph {
    nodes: BTreeMap<NodeId, Node>,
    enablers: BTreeMap<NodeId, Vec<NodeId>>,
    /// Depth-0 lines (merged when identical): the packages that were queried.
    tops: Vec<NodeId>,
}

/// `(crate, feature)` for a feature line.
fn feature_of<'a>(line: &Line<'a>) -> Option<(&'a str, &'a str)> {
    let (package_name, tail) = line.text.split_once(" feature \"")?;
    Some((package_name, tail.strip_suffix('"')?))
}

/// Parses `--prefix depth` output.
///
/// # Errors
/// Fails when a line does not have the expected shape, or the output is self-contradictory.
pub fn parse(text: &str) -> Result<EnablerGraph, ParseError> {
    let lines = split_lines(text)?;

    // Cargo prints no version on feature lines, so first learn which packages exist.
    let mut packages_by_name: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for line in lines.iter().filter(|l| feature_of(l).is_none()) {
        if let Some(name) = line.text.split_whitespace().next() {
            packages_by_name.entry(name).or_default().insert(line.text);
        }
    }

    let mut graph = EnablerGraph::default();
    let mut defined: BTreeSet<NodeId> = BTreeSet::new();
    let mut referenced: BTreeSet<NodeId> = BTreeSet::new();
    // Ids of the current ancestors, indexed by depth.
    let mut stack: Vec<NodeId> = Vec::new();

    for line in &lines {
        stack.truncate(line.depth);

        let node = node_for(line, &graph, &stack, &packages_by_name)?;

        let id = node.id.clone();
        match stack.last() {
            // A feature named like its optional dependency (`tok = ["dep:tok", "tok/rt"]`) makes
            // cargo print a real edge from the feature to itself; it
            // adds nothing to a chain. With several versions of the crate the same text could
            // be two different features, so that case cannot be told apart.
            Some(parent) if *parent == id => {
                let several_versions = packages_by_name
                    .get(node.package_name.as_str())
                    .is_some_and(|versions| versions.len() > 1);
                if several_versions || matches!(node.kind, NodeKind::Package) {
                    return Err(ParseError::SelfReference(id.to_string()));
                }
            }
            Some(parent) => {
                let children = graph.enablers.entry(parent.clone()).or_default();
                if !children.contains(&id) {
                    children.push(id.clone());
                }
            }
            None if !graph.tops.contains(&id) => graph.tops.push(id.clone()),
            None => {}
        }
        if line.reference {
            referenced.insert(id.clone());
        } else {
            defined.insert(id.clone());
        }
        graph.nodes.entry(id.clone()).or_insert(node);
        stack.push(id);
    }

    match referenced.difference(&defined).next() {
        Some(missing) => Err(ParseError::UnresolvedReference(missing.to_string())),
        None => Ok(graph),
    }
}

/// Builds the node a line stands for.
fn node_for(
    line: &Line<'_>,
    graph: &EnablerGraph,
    stack: &[NodeId],
    packages_by_name: &BTreeMap<&str, BTreeSet<&str>>,
) -> Result<Node, ParseError> {
    if let Some((package_name, name)) = feature_of(line) {
        let owner = graph
            .nearest_owner(package_name, stack)
            .or_else(|| unique_package(packages_by_name, package_name))
            .unwrap_or_else(|| NodeId(package_name.to_owned()));
        return Ok(Node {
            id: NodeId(format!("{owner} feature \"{name}\"")),
            kind: NodeKind::Feature {
                name: name.to_owned(),
            },
            package_name: package_name.to_owned(),
            requested: line.requested,
            owner,
        });
    }
    let id = NodeId(line.text.to_owned());
    let package_name = line
        .text
        .split_whitespace()
        .next()
        .ok_or_else(|| ParseError::BadLine(line.raw.to_owned()))?;
    Ok(Node {
        kind: NodeKind::Package,
        package_name: package_name.to_owned(),
        requested: line.requested,
        owner: id.clone(),
        id,
    })
}

/// The only package line of crate `name` in the whole output, if there is exactly one.
fn unique_package(packages_by_name: &BTreeMap<&str, BTreeSet<&str>>, name: &str) -> Option<NodeId> {
    let mut candidates = packages_by_name.get(name)?.iter();
    match (candidates.next(), candidates.next()) {
        (Some(only), None) => Some(NodeId((*only).to_owned())),
        _ => None,
    }
}

impl EnablerGraph {
    /// Owner of the nearest ancestor that belongs to crate `name`.
    fn nearest_owner(&self, name: &str, ancestors: &[NodeId]) -> Option<NodeId> {
        ancestors
            .iter()
            .rev()
            .filter_map(|id| self.nodes.get(id))
            .find(|n| n.package_name == name)
            .map(|n| n.owner.clone())
    }

    /// Queried packages matching `crate` or `crate@version` (the version may be partial,
    /// as in cargo: `0.3` matches `0.3.5` but not `0.30.1`).
    fn tops_matching(&self, query: &str) -> Vec<&Node> {
        let (name, version) = query
            .split_once('@')
            .map_or((query, None), |(n, v)| (n, Some(v)));
        self.tops
            .iter()
            .filter_map(|id| self.nodes.get(id))
            .filter(|n| n.package_name == name)
            .filter(|n| version.is_none_or(|v| version_matches(&n.id.0, v)))
            .collect()
    }

    fn enablers_of(&self, id: &NodeId) -> &[NodeId] {
        self.enablers.get(id).map_or(&[], Vec::as_slice)
    }
}

/// Whether the `v<version>` token of a package line matches `wanted` on a component boundary.
fn version_matches(package_line: &str, wanted: &str) -> bool {
    package_line
        .split_whitespace()
        .nth(1)
        .and_then(|token| token.strip_prefix('v'))
        .is_some_and(|actual| version_has_prefix(actual, wanted))
}

/// Whether `actual` starts with `wanted` on a component boundary, as in cargo: `0.3` matches
/// `0.3.5` and `0.3.5-rc.1` but not `0.30.1`.
pub(crate) fn version_has_prefix(actual: &str, wanted: &str) -> bool {
    actual
        .strip_prefix(wanted)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-', '+']))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// From the queried feature (first) to the root cause (last).
    pub nodes: Vec<Node>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("package `{0}` is not in the `cargo tree` output")]
    UnknownPackage(String),
    #[error("`{0}` matches several packages in the `cargo tree` output")]
    AmbiguousPackage(String),
    #[error("could not find a root cause for feature `{feature}` of `{package}`")]
    NoRootCause { package: String, feature: String },
    #[error("feature `{feature}` of `{package}` is not enabled (or does not exist)")]
    FeatureNotEnabled { package: String, feature: String },
    #[error("inconsistent `cargo tree` output: node `{0}` is referenced but never defined")]
    UndefinedNode(String),
}

/// The node of `feature` under the single queried package matching `package`.
fn feature_node<'g>(
    graph: &'g EnablerGraph,
    package: &str,
    feature: &str,
) -> Result<&'g NodeId, Error> {
    let top = match graph.tops_matching(package).as_slice() {
        [only] => only.id.clone(),
        [] => return Err(Error::UnknownPackage(package.to_owned())),
        _ => return Err(Error::AmbiguousPackage(package.to_owned())),
    };
    graph
        .enablers_of(&top)
        .iter()
        .find(|id| {
            graph
                .nodes
                .get(*id)
                .is_some_and(|n| matches!(&n.kind, NodeKind::Feature { name } if name == feature))
        })
        .ok_or_else(|| Error::FeatureNotEnabled {
            package: package.to_owned(),
            feature: feature.to_owned(),
        })
}

/// What switches a feature on, one step up: no search for a root cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enablers {
    /// The feature itself was asked for on the command line (`default` counts).
    pub requested: bool,
    /// The features and packages that enable it directly.
    pub nodes: Vec<Node>,
}

/// The direct enablers of `feature` of `package`.
///
/// # Errors
/// Fails when the package or feature is not in the graph, or the package is ambiguous.
pub fn enablers(graph: &EnablerGraph, package: &str, feature: &str) -> Result<Enablers, Error> {
    let id = feature_node(graph, package, feature)?;
    let node = graph
        .nodes
        .get(id)
        .ok_or_else(|| Error::UndefinedNode(id.to_string()))?;
    let nodes = graph
        .enablers_of(id)
        .iter()
        .map(|up| {
            graph
                .nodes
                .get(up)
                .cloned()
                .ok_or_else(|| Error::UndefinedNode(up.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Enablers {
        requested: node.requested,
        nodes,
    })
}

/// Finds the shortest chain explaining why `feature` of `package` is enabled.
/// `package` is a crate name, optionally `name@version`.
///
/// # Errors
/// Fails when the package or feature is not in the graph, the package is ambiguous, or no
/// root cause can be reached.
pub fn explain(graph: &EnablerGraph, package: &str, feature: &str) -> Result<Chain, Error> {
    let start = feature_node(graph, package, feature)?;

    // Breadth-first up the enabler edges. The root cause is a node the user asked for on
    // the command line, or one that nothing enables.
    let is_root = |id: &NodeId| {
        graph.enablers_of(id).is_empty() || graph.nodes.get(id).is_some_and(|n| n.requested)
    };
    let mut parents: BTreeMap<&NodeId, Option<&NodeId>> = BTreeMap::new();
    parents.insert(start, None);
    let mut queue = VecDeque::from([start]);
    let mut root = None;
    while let Some(id) = queue.pop_front() {
        if is_root(id) {
            root = Some(id);
            break;
        }
        for next in graph.enablers_of(id) {
            if let btree_map::Entry::Vacant(slot) = parents.entry(next) {
                slot.insert(Some(id));
                queue.push_back(next);
            }
        }
    }
    let root = root.ok_or_else(|| Error::NoRootCause {
        package: package.to_owned(),
        feature: feature.to_owned(),
    })?;

    let mut path = vec![root];
    let mut current = root;
    while let Some(Some(prev)) = parents.get(current) {
        path.push(prev);
        current = prev;
    }
    path.reverse();
    let nodes = path
        .into_iter()
        .map(|id| {
            graph
                .nodes
                .get(id)
                .cloned()
                .ok_or_else(|| Error::UndefinedNode(id.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Chain { nodes })
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn labels(chain: &Chain) -> Vec<String> {
        chain.nodes.iter().map(|n| n.id.to_string()).collect()
    }

    #[test]
    fn enablers_are_the_direct_ones_and_flag_a_command_line_feature() {
        let graph = parse(
            "0app v0.1.0 (/p/app)\n\
             1app feature \"dep\"\n\
             2app feature \"extra\"\n\
             3app feature \"default\" (command-line)\n\
             1app feature \"std\" (command-line)\n",
        )
        .unwrap();

        let dep = enablers(&graph, "app", "dep").unwrap();
        let std = enablers(&graph, "app", "std").unwrap();

        assert!(!dep.requested);
        assert_eq!(
            dep.nodes
                .iter()
                .map(|n| n.id.to_string())
                .collect::<Vec<_>>(),
            vec!["app v0.1.0 (/p/app) feature \"extra\""]
        );
        assert!(std.requested);
        assert_eq!(std.nodes, Vec::new());
    }

    #[test]
    fn enablers_of_a_feature_that_is_not_enabled_is_an_error() {
        let graph = parse("0app v0.1.0 (/p/app)\n1app feature \"a\" (command-line)\n").unwrap();

        assert_eq!(
            enablers(&graph, "app", "b"),
            Err(Error::FeatureNotEnabled {
                package: "app".to_owned(),
                feature: "b".to_owned()
            })
        );
    }

    #[test]
    fn follows_enablers_up_to_the_command_line_root() {
        let graph = parse(
            "0tokio v1.55.0\n\
             1tokio feature \"rt\"\n\
             2tokio feature \"full\"\n\
             3app v0.1.0 (/p/app)\n\
             4app feature \"default\" (command-line)\n",
        )
        .unwrap();

        let chain = explain(&graph, "tokio", "rt").unwrap();

        assert_eq!(
            labels(&chain),
            vec![
                "tokio v1.55.0 feature \"rt\"",
                "tokio v1.55.0 feature \"full\"",
                "app v0.1.0 (/p/app)",
                "app v0.1.0 (/p/app) feature \"default\"",
            ]
        );
        assert!(chain.nodes.last().unwrap().requested);
    }

    #[test]
    fn deduplicated_lines_refer_to_the_subtree_expanded_elsewhere() {
        let graph = parse(
            "0tokio v1.55.0\n\
             1tokio feature \"bytes\"\n\
             2tokio feature \"io-util\"\n\
             3tokio feature \"full\"\n\
             4app v0.1.0 (/p/app)\n\
             5app feature \"default\" (command-line)\n\
             1tokio feature \"default\"\n\
             2app v0.1.0 (/p/app) (*)\n",
        )
        .unwrap();

        let chain = explain(&graph, "tokio", "default").unwrap();

        assert_eq!(
            labels(&chain),
            vec![
                "tokio v1.55.0 feature \"default\"",
                "app v0.1.0 (/p/app)",
                "app v0.1.0 (/p/app) feature \"default\"",
            ]
        );
    }

    #[test]
    fn the_shortest_chain_wins() {
        let graph = parse(
            "0dep v1.0.0\n\
             1dep feature \"rt\"\n\
             2dep feature \"full\"\n\
             3dep feature \"all\"\n\
             4app v0.1.0 (/p/app)\n\
             2app v0.1.0 (/p/app) (*)\n",
        )
        .unwrap();

        let chain = explain(&graph, "dep", "rt").unwrap();

        assert_eq!(chain.nodes.len(), 2);
    }

    #[test]
    fn a_feature_belongs_to_the_nearest_package_with_the_same_name() {
        let graph = parse(
            "0syn v1.0.0\n\
             1syn feature \"full\"\n\
             2mid v0.1.0\n\
             3mid feature \"x\"\n\
             4syn v2.0.0\n\
             5syn feature \"default\"\n",
        )
        .unwrap();

        let chain = explain(&graph, "syn@1.0.0", "full").unwrap();

        assert_eq!(
            labels(&chain),
            vec![
                "syn v1.0.0 feature \"full\"",
                "mid v0.1.0",
                "mid v0.1.0 feature \"x\"",
                "syn v2.0.0",
                "syn v2.0.0 feature \"default\"",
            ]
        );
    }

    #[test]
    fn a_forwarding_feature_resolves_to_the_package_seen_elsewhere() {
        // Real `cargo tree` output: `app feature "fast"` (which forwards `dep/rt`) has no
        // `app` package line among its ancestors.
        let graph = parse(
            "0dep v0.1.0 (/s/dep)\n\
             1dep feature \"default\"\n\
             2app v0.1.0 (/s/app)\n\
             3app feature \"default\" (command-line)\n\
             3app feature \"fast\" (command-line)\n\
             1dep feature \"rt\"\n\
             2app feature \"fast\" (command-line)\n",
        )
        .unwrap();

        let chain = explain(&graph, "dep", "rt").unwrap();

        assert_eq!(
            labels(&chain),
            vec![
                "dep v0.1.0 (/s/dep) feature \"rt\"",
                "app v0.1.0 (/s/app) feature \"fast\"",
            ]
        );
        assert!(chain.nodes.last().unwrap().requested);
    }

    #[test]
    fn a_feature_of_a_package_never_listed_keeps_a_name_only_identity() {
        let graph =
            parse("0dep v1.0.0\n1dep feature \"rt\"\n2app feature \"fast\" (command-line)\n")
                .unwrap();

        let chain = explain(&graph, "dep", "rt").unwrap();

        assert_eq!(labels(&chain).last().unwrap(), "app feature \"fast\"");
    }

    #[test]
    fn feature_line_before_its_package_line_still_joins_the_same_node() {
        // cargo prints `app feature "b"` before the first `app v0.1.0` line.
        let graph = parse(
            "0dep v0.1.0 (/d)\n\
             1dep feature \"aa\"\n\
             2app feature \"b\"\n\
             3app feature \"c\"\n\
             4app feature \"default\" (command-line)\n\
             1dep feature \"zz\"\n\
             2app v0.1.0 (/a)\n\
             3app feature \"b\" (*)\n",
        )
        .unwrap();

        let chain = explain(&graph, "dep", "zz").unwrap();

        assert_eq!(
            labels(&chain),
            vec![
                "dep v0.1.0 (/d) feature \"zz\"",
                "app v0.1.0 (/a)",
                "app v0.1.0 (/a) feature \"b\"",
                "app v0.1.0 (/a) feature \"c\"",
                "app v0.1.0 (/a) feature \"default\"",
            ]
        );
        assert!(chain.nodes.last().unwrap().requested);
    }

    #[test]
    fn a_feature_enabling_itself_is_ignored_when_the_crate_has_one_version() {
        // Verbatim `cargo tree` output for hy's `tok = ["dep:tok", "tok/rt"]`.
        let graph = parse(
            "0tok v0.1.0 (/t)\n\
             1tok feature \"default\"\n\
             2hy v0.1.0 (/h)\n\
             3hy feature \"default\"\n\
             4app v0.1.0 (/a)\n\
             5app feature \"default\" (command-line)\n\
             3hy feature \"tok\"\n\
             4app v0.1.0 (/a) (*)\n\
             4hy feature \"tok\" (*)\n\
             1tok feature \"rt\"\n\
             2hy feature \"tok\" (*)\n",
        )
        .unwrap();

        let chain = explain(&graph, "tok", "rt").unwrap();

        assert_eq!(
            labels(&chain),
            vec![
                "tok v0.1.0 (/t) feature \"rt\"",
                "hy v0.1.0 (/h) feature \"tok\"",
                "app v0.1.0 (/a)",
                "app v0.1.0 (/a) feature \"default\"",
            ]
        );
    }

    #[test]
    fn a_feature_enabling_itself_across_versions_is_rejected() {
        // semver trick: dep 0.3's `std` forwards to dep 0.4's `std`, printed with the same text.
        let err = parse(
            "0dep v0.4.0 (/d4)\n1dep feature \"std\"\n2dep feature \"std\" (*)\n\
             0dep v0.3.0 (/d3)\n",
        )
        .unwrap_err();

        assert!(matches!(err, ParseError::SelfReference(_)));
    }

    #[test]
    fn a_package_depending_on_itself_is_rejected() {
        let err = parse("0a v0.1.0 (/a)\n1a v0.1.0 (/a) (*)\n").unwrap_err();

        assert!(matches!(err, ParseError::SelfReference(_)));
    }

    #[test]
    fn a_reference_to_an_undefined_node_is_rejected() {
        let err = parse("0dep v1.0.0\n1dep feature \"rt\"\n2app v0.1.0 (/a) (*)\n").unwrap_err();

        assert!(matches!(err, ParseError::UnresolvedReference(_)));
    }

    #[test]
    fn identical_trees_for_host_and_target_builds_are_merged() {
        let graph = parse(
            "0dep v0.1.0 (/dep)\n\
             1dep feature \"a\"\n\
             2app v0.1.0 (/app)\n\
             3app feature \"default\" (command-line)\n\
             \n\
             0dep v0.1.0 (/dep)\n\
             1dep feature \"b\"\n\
             2app v0.1.0 (/app) (*)\n",
        )
        .unwrap();

        assert!(explain(&graph, "dep", "a").is_ok());
        assert!(explain(&graph, "dep@0.1.0", "b").is_ok());
    }

    #[test]
    fn a_partial_version_selects_by_prefix_on_a_component_boundary() {
        let graph =
            parse("0dep v0.3.5\n1dep feature \"rt\"\n0dep v0.30.1\n1dep feature \"rt\"\n").unwrap();

        assert!(explain(&graph, "dep@0.3", "rt").is_ok());
        assert!(explain(&graph, "dep@0.3.5", "rt").is_ok());
        assert_eq!(
            explain(&graph, "dep@0.4", "rt").unwrap_err(),
            Error::UnknownPackage("dep@0.4".to_owned())
        );
    }

    #[test]
    fn the_chain_stops_at_the_command_line_request() {
        let graph = parse(
            "0dep v1.0.0\n\
             1dep feature \"rt\"\n\
             2lib feature \"default\" (command-line)\n\
             3app v0.1.0 (/a)\n",
        )
        .unwrap();

        let chain = explain(&graph, "dep", "rt").unwrap();

        assert_eq!(chain.nodes.len(), 2);
        assert!(chain.nodes.last().unwrap().requested);
    }

    #[test]
    fn a_cycle_without_a_root_cause_is_an_error() {
        let graph = parse(
            "0a v1.0.0\n\
             1a feature \"x\"\n\
             2a feature \"y\"\n\
             3a feature \"x\" (*)\n",
        )
        .unwrap();

        assert_eq!(
            explain(&graph, "a", "x").unwrap_err(),
            Error::NoRootCause {
                package: "a".to_owned(),
                feature: "x".to_owned()
            }
        );
    }

    #[test]
    fn proc_macro_annotation_does_not_change_identity() {
        let graph = parse(
            "0dep v1.0.0\n\
             1dep feature \"rt\"\n\
             2derive v0.1.0 (proc-macro)\n",
        )
        .unwrap();

        let chain = explain(&graph, "dep", "rt").unwrap();

        assert_eq!(labels(&chain).last().unwrap(), "derive v0.1.0 (proc-macro)");
    }

    #[test]
    fn unknown_feature_and_package_are_errors() {
        let graph = parse("0dep v1.0.0\n1dep feature \"rt\"\n").unwrap();

        assert_eq!(
            explain(&graph, "dep", "nope").unwrap_err(),
            Error::FeatureNotEnabled {
                package: "dep".to_owned(),
                feature: "nope".to_owned()
            }
        );
        assert_eq!(
            explain(&graph, "other", "rt").unwrap_err(),
            Error::UnknownPackage("other".to_owned())
        );
    }

    #[test]
    fn several_versions_of_the_queried_crate_are_ambiguous() {
        let graph =
            parse("0syn v1.0.0\n1syn feature \"full\"\n0syn v2.0.0\n1syn feature \"full\"\n")
                .unwrap();

        assert_eq!(
            explain(&graph, "syn", "full").unwrap_err(),
            Error::AmbiguousPackage("syn".to_owned())
        );
        assert!(explain(&graph, "syn@2.0.0", "full").is_ok());
    }

    #[test]
    fn malformed_input_is_rejected() {
        assert!(matches!(
            parse("no depth prefix\n"),
            Err(ParseError::BadLine(_))
        ));
        assert!(matches!(
            parse("0a v1\n2a feature \"x\"\n"),
            Err(ParseError::BadLine(_))
        ));
    }
}
