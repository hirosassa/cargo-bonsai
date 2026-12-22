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
}

#[derive(Deserialize)]
struct Package {
    name: String,
    features: FeatureMap,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

/// Picks `package` (a name, or `name@version`) out of `cargo metadata` output; with no
/// `package`, the workspace must hold exactly one.
///
/// # Errors
/// Fails when the output is unreadable or the package cannot be chosen.
pub fn parse(json: &str, package: Option<&str>) -> Result<OwnFeatures, Error> {
    let metadata: Metadata = serde_json::from_str(json)?;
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
    })
}

/// `cargo metadata --no-deps` output for the workspace `build` selects.
fn metadata_json(build: &BuildSelection) -> Result<String, CargoError> {
    let mut cmd = cargo();
    cmd.args(["metadata", "--no-deps", "--format-version", "1"]);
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
        &metadata_json(build)?,
        build.package.first().map(String::as_str),
    )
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
    parse_workspace_root(&metadata_json(build)?)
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
