//! Reads a package's own `[features]` table from `cargo metadata`.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::cargo_args::{BuildSelection, CargoError, cargo, run_command};
use crate::kinds::{HostEdge, HostGraph, HostSides, host_sides};

/// Feature name -> what enabling it enables, as written in `Cargo.toml` (implicit features
/// of optional dependencies included).
pub type FeatureMap = BTreeMap<String, Vec<String>>;

#[derive(Debug, PartialEq, Eq)]
pub struct OwnFeatures {
    pub package: String,
    pub features: FeatureMap,
    /// Where the package's `Cargo.toml` is.
    pub manifest_path: String,
    /// The directory of the workspace the package belongs to.
    pub workspace_root: String,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Cargo(#[from] CargoError),
    #[error("unreadable `cargo metadata` output: {0}")]
    Json(#[from] serde_json::Error),
    #[error("package `{0}` is not a member of this workspace")]
    UnknownPackage(String),
    #[error("several packages are in this workspace ({0}); choose one with -p")]
    SeveralPackages(String),
    #[error("`cargo metadata` listed no package")]
    NoPackage,
    #[error("`cargo metadata` gave no dependency resolution")]
    NoResolve,
    #[error("dependency features: {0}")]
    DependencyFeatures(String),
}

#[derive(Deserialize)]
struct Package {
    name: String,
    features: FeatureMap,
    #[serde(default)]
    manifest_path: String,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    #[serde(default)]
    workspace_root: String,
}

/// Picks `package` (a name, or `name@version`) out of `cargo metadata` output; with no
/// `package`, the workspace must hold exactly one.
///
/// # Errors
/// Fails when the output is unreadable or the package cannot be chosen.
pub fn parse(json: &str, package: Option<&str>) -> Result<OwnFeatures, Error> {
    let metadata: Metadata = serde_json::from_str(json)?;
    let workspace_root = metadata.workspace_root;
    let mut packages = metadata.packages;
    let chosen = match package {
        Some(spec) => {
            let name = spec.split_once('@').map_or(spec, |(name, _)| name);
            let at = packages
                .iter()
                .position(|p| p.name == name)
                .ok_or_else(|| Error::UnknownPackage(spec.to_owned()))?;
            packages.swap_remove(at)
        }
        None => match packages.len() {
            0 => return Err(Error::NoPackage),
            1 => packages.swap_remove(0),
            _ => {
                return Err(Error::SeveralPackages(
                    packages
                        .iter()
                        .map(|p| p.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                ));
            }
        },
    };
    Ok(OwnFeatures {
        package: chosen.name,
        features: chosen.features,
        manifest_path: chosen.manifest_path,
        workspace_root,
    })
}

/// The names of every package in `cargo metadata --no-deps` output, i.e. the workspace members.
///
/// # Errors
/// Fails when the output is unreadable.
pub fn parse_members(json: &str) -> Result<Vec<String>, Error> {
    let metadata: Metadata = serde_json::from_str(json)?;
    Ok(metadata.packages.into_iter().map(|p| p.name).collect())
}

/// The members of the workspace `build` selects.
///
/// # Errors
/// Fails when cargo cannot be run or its output is unreadable.
pub fn members(build: &BuildSelection) -> Result<Vec<String>, Error> {
    parse_members(&metadata_json(build, false)?)
}

/// `cargo metadata` output for the workspace `build` selects; `with_deps` also lists every
/// dependency, which is far larger.
fn metadata_json(build: &BuildSelection, with_deps: bool) -> Result<String, CargoError> {
    let mut cmd = cargo();
    cmd.args(["metadata", "--format-version", "1"]);
    if !with_deps {
        cmd.arg("--no-deps");
    }
    if let Some(path) = &build.manifest_path {
        cmd.arg("--manifest-path").arg(path);
    }
    if build.resolution.locked {
        cmd.arg("--locked");
    }
    if build.resolution.offline {
        cmd.arg("--offline");
    }
    run_command(cmd, "cargo metadata")
}

/// The features of the package `build` selects.
///
/// # Errors
/// Fails when cargo cannot be run, or the package cannot be chosen.
pub fn own_features(build: &BuildSelection) -> Result<OwnFeatures, Error> {
    parse(
        &metadata_json(build, false)?,
        build.package.first().map(String::as_str),
    )
}

/// The features the package `build` selects writes out on its normal dependencies.
///
/// # Errors
/// Fails when cargo cannot be run or its output is unreadable.
pub fn dependency_features(
    build: &BuildSelection,
    package: &str,
) -> Result<Vec<crate::dep_features::DepFeature>, Error> {
    crate::dep_features::parse_candidates(&metadata_json(build, false)?, package)
        .map_err(|e| Error::DependencyFeatures(e.to_string()))
}

/// The `Cargo.toml` cargo would use for `build`: `--manifest-path`, else the one found from
/// the current directory.
///
/// # Errors
/// Fails when cargo cannot be run.
pub fn selected_manifest(build: &BuildSelection) -> Result<String, Error> {
    if let Some(path) = &build.manifest_path {
        return Ok(path.to_string_lossy().into_owned());
    }
    let mut cmd = cargo();
    cmd.args(["locate-project", "--message-format", "plain"]);
    Ok(run_command(cmd, "cargo locate-project")?.trim().to_owned())
}

#[derive(Deserialize)]
struct Root {
    workspace_root: String,
}

/// The workspace directory in `cargo metadata` output.
///
/// # Errors
/// Fails when the output is unreadable.
pub fn parse_workspace_root(json: &str) -> Result<String, Error> {
    Ok(serde_json::from_str::<Root>(json)?.workspace_root)
}

/// The workspace directory of the project `build` selects.
///
/// # Errors
/// Fails when cargo cannot be run or its output is unreadable.
pub fn workspace_root(build: &BuildSelection) -> Result<String, Error> {
    parse_workspace_root(&metadata_json(build, false)?)
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct PackageTargets {
    name: String,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct AllTargets {
    packages: Vec<PackageTargets>,
}

/// Target kinds whose code ends up in a linked binary under the target's name.
const LINKED_KINDS: [&str; 4] = ["lib", "rlib", "dylib", "proc-macro"];

/// Package name -> the name its library's symbols carry (`-` as `_`), for every package in
/// `cargo metadata` output that has a library target. Symbols use the lib name, which
/// `[lib] name` can set apart from the package name.
///
/// # Errors
/// Fails when the output is unreadable.
pub fn parse_lib_names(json: &str) -> Result<BTreeMap<String, String>, Error> {
    let metadata: AllTargets = serde_json::from_str(json)?;
    Ok(metadata
        .packages
        .into_iter()
        .filter_map(|package| {
            let lib = package
                .targets
                .into_iter()
                .find(|t| t.kind.iter().any(|k| LINKED_KINDS.contains(&k.as_str())))?;
            Some((package.name, lib.name.replace('-', "_")))
        })
        .collect())
}

#[derive(Deserialize)]
struct VersionedTargets {
    name: String,
    version: String,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct AllVersionedTargets {
    packages: Vec<VersionedTargets>,
}

/// Every `(package name, version)` in `cargo metadata` output, mapped to whether the package
/// is a proc-macro. The timings report does not say which units are proc-macros.
///
/// # Errors
/// Fails when the output is unreadable.
pub fn parse_proc_macros(json: &str) -> Result<BTreeMap<(String, String), bool>, Error> {
    let metadata: AllVersionedTargets = serde_json::from_str(json)?;
    Ok(metadata
        .packages
        .into_iter()
        .map(|package| {
            let proc_macro = package
                .targets
                .iter()
                .any(|t| t.kind.iter().any(|k| k == "proc-macro"));
            ((package.name, package.version), proc_macro)
        })
        .collect())
}

/// [`parse_proc_macros`] for the project of `build`.
///
/// # Errors
/// Fails when cargo cannot be run or its output is unreadable.
pub fn proc_macros(build: &BuildSelection) -> Result<BTreeMap<(String, String), bool>, Error> {
    parse_proc_macros(&metadata_json(build, true)?)
}

#[derive(Deserialize)]
struct ResolvedPackage {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct DepKind {
    kind: Option<String>,
}

#[derive(Deserialize)]
struct NodeDep {
    pkg: String,
    #[serde(default)]
    dep_kinds: Vec<DepKind>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    #[serde(default)]
    deps: Vec<NodeDep>,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Resolved {
    packages: Vec<ResolvedPackage>,
    resolve: Option<Resolve>,
    #[serde(default)]
    workspace_default_members: Vec<String>,
    #[serde(default)]
    workspace_members: Vec<String>,
}

/// Which libraries only proc-macros and build scripts need, and which they share with normal
/// code, from cargo's own resolution. `selected` are the `-p` names; none means the workspace's
/// default members. Dev-dependency edges are ignored.
///
/// # Errors
/// Fails when the output is unreadable or has no resolution, or `selected` names no package.
pub fn parse_host_sides(json: &str, selected: &[String]) -> Result<HostSides, Error> {
    let metadata: Resolved = serde_json::from_str(json)?;
    let resolve = metadata.resolve.ok_or(Error::NoResolve)?;
    let mut graph = HostGraph::default();
    let mut by_id: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for package in &metadata.packages {
        by_id.insert(&package.id, (&package.name, &package.version));
        if package
            .targets
            .iter()
            .any(|t| t.kind.iter().any(|k| k == "proc-macro"))
        {
            graph.proc_macros.insert(package.id.clone());
        }
    }
    for node in resolve.nodes {
        let edges = node
            .deps
            .into_iter()
            .filter_map(|dep| {
                // Older cargo lists no kinds: a plain dependency.
                let normal =
                    dep.dep_kinds.is_empty() || dep.dep_kinds.iter().any(|k| k.kind.is_none());
                let build = dep
                    .dep_kinds
                    .iter()
                    .any(|k| k.kind.as_deref() == Some("build"));
                (normal || build).then_some(HostEdge {
                    to: dep.pkg,
                    normal,
                    build,
                })
            })
            .collect();
        graph.edges.insert(node.id, edges);
    }
    graph.roots = if selected.is_empty() {
        metadata.workspace_default_members.clone()
    } else {
        selected
            .iter()
            .map(|spec| {
                let name = spec.split('@').next().unwrap_or(spec);
                let named = |p: &&ResolvedPackage| p.name == name;
                // A workspace member wins over a registry package of the same name.
                metadata
                    .packages
                    .iter()
                    .filter(named)
                    .find(|p| metadata.workspace_members.contains(&p.id))
                    .or_else(|| metadata.packages.iter().find(named))
                    .map(|p| p.id.clone())
                    .ok_or_else(|| Error::UnknownPackage(spec.clone()))
            })
            .collect::<Result<_, _>>()?
    };
    Ok(host_sides(&graph)
        .into_iter()
        .filter_map(|(id, side)| {
            let (name, version) = by_id.get(id.as_str())?;
            Some((((*name).to_owned(), (*version).to_owned()), side))
        })
        .collect())
}

/// [`parse_host_sides`] for the project of `build`.
///
/// # Errors
/// Fails when cargo cannot be run or its output cannot be used.
pub fn host_sides_of(build: &BuildSelection) -> Result<HostSides, Error> {
    parse_host_sides(&metadata_json(build, true)?, &build.package)
}

/// Each package of `cargo metadata --no-deps` output (the workspace members) with the names
/// of its binary targets.
///
/// # Errors
/// Fails when the output is unreadable.
pub fn parse_member_bins(json: &str) -> Result<Vec<(String, Vec<String>)>, Error> {
    let metadata: AllTargets = serde_json::from_str(json)?;
    Ok(metadata
        .packages
        .into_iter()
        .map(|package| {
            let bins = package
                .targets
                .into_iter()
                .filter(|t| t.kind.iter().any(|k| k == "bin"))
                .map(|t| t.name)
                .collect();
            (package.name, bins)
        })
        .collect())
}

/// The members of the workspace `build` selects with the binaries each builds.
///
/// # Errors
/// Fails when cargo cannot be run or its output is unreadable.
pub fn member_bins(build: &BuildSelection) -> Result<Vec<(String, Vec<String>)>, Error> {
    parse_member_bins(&metadata_json(build, false)?)
}

/// The library names of every package the project of `build` uses.
///
/// # Errors
/// Fails when cargo cannot be run or its output is unreadable.
pub fn lib_names(build: &BuildSelection) -> Result<BTreeMap<String, String>, Error> {
    parse_lib_names(&metadata_json(build, true)?)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    const TWO: &str = r#"{"packages":[
        {"name":"a","features":{"default":["x"],"x":[]}},
        {"name":"b","features":{}}
    ]}"#;

    #[test]
    fn proc_macro_packages_are_flagged_by_name_and_version() {
        let json = r#"{"packages":[
            {"name":"derive-pkg","version":"1.0.0","targets":[{"name":"derive_pkg","kind":["proc-macro"]}]},
            {"name":"plain","version":"0.3.1","targets":[{"name":"plain","kind":["lib"]},{"name":"t","kind":["test"]}]},
            {"name":"plain","version":"0.2.0","targets":[{"name":"plain","kind":["lib"]}]}
        ]}"#;

        let flags = parse_proc_macros(json).unwrap();

        assert_eq!(flags.len(), 3);
        let flag = |name: &str, version: &str| flags.get(&(name.to_owned(), version.to_owned()));
        assert_eq!(flag("derive-pkg", "1.0.0"), Some(&true));
        assert_eq!(flag("plain", "0.3.1"), Some(&false));
        assert_eq!(flag("plain", "0.2.0"), Some(&false));
    }

    /// `app` -> `derive` (proc-macro) -> `syn`; `app` -> `lib` -> `shared`, `derive` -> `shared`;
    /// `app` build-depends on `cc`, dev-depends on `testy`.
    const HOST_JSON: &str = r#"{
        "packages":[
            {"id":"app","name":"app","version":"0.1.0","targets":[{"name":"app","kind":["lib"]}]},
            {"id":"derive","name":"derive","version":"1.0.0","targets":[{"name":"derive","kind":["proc-macro"]}]},
            {"id":"syn","name":"syn","version":"2.0.0","targets":[{"name":"syn","kind":["lib"]}]},
            {"id":"lib","name":"lib","version":"1.0.0","targets":[{"name":"lib","kind":["lib"]}]},
            {"id":"shared","name":"shared","version":"3.0.0","targets":[{"name":"shared","kind":["lib"]}]},
            {"id":"cc","name":"cc","version":"1.0.0","targets":[{"name":"cc","kind":["lib"]}]},
            {"id":"testy","name":"testy","version":"1.0.0","targets":[{"name":"testy","kind":["lib"]}]}
        ],
        "workspace_members":["app"],
        "workspace_default_members":["app"],
        "resolve":{"nodes":[
            {"id":"app","deps":[
                {"pkg":"derive","dep_kinds":[{"kind":null,"target":null}]},
                {"pkg":"lib","dep_kinds":[{"kind":null,"target":null}]},
                {"pkg":"cc","dep_kinds":[{"kind":"build","target":null}]},
                {"pkg":"testy","dep_kinds":[{"kind":"dev","target":null}]}]},
            {"id":"derive","deps":[
                {"pkg":"syn","dep_kinds":[{"kind":null,"target":null}]},
                {"pkg":"shared","dep_kinds":[{"kind":null,"target":null}]}]},
            {"id":"lib","deps":[{"pkg":"shared","dep_kinds":[{"kind":null,"target":null}]}]},
            {"id":"syn","deps":[]},{"id":"shared","deps":[]},{"id":"cc","deps":[]},{"id":"testy","deps":[]}
        ]}
    }"#;

    #[test]
    fn host_sides_come_from_cargos_resolution_with_dev_edges_ignored() {
        let sides = parse_host_sides(HOST_JSON, &[]).unwrap();

        let side = |name: &str, version: &str| sides.get(&(name.to_owned(), version.to_owned()));
        assert_eq!(side("syn", "2.0.0"), Some(&crate::kinds::Side::HostOnly));
        assert_eq!(side("cc", "1.0.0"), Some(&crate::kinds::Side::HostOnly));
        assert_eq!(side("shared", "3.0.0"), Some(&crate::kinds::Side::Shared));
        assert_eq!(side("lib", "1.0.0"), None);
        assert_eq!(side("testy", "1.0.0"), None);
    }

    #[test]
    fn selected_packages_are_the_roots_and_an_unknown_one_is_an_error() {
        let only_lib = parse_host_sides(HOST_JSON, &["lib@1.0.0".to_owned()]).unwrap();
        let err = parse_host_sides(HOST_JSON, &["nope".to_owned()]).unwrap_err();

        assert!(only_lib.is_empty());
        assert!(matches!(err, Error::UnknownPackage(name) if name == "nope"));
    }

    #[test]
    fn metadata_without_a_resolution_is_an_error_for_host_sides() {
        let err = parse_host_sides(r#"{"packages":[]}"#, &[]).unwrap_err();

        assert!(matches!(err, Error::NoResolve));
    }

    #[test]
    fn unreadable_metadata_is_an_error_for_proc_macros() {
        assert!(parse_proc_macros("not json").is_err());
    }

    #[test]
    fn a_lib_target_named_unlike_its_package_is_mapped_with_underscores() {
        let json = r#"{"packages":[
            {"name":"my-pkg","targets":[{"name":"other-name","kind":["lib"]}]},
            {"name":"plain-dep","targets":[{"name":"plain-dep","kind":["rlib"]}]},
            {"name":"derive-pkg","targets":[{"name":"derive_impl","kind":["proc-macro"]}]},
            {"name":"tool","targets":[{"name":"tool","kind":["bin"]}]},
            {"name":"cdy","targets":[{"name":"cdy","kind":["cdylib"]}]}
        ]}"#;

        let names = parse_lib_names(json).unwrap();

        assert_eq!(names.get("my-pkg").map(String::as_str), Some("other_name"));
        assert_eq!(
            names.get("plain-dep").map(String::as_str),
            Some("plain_dep")
        );
        assert_eq!(
            names.get("derive-pkg").map(String::as_str),
            Some("derive_impl")
        );
        // No linkable library, so there is nothing to map.
        assert_eq!(names.get("tool"), None);
        assert_eq!(names.get("cdy"), None);
    }

    #[test]
    fn members_are_listed_with_their_binary_targets_only() {
        let json = r#"{"packages":[
            {"name":"app","targets":[{"name":"app","kind":["bin"]},{"name":"app","kind":["lib"]},{"name":"tool","kind":["bin"]}]},
            {"name":"lib","targets":[{"name":"lib","kind":["lib"]},{"name":"ex","kind":["example"]}]}
        ]}"#;

        assert_eq!(
            parse_member_bins(json).unwrap(),
            vec![
                ("app".to_owned(), vec!["app".to_owned(), "tool".to_owned()]),
                ("lib".to_owned(), Vec::new()),
            ]
        );
        assert!(parse_member_bins("not json").is_err());
    }

    #[test]
    fn unreadable_metadata_gives_no_lib_names() {
        assert!(parse_lib_names("not json").is_err());
    }

    #[test]
    fn the_workspace_root_is_read_from_the_metadata() {
        let json = r#"{"packages":[],"workspace_root":"/work/app"}"#;

        assert_eq!(parse_workspace_root(json).unwrap(), "/work/app");
        assert!(parse_workspace_root(r#"{"packages":[]}"#).is_err());
    }

    #[test]
    fn picks_the_named_package_and_its_feature_table() {
        let own = parse(TWO, Some("a")).unwrap();

        assert_eq!(own.package, "a");
        assert_eq!(own.features.get("default"), Some(&vec!["x".to_owned()]));
    }

    #[test]
    fn every_package_of_a_no_deps_listing_is_a_member() {
        assert_eq!(parse_members(TWO).unwrap(), vec!["a", "b"]);
        assert!(parse_members("not json").is_err());
    }

    #[test]
    fn a_version_suffix_in_the_spec_is_ignored() {
        assert_eq!(parse(TWO, Some("b@0.1.0")).unwrap().package, "b");
    }

    #[test]
    fn an_unknown_package_is_rejected() {
        assert!(matches!(
            parse(TWO, Some("c")).unwrap_err(),
            Error::UnknownPackage(name) if name == "c"
        ));
    }

    #[test]
    fn without_a_choice_several_packages_are_ambiguous_but_one_is_taken() {
        assert!(matches!(
            parse(TWO, None).unwrap_err(),
            Error::SeveralPackages(names) if names == "a, b"
        ));
        let single = r#"{"packages":[{"name":"only","features":{}}]}"#;
        assert_eq!(parse(single, None).unwrap().package, "only");
    }
}
