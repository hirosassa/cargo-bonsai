//! Concrete edits for the features `unused` found: what to remove from `Cargo.toml` (or the
//! command line) to switch each one off, with the saving `ablate` measured for it.
//!
//! Nothing here edits a file. A feature that another package switches on cannot be fixed in
//! this package's manifest, so it is only counted.

use std::collections::BTreeMap;

use crate::ablate::Delta;
use crate::cargo_metadata::FeatureMap;
use crate::dep_features::Place;
use crate::tree::{Enablers, NodeKind};
use crate::unification::KeptOn;
use crate::unused::Unused;

/// Caveats for every list of suggestions, in text and JSON alike.
pub const NOTES: [&str; 2] = [
    "Nothing was changed: these are edits to try. Each saving was measured on its own, so the savings of several edits overlap and do not add up.",
    "Run your tests after an edit: a build that passes does not prove the feature is unused.",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// In `[features]`, drop `entry` from `owner = [...]`; `remaining` is the list afterwards.
    RemoveFromFeature {
        owner: String,
        entry: String,
        remaining: Vec<String>,
    },
    /// The feature is passed with `--features`; stop passing it.
    DropFromFeaturesFlag { feature: String },
    /// Take `feature` out of the `features` of the dependency `key`. `in_member` is its own
    /// declaration; `in_workspace_root` is `[workspace.dependencies]`, which every member that
    /// inherits the dependency shares.
    RemoveDependencyFeature {
        key: String,
        feature: String,
        in_member: bool,
        in_workspace_root: bool,
    },
    /// `default` itself is requested: build with `--no-default-features`, or have dependents
    /// declare `default-features = false`.
    NoDefaultFeatures,
}

#[derive(Debug, PartialEq)]
pub struct Proposal {
    pub feature: String,
    /// All of these switch the feature off; any one left in place keeps it on.
    pub changes: Vec<Change>,
    pub delta: Delta,
}

#[derive(Debug, PartialEq)]
pub struct Suggestions {
    pub package: String,
    pub baseline_bytes: Option<u64>,
    /// Largest size saving first, as in `unused`.
    pub proposals: Vec<Proposal>,
    /// Candidates that another package of the workspace also switches on, with what does.
    pub kept_on: Vec<KeptOn>,
    /// Candidates that another package switches on (feature unification); this package's
    /// manifest cannot turn them off.
    pub other_package: usize,
    /// Candidates whose enabler could not be found in the manifest or in `cargo tree`.
    pub untraced: usize,
    /// Features the package cannot build without, as counted by `unused`.
    pub required: usize,
    /// Features whose removal changed nothing, as counted by `unused`.
    pub no_effect: usize,
}

/// What stops a candidate from getting a proposal.
enum Blocked {
    OtherPackage,
    Untraced,
}

/// The crate name in a `name vX.Y.Z` package label.
fn crate_name(package: &str) -> &str {
    package.split_whitespace().next().unwrap_or(package)
}

/// Entries of `owner`'s list that enable `feature`: the feature itself, or its optional
/// dependency spelled `dep:feature`.
fn entries_for<'a>(list: &'a [String], feature: &str) -> impl Iterator<Item = &'a String> {
    let dep_form = format!("dep:{feature}");
    list.iter()
        .filter(move |entry| entry.as_str() == feature || **entry == dep_form)
}

fn changes_for(
    krate: &str,
    feature: &str,
    enablers: &Enablers,
    features: &FeatureMap,
) -> Result<Vec<Change>, Blocked> {
    let mut changes = Vec::new();
    for node in &enablers.nodes {
        let NodeKind::Feature { name: owner } = &node.kind else {
            return Err(Blocked::OtherPackage);
        };
        if node.package_name != krate {
            return Err(Blocked::OtherPackage);
        }
        let list = features.get(owner).ok_or(Blocked::Untraced)?;
        let removed: Vec<&String> = entries_for(list, feature).collect();
        let entry = removed.first().ok_or(Blocked::Untraced)?;
        changes.push(Change::RemoveFromFeature {
            owner: owner.clone(),
            entry: (*entry).clone(),
            remaining: list
                .iter()
                .filter(|e| !removed.contains(e))
                .cloned()
                .collect(),
        });
    }
    if enablers.requested {
        changes.push(if feature == "default" {
            Change::NoDefaultFeatures
        } else {
            Change::DropFromFeaturesFlag {
                feature: feature.to_owned(),
            }
        });
    }
    if changes.is_empty() {
        return Err(Blocked::Untraced);
    }
    Ok(changes)
}

/// Pairs each candidate of `unused` with the edits that switch it off.
///
/// `enablers` maps a feature to what `cargo tree` says enables it, `None` when the feature
/// is not in that output; `features` is the package's own `[features]` table.
#[must_use]
pub fn suggest(
    unused: Unused,
    enablers: &BTreeMap<String, Option<Enablers>>,
    features: &FeatureMap,
) -> Suggestions {
    let krate = crate_name(&unused.package).to_owned();
    let kept_on = unused
        .kept_on
        .iter()
        .filter(|k| unused.candidates.iter().any(|c| c.feature == k.feature))
        .cloned()
        .collect();
    let mut proposals = Vec::new();
    let mut other_package: usize = 0;
    let mut untraced: usize = 0;
    for candidate in unused.candidates {
        // A feature written on a dependency is edited where it is written: no `cargo tree`
        // needed, and it was found in the manifest when it was measured.
        if let Some(origin) = candidate.dependency {
            proposals.push(Proposal {
                feature: candidate.feature,
                changes: vec![Change::RemoveDependencyFeature {
                    key: origin.key,
                    feature: origin.feature,
                    in_member: origin.places.contains(&Place::Member),
                    in_workspace_root: origin.places.contains(&Place::WorkspaceRoot),
                }],
                delta: candidate.delta,
            });
            continue;
        }
        let result = match enablers.get(&candidate.feature) {
            Some(Some(found)) => changes_for(&krate, &candidate.feature, found, features),
            _ => Err(Blocked::Untraced),
        };
        match result {
            Ok(changes) => proposals.push(Proposal {
                feature: candidate.feature,
                changes,
                delta: candidate.delta,
            }),
            Err(Blocked::OtherPackage) => other_package = other_package.saturating_add(1),
            Err(Blocked::Untraced) => untraced = untraced.saturating_add(1),
        }
    }
    Suggestions {
        package: unused.package,
        baseline_bytes: unused.baseline_bytes,
        proposals,
        kept_on,
        other_package,
        untraced,
        required: unused.required,
        no_effect: unused.no_effect,
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, clippy::indexing_slicing, reason = "test code")]
mod tests {
    use super::*;
    use crate::tree;
    use crate::unused::Candidate;

    fn candidate(feature: &str, bytes: i64) -> Candidate {
        Candidate {
            feature: feature.to_owned(),
            also_removed: Vec::new(),
            dependency: None,
            delta: Delta {
                bytes: Some(bytes),
                seconds: 1.0,
                removed_crates: Vec::new(),
                crate_bytes: Vec::new(),
            },
        }
    }

    fn unused_of(candidates: Vec<Candidate>) -> Unused {
        Unused {
            package: "app v0.1.0".to_owned(),
            baseline_bytes: Some(1000),
            candidates,
            required: 3,
            no_effect: 4,
            kept_on: Vec::new(),
        }
    }

    fn table(entries: &[(&str, &[&str])]) -> FeatureMap {
        entries
            .iter()
            .map(|(name, list)| {
                (
                    (*name).to_owned(),
                    list.iter().map(|e| (*e).to_owned()).collect(),
                )
            })
            .collect()
    }

    /// Enablers of `feature` parsed from `cargo tree -e features -i app` output.
    fn enablers_in(tree_output: &str, feature: &str) -> BTreeMap<String, Option<Enablers>> {
        let graph = tree::parse(tree_output).unwrap();
        BTreeMap::from([(
            feature.to_owned(),
            tree::enablers(&graph, "app", feature).ok(),
        )])
    }

    #[test]
    fn a_feature_listed_in_default_is_dropped_from_that_list() {
        let found = enablers_in(
            "0app v0.1.0 (/p)\n1app feature \"tls\"\n2app feature \"default\" (command-line)\n",
            "tls",
        );
        let features = table(&[("default", &["std", "tls"]), ("tls", &[]), ("std", &[])]);

        let result = suggest(unused_of(vec![candidate("tls", 100)]), &found, &features);

        assert_eq!(
            result.proposals.first().map(|p| p.changes.clone()),
            Some(vec![Change::RemoveFromFeature {
                owner: "default".to_owned(),
                entry: "tls".to_owned(),
                remaining: vec!["std".to_owned()],
            }])
        );
    }

    #[test]
    fn an_optional_dependency_is_found_by_its_dep_form() {
        let found = enablers_in(
            "0app v0.1.0 (/p)\n1app feature \"zstd\"\n2app feature \"compress\" (command-line)\n",
            "zstd",
        );
        let features = table(&[("compress", &["dep:zstd", "other"]), ("zstd", &[])]);

        let result = suggest(unused_of(vec![candidate("zstd", 5)]), &found, &features);

        assert_eq!(
            result.proposals.first().map(|p| p.changes.clone()),
            Some(vec![Change::RemoveFromFeature {
                owner: "compress".to_owned(),
                entry: "dep:zstd".to_owned(),
                remaining: vec!["other".to_owned()],
            }])
        );
    }

    #[test]
    fn every_feature_that_lists_it_is_edited() {
        let found = enablers_in(
            "0app v0.1.0 (/p)\n1app feature \"x\"\n2app feature \"a\"\n2app feature \"b\" (command-line)\n",
            "x",
        );
        let features = table(&[("a", &["x"]), ("b", &["x", "y"]), ("x", &[])]);

        let result = suggest(unused_of(vec![candidate("x", 5)]), &found, &features);

        let owners: Vec<String> = result.proposals[0]
            .changes
            .iter()
            .filter_map(|c| match c {
                Change::RemoveFromFeature { owner, .. } => Some(owner.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(owners, ["a", "b"]);
    }

    #[test]
    fn a_requested_feature_is_dropped_from_the_features_flag() {
        let found = enablers_in(
            "0app v0.1.0 (/p)\n1app feature \"extra\" (command-line)\n",
            "extra",
        );

        let result = suggest(
            unused_of(vec![candidate("extra", 5)]),
            &found,
            &table(&[("extra", &[])]),
        );

        assert_eq!(
            result.proposals[0].changes,
            vec![Change::DropFromFeaturesFlag {
                feature: "extra".to_owned()
            }]
        );
    }

    #[test]
    fn requested_default_suggests_no_default_features() {
        let found = enablers_in(
            "0app v0.1.0 (/p)\n1app feature \"default\" (command-line)\n",
            "default",
        );

        let result = suggest(
            unused_of(vec![candidate("default", 5)]),
            &found,
            &table(&[("default", &["std"])]),
        );

        assert_eq!(result.proposals[0].changes, vec![Change::NoDefaultFeatures]);
    }

    #[test]
    fn a_feature_another_package_enables_is_counted_not_proposed() {
        let found = enablers_in(
            "0app v0.1.0 (/p)\n1app feature \"tls\"\n2other v1.0.0 (/q)\n3other feature \"default\" (command-line)\n",
            "tls",
        );

        let result = suggest(
            unused_of(vec![candidate("tls", 5)]),
            &found,
            &table(&[("tls", &[])]),
        );

        assert_eq!(result.proposals, []);
        assert_eq!(result.other_package, 1);
        assert_eq!(result.untraced, 0);
    }

    #[test]
    fn a_feature_missing_from_the_tree_or_the_table_is_untraced() {
        let found = BTreeMap::from([("gone".to_owned(), None)]);

        let none = suggest(unused_of(vec![candidate("gone", 5)]), &found, &table(&[]));
        let unlisted = suggest(
            unused_of(vec![candidate("tls", 5)]),
            &enablers_in(
                "0app v0.1.0 (/p)\n1app feature \"tls\"\n2app feature \"odd\" (command-line)\n",
                "tls",
            ),
            &table(&[("odd", &["tls/extra"])]),
        );

        assert_eq!(none.untraced, 1);
        assert_eq!(unlisted.untraced, 1);
        assert_eq!(none.proposals, []);
    }

    #[test]
    fn the_savings_and_the_skipped_counts_carry_over_in_order() {
        let found = BTreeMap::from([
            ("a".to_owned(), tree_enabled("a")),
            ("b".to_owned(), tree_enabled("b")),
        ]);

        let result = suggest(
            unused_of(vec![candidate("a", 90), candidate("b", 10)]),
            &found,
            &table(&[("a", &[]), ("b", &[])]),
        );

        let order: Vec<(&str, Option<i64>)> = result
            .proposals
            .iter()
            .map(|p| (p.feature.as_str(), p.delta.bytes))
            .collect();
        assert_eq!(order, [("a", Some(90)), ("b", Some(10))]);
        assert_eq!((result.required, result.no_effect), (3, 4));
    }

    fn tree_enabled(feature: &str) -> Option<Enablers> {
        let graph = tree::parse(&format!(
            "0app v0.1.0 (/p)\n1app feature \"{feature}\" (command-line)\n"
        ))
        .unwrap();
        tree::enablers(&graph, "app", feature).ok()
    }

    #[test]
    fn a_dependency_feature_is_edited_where_it_was_written_without_asking_cargo_tree() {
        use crate::ablate::DepOrigin;
        let mut dep = candidate("ext/heavy", 900);
        dep.dependency = Some(DepOrigin {
            package: "ext".to_owned(),
            key: "ext".to_owned(),
            feature: "heavy".to_owned(),
            places: vec![Place::Member, Place::WorkspaceRoot],
        });

        let result = suggest(unused_of(vec![dep]), &BTreeMap::new(), &FeatureMap::new());

        assert_eq!(result.untraced, 0);
        assert_eq!(
            result.proposals.first().map(|p| p.changes.clone()),
            Some(vec![Change::RemoveDependencyFeature {
                key: "ext".to_owned(),
                feature: "heavy".to_owned(),
                in_member: true,
                in_workspace_root: true,
            }])
        );
    }
}
