//! Features that another member of the workspace also switches on.
//!
//! A build of one package (`-p app`) never sees the other members, so removing a feature
//! from `app` can look like it works while a build of the whole workspace unifies the
//! features and keeps it. `cargo tree --workspace --invert` is cargo's own answer to who
//! enables what; this only reads it.

use crate::cargo_args::{BuildSelection, CargoError};
use crate::cargo_tree::{self, TreeOptions};
use crate::tree::{self, EnablerGraph, Node, NodeKind};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Cargo(#[from] CargoError),
    #[error(transparent)]
    Tree(#[from] tree::ParseError),
}

/// A candidate that another package of the workspace also switches on. Editing this
/// package's manifest turns it off for this package's own build only: a build of the whole
/// workspace unifies the features and keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptOn {
    pub feature: String,
    /// What enables it from outside this package, e.g. `consumer feature "fast"`.
    pub by: Vec<String>,
}

fn describe(node: &Node) -> String {
    match &node.kind {
        NodeKind::Package => node.package_name.clone(),
        NodeKind::Feature { name } => format!("{} feature \"{name}\"", node.package_name),
    }
}

/// The `features` of `krate` that packages other than `krate` enable, read from the
/// workspace-wide `cargo tree --invert` graph (cargo's own resolution; nothing is
/// re-derived). A feature that the graph does not list is left out.
#[must_use]
pub fn kept_on<'a>(
    graph: &EnablerGraph,
    krate: &str,
    features: impl IntoIterator<Item = &'a str>,
) -> Vec<KeptOn> {
    features
        .into_iter()
        .filter_map(|feature| {
            let found = tree::enablers(graph, krate, feature).ok()?;
            let by: Vec<String> = found
                .nodes
                .iter()
                .filter(|node| node.package_name != krate)
                .map(describe)
                .collect();
            (!by.is_empty()).then(|| KeptOn {
                feature: feature.to_owned(),
                by,
            })
        })
        .collect()
}

/// [`kept_on`] for `package` in the workspace `build` selects: one `cargo tree --workspace`.
///
/// # Errors
/// Fails when cargo cannot be run or its output is unreadable.
pub fn find<'a>(
    package: &str,
    build: &BuildSelection,
    features: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<KeptOn>, Error> {
    let options = TreeOptions {
        build: build.clone(),
        with_dev: false,
    };
    let graph = tree::parse(&cargo_tree::run_workspace(package, &options)?)?;
    Ok(kept_on(&graph, package, features))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    /// `cargo tree --workspace -e features --invert app` where `consumer` also switches
    /// `extra` on through its own feature `fast`.
    const WORKSPACE_TREE: &str = "0app v0.1.0 (/p/app)\n\
        1consumer v0.1.0 (/p/consumer)\n\
        2consumer feature \"fast\"\n\
        1app feature \"default\" (command-line)\n\
        1app feature \"extra\"\n\
        2app feature \"default\" (command-line)\n\
        2consumer feature \"fast\" (*)\n\
        1app feature \"std\"\n\
        2app feature \"default\" (command-line)\n";

    #[test]
    fn a_feature_another_package_also_enables_is_named_with_its_enabler() {
        let graph = tree::parse(WORKSPACE_TREE).unwrap();

        let kept = kept_on(&graph, "app", ["extra", "std"]);

        assert_eq!(
            kept,
            vec![KeptOn {
                feature: "extra".to_owned(),
                by: vec!["consumer feature \"fast\"".to_owned()],
            }]
        );
    }

    #[test]
    fn a_package_that_declares_the_feature_on_its_dependency_is_named_by_its_package() {
        let graph = tree::parse(
            "0app v0.1.0 (/p/app)\n\
             1app feature \"extra\"\n\
             2consumer v0.1.0 (/p/consumer)\n\
             3consumer feature \"default\" (command-line)\n",
        )
        .unwrap();

        let kept = kept_on(&graph, "app", ["extra"]);

        assert_eq!(
            kept.first().map(|k| k.by.clone()),
            Some(vec!["consumer".to_owned()])
        );
    }

    #[test]
    fn a_feature_missing_from_the_workspace_tree_is_not_reported() {
        let graph =
            tree::parse("0app v0.1.0 (/p/app)\n1app feature \"std\" (command-line)\n").unwrap();

        assert_eq!(kept_on(&graph, "app", ["extra"]), Vec::new());
    }
}
