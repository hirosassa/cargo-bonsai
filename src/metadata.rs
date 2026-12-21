//! Adapts `cargo metadata` output to the [`FeatureGraph`] model.

use std::collections::BTreeMap;
use std::path::Path;

use cargo_metadata::{DependencyKind, Metadata, MetadataCommand};

use crate::feature_chain::{DepKind, Dependency, FeatureGraph, Package, PackageId};

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("failed to run `cargo metadata`: {0}")]
    Cargo(#[from] cargo_metadata::Error),
    #[error("`cargo metadata` returned no dependency resolution")]
    NoResolve,
    #[error("`cargo metadata` references unknown package `{0}`")]
    UnknownPackage(String),
    #[error("unsupported dependency kind `{0}`")]
    UnknownDependencyKind(String),
}

/// Runs `cargo metadata` for the given manifest (or the current directory).
///
/// # Errors
/// Fails when `cargo metadata` cannot be run or exits unsuccessfully.
pub fn load(manifest_path: Option<&Path>) -> Result<Metadata, LoadError> {
    let mut cmd = MetadataCommand::new();
    if let Some(path) = manifest_path {
        cmd.manifest_path(path);
    }
    Ok(cmd.exec()?)
}

/// Labels packages as `name@version`; when that is ambiguous (same crate and version
/// from different sources), the source or manifest directory is appended.
fn package_ids(
    packages: &[cargo_metadata::Package],
) -> BTreeMap<&cargo_metadata::PackageId, PackageId> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for p in packages {
        let count = counts
            .entry(format!("{}@{}", p.name, p.version))
            .or_default();
        *count = count.saturating_add(1);
    }
    packages
        .iter()
        .map(|p| {
            let label = format!("{}@{}", p.name, p.version);
            let ambiguous = counts.get(&label).is_some_and(|n| *n > 1);
            let label = if ambiguous {
                let origin = p.source.as_ref().map_or_else(
                    || {
                        p.manifest_path
                            .parent()
                            .map_or_else(String::new, ToString::to_string)
                    },
                    |src| src.repr.clone(),
                );
                format!("{label} ({origin})")
            } else {
                label
            };
            (&p.id, PackageId(label))
        })
        .collect()
}

fn dep_kind(kind: DependencyKind) -> Result<DepKind, LoadError> {
    match kind {
        DependencyKind::Normal => Ok(DepKind::Normal),
        DependencyKind::Build => Ok(DepKind::Build),
        DependencyKind::Development => Ok(DepKind::Dev),
        other => Err(LoadError::UnknownDependencyKind(format!("{other:?}"))),
    }
}

/// Builds the feature graph from resolved metadata.
///
/// All dependency kinds are kept: `cargo metadata` unifies features across normal, build
/// and dev dependencies, so each edge carries its kind and target restriction.
///
/// # Errors
/// Fails when the metadata lacks a resolve section or is internally inconsistent.
pub fn build_graph(metadata: &Metadata) -> Result<FeatureGraph, LoadError> {
    let resolve = metadata.resolve.as_ref().ok_or(LoadError::NoResolve)?;
    let by_id: BTreeMap<&cargo_metadata::PackageId, &cargo_metadata::Package> =
        metadata.packages.iter().map(|p| (&p.id, p)).collect();
    let ids = package_ids(&metadata.packages);
    let id_of = |raw: &cargo_metadata::PackageId| {
        ids.get(raw)
            .cloned()
            .ok_or_else(|| LoadError::UnknownPackage(raw.repr.clone()))
    };

    let mut packages = Vec::with_capacity(resolve.nodes.len());
    for node in &resolve.nodes {
        let pkg = lookup(&by_id, &node.id)?;
        let mut dependencies = Vec::new();
        for node_dep in &node.deps {
            let target = lookup(&by_id, &node_dep.pkg)?;
            let target_id = id_of(&node_dep.pkg)?;
            // `NodeDep::name` is the extern crate name: the rename (or crate name) with `-` as `_`.
            let declared = pkg.dependencies.iter().filter(|d| {
                target.name == d.name
                    && d.rename.as_deref().unwrap_or(&d.name).replace('-', "_") == node_dep.name
                    && node_dep
                        .dep_kinds
                        .iter()
                        .any(|k| k.kind == d.kind && k.target == d.target)
            });
            for d in declared {
                dependencies.push(Dependency {
                    target: target_id.clone(),
                    local_name: d.rename.clone().unwrap_or_else(|| d.name.clone()),
                    features: d.features.clone(),
                    uses_default: d.uses_default_features,
                    optional: d.optional,
                    kind: dep_kind(d.kind)?,
                    target_cfg: d.target.as_ref().map(ToString::to_string),
                });
            }
        }
        packages.push(Package {
            id: id_of(&node.id)?,
            name: pkg.name.to_string(),
            version: pkg.version.to_string(),
            is_member: metadata.workspace_members.contains(&node.id),
            feature_table: pkg.features.clone(),
            enabled: node.features.iter().map(ToString::to_string).collect(),
            dependencies,
        });
    }
    Ok(FeatureGraph::new(packages))
}

fn lookup<'a>(
    by_id: &BTreeMap<&cargo_metadata::PackageId, &'a cargo_metadata::Package>,
    id: &cargo_metadata::PackageId,
) -> Result<&'a cargo_metadata::Package, LoadError> {
    by_id
        .get(id)
        .copied()
        .ok_or_else(|| LoadError::UnknownPackage(id.repr.clone()))
}
