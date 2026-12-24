//! Reads a package's own `[features]` table from `cargo metadata`.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::cargo_args::{BuildSelection, CargoError, cargo, run_command};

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
