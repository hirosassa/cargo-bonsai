//! Parses forward `cargo tree --prefix depth` output into a package dependency graph.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::tree_lines::{ParseError, split_lines};

/// A resolved package: crate name, version and (for non-registry sources) where it lives.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Package {
    pub name: String,
    pub version: String,
    text: String,
}

impl Package {
    /// `name vVERSION [(source)]`, with cargo's `(proc-macro)` note dropped.
    fn parse(line_text: &str) -> Option<Self> {
        let text = line_text.replace(" (proc-macro)", "");
        let mut words = text.split_whitespace();
        let name = words.next()?.to_owned();
        let version = words.next()?.strip_prefix('v')?.to_owned();
        Some(Self {
            name,
            version,
            text,
        })
    }
}

impl fmt::Display for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

#[derive(Debug, Default)]
pub struct DepGraph {
    roots: Vec<Package>,
    children: BTreeMap<Package, Vec<Package>>,
}

impl DepGraph {
    /// Depth-0 packages: the workspace members that were queried.
    #[must_use]
    pub fn roots(&self) -> &[Package] {
        &self.roots
    }

    /// Every package in the graph, each once.
    #[must_use]
    pub fn packages(&self) -> BTreeSet<&Package> {
        self.roots
            .iter()
            .chain(self.children.values().flatten())
            .collect()
    }

    /// Direct dependencies of `package`.
    #[must_use]
    pub fn children(&self, package: &Package) -> &[Package] {
        self.children.get(package).map_or(&[], Vec::as_slice)
    }
}

/// Parses `--prefix depth` output.
///
/// # Errors
/// Fails when a line does not have the expected shape, or a `(*)` reference points at a
/// package that was never expanded.
pub fn parse(text: &str) -> Result<DepGraph, ParseError> {
    let mut graph = DepGraph::default();
    let mut expanded: BTreeSet<Package> = BTreeSet::new();
    // Ancestors of the current line, indexed by depth.
    let mut stack: Vec<Package> = Vec::new();

    for line in split_lines(text)? {
        stack.truncate(line.depth);
        let package =
            Package::parse(line.text).ok_or_else(|| ParseError::BadLine(line.raw.to_owned()))?;

        if let Some(parent) = stack.last() {
            let siblings = graph.children.entry(parent.clone()).or_default();
            if !siblings.contains(&package) {
                siblings.push(package.clone());
            }
        } else if !graph.roots.contains(&package) {
            graph.roots.push(package.clone());
        }

        if line.reference {
            if !expanded.contains(&package) {
                return Err(ParseError::UnresolvedReference(package.to_string()));
            }
        } else {
            expanded.insert(package.clone());
        }
        stack.push(package);
    }
    Ok(graph)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn names(packages: &[Package]) -> Vec<String> {
        packages.iter().map(ToString::to_string).collect()
    }

    fn package<'a>(graph: &'a DepGraph, parent: &Package, name: &str) -> &'a Package {
        graph
            .children(parent)
            .iter()
            .find(|p| p.name == name)
            .unwrap()
    }

    #[test]
    fn nests_dependencies_by_depth() {
        let graph = parse("0app v0.1.0 (/p/app)\n1dep v0.2.0 (/p/dep)\n2leaf v1.0.0\n").unwrap();

        let app = graph.roots().first().unwrap();
        assert_eq!(app.name, "app");
        assert_eq!(names(graph.children(app)), ["dep v0.2.0 (/p/dep)"]);
        let dep = package(&graph, app, "dep");
        assert_eq!(dep.version, "0.2.0");
        assert_eq!(names(graph.children(dep)), ["leaf v1.0.0"]);
        assert_eq!(
            names(graph.children(package(&graph, dep, "leaf"))),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_star_reference_reuses_the_expanded_children() {
        let graph =
            parse("0app v0.1.0\n1a v1.0.0\n2c v1.0.0\n3d v1.0.0\n1b v1.0.0\n2c v1.0.0 (*)\n")
                .unwrap();

        let app = graph.roots().first().unwrap();
        let b = package(&graph, app, "b");
        let c = package(&graph, b, "c");
        assert_eq!(names(graph.children(c)), ["d v1.0.0"]);
    }

    #[test]
    fn proc_macro_note_is_not_part_of_the_package() {
        let graph = parse("0app v0.1.0\n1derive v1.0.0 (proc-macro)\n").unwrap();

        let app = graph.roots().first().unwrap();
        let derive = package(&graph, app, "derive");
        assert_eq!(derive.version, "1.0.0");
        assert_eq!(derive.to_string(), "derive v1.0.0");
    }

    #[test]
    fn workspace_output_has_several_roots() {
        let graph = parse("0a v0.1.0\n1x v1.0.0\n0b v0.1.0\n1x v1.0.0\n").unwrap();

        assert_eq!(names(graph.roots()), ["a v0.1.0", "b v0.1.0"]);
    }

    #[test]
    fn two_versions_of_a_crate_are_different_packages() {
        let graph = parse("0app v0.1.0\n1x v1.0.0\n1x v2.0.0\n").unwrap();

        let app = graph.roots().first().unwrap();
        assert_eq!(names(graph.children(app)), ["x v1.0.0", "x v2.0.0"]);
    }

    #[test]
    fn a_reference_to_an_unexpanded_package_is_an_error() {
        let err = parse("0app v0.1.0\n1a v1.0.0 (*)\n").unwrap_err();

        assert_eq!(err, ParseError::UnresolvedReference("a v1.0.0".to_owned()));
    }

    #[test]
    fn a_line_without_a_version_is_an_error() {
        assert!(matches!(
            parse("0app\n").unwrap_err(),
            ParseError::BadLine(_)
        ));
    }
}
