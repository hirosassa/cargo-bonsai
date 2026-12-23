//! Features written out on a dependency declaration (`tokio = { features = ["full"] }`):
//! which ones a package declares, and how to take one out of a manifest.
//!
//! Nothing here touches a file. The edits are made to manifest text, which the caller only
//! ever writes into a throw-away copy of the project (see [`crate::project_copy`]).

use serde::Deserialize;
use toml_edit::{DocumentMut, Item, TableLike};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unreadable `cargo metadata` output: {0}")]
    Json(#[from] serde_json::Error),
    #[error("package `{0}` is not in the `cargo metadata` output")]
    UnknownPackage(String),
    #[error("unreadable manifest: {0}")]
    Toml(#[from] toml_edit::TomlError),
    #[error("`{feature}` is not written out on the declaration of `{key}`")]
    NotDeclared { key: String, feature: String },
}

/// One feature a package writes out on one of its normal dependencies.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DepFeature {
    /// The dependency's package name.
    pub package: String,
    /// What the manifest calls it: the rename, else the package name.
    pub key: String,
    pub feature: String,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    rename: Option<String>,
    /// `null` for a normal dependency, else `dev` or `build`.
    kind: Option<String>,
    features: Vec<String>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

/// The features `package` writes out on its normal dependencies, in `cargo metadata` output.
///
/// Dev and build dependencies are left out: they are not part of the build being measured.
/// Cargo, not this crate, says what is declared, so renames and target-specific tables
/// need no handling of their own. A dependency declared twice (for several targets) lists a
/// feature once.
///
/// # Errors
/// Fails when the output is unreadable or does not list `package`.
pub fn parse_candidates(json: &str, package: &str) -> Result<Vec<DepFeature>, Error> {
    let metadata: Metadata = serde_json::from_str(json)?;
    let chosen = metadata
        .packages
        .into_iter()
        .find(|p| p.name == package)
        .ok_or_else(|| Error::UnknownPackage(package.to_owned()))?;
    let mut found: Vec<DepFeature> = chosen
        .dependencies
        .into_iter()
        .filter(|d| d.kind.is_none())
        .flat_map(|d| {
            let key = d.rename.unwrap_or_else(|| d.name.clone());
            d.features.into_iter().map(move |feature| DepFeature {
                package: d.name.clone(),
                key: key.clone(),
                feature,
            })
        })
        .collect();
    found.sort();
    found.dedup();
    Ok(found)
}

impl DepFeature {
    /// `key/feature`, the way cargo itself names a feature of a dependency.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}/{}", self.key, self.feature)
    }
}

/// Where a feature was written out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// On the member's own declaration.
    Member,
    /// In the workspace's `[workspace.dependencies]`, which every member inheriting the
    /// dependency shares.
    WorkspaceRoot,
}

/// The manifests after a feature was taken out.
#[derive(Debug, PartialEq, Eq)]
pub struct Removal {
    pub member: String,
    /// The workspace root manifest, when it had to change and is not the member's own file.
    pub root: Option<String>,
    pub places: Vec<Place>,
}

/// Removes `feature` from every declaration of `key` in `member`: `[dependencies]` and each
/// `[target.*.dependencies]`, whichever way the entry is written (inline table,
/// `[dependencies.key]`, dotted keys). A declaration that inherits (`workspace = true`) also
/// loses it in the root's `[workspace.dependencies]`, which `root` holds; `None` means the
/// member is the root and has that table itself.
///
/// # Errors
/// Fails when a manifest is unreadable, or the feature is written out nowhere.
pub fn remove_feature(
    member: &str,
    root: Option<&str>,
    key: &str,
    feature: &str,
) -> Result<Removal, Error> {
    let mut member_doc: DocumentMut = member.parse()?;
    let mut root_doc: Option<DocumentMut> = root.map(str::parse).transpose()?;
    let mut places = Vec::new();
    let mut inherits = false;
    for table in dependency_tables(&mut member_doc) {
        let Some(dep) = table.get_mut(key).and_then(Item::as_table_like_mut) else {
            continue;
        };
        inherits |= dep.get("workspace").and_then(Item::as_bool) == Some(true);
        if drop_feature(dep, feature) && !places.contains(&Place::Member) {
            places.push(Place::Member);
        }
    }
    if inherits {
        let target = root_doc.as_mut().unwrap_or(&mut member_doc);
        let shared = target
            .get_mut("workspace")
            .and_then(Item::as_table_like_mut)
            .and_then(|w| w.get_mut("dependencies"))
            .and_then(Item::as_table_like_mut)
            .and_then(|deps| deps.get_mut(key))
            .and_then(Item::as_table_like_mut);
        if shared.is_some_and(|dep| drop_feature(dep, feature)) {
            places.push(Place::WorkspaceRoot);
        }
    }
    if places.is_empty() {
        return Err(Error::NotDeclared {
            key: key.to_owned(),
            feature: feature.to_owned(),
        });
    }
    Ok(Removal {
        member: member_doc.to_string(),
        root: root_doc.map(|doc| doc.to_string()),
        places,
    })
}

/// `[dependencies]` and every `[target.*.dependencies]` of a manifest.
fn dependency_tables(doc: &mut DocumentMut) -> Vec<&mut dyn TableLike> {
    let mut tables: Vec<&mut dyn TableLike> = Vec::new();
    // One pass over the top level: two `get_mut` calls would borrow the document twice.
    for (name, item) in doc.as_table_mut().iter_mut() {
        match name.get() {
            "dependencies" => tables.extend(item.as_table_like_mut()),
            "target" => {
                for (_, target) in item
                    .as_table_like_mut()
                    .into_iter()
                    .flat_map(|t| t.iter_mut())
                {
                    tables.extend(
                        target
                            .get_mut("dependencies")
                            .and_then(Item::as_table_like_mut),
                    );
                }
            }
            _ => {}
        }
    }
    tables
}

/// Takes `feature` out of one declaration; an emptied `features` key goes with it. Whether a
/// feature was there is what the result says.
fn drop_feature(dep: &mut dyn TableLike, feature: &str) -> bool {
    let Some(features) = dep.get_mut("features").and_then(Item::as_array_mut) else {
        return false;
    };
    let before = features.len();
    features.retain(|f| f.as_str() != Some(feature));
    let removed = features.len() < before;
    if features.is_empty() {
        dep.remove("features");
    }
    removed
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn dep_feature(package: &str, key: &str, feature: &str) -> DepFeature {
        DepFeature {
            package: package.to_owned(),
            key: key.to_owned(),
            feature: feature.to_owned(),
        }
    }

    #[test]
    fn candidates_are_the_written_features_of_normal_dependencies_only() {
        let json = r#"{"packages":[
            {"name":"other","dependencies":[{"name":"x","rename":null,"kind":null,"features":["no"]}]},
            {"name":"app","dependencies":[
              {"name":"tokio","rename":null,"kind":null,"features":["rt","full"]},
              {"name":"serde","rename":"sd","kind":null,"features":["derive"]},
              {"name":"tokio","rename":null,"kind":null,"features":["rt"]},
              {"name":"tempfile","rename":null,"kind":"dev","features":["x"]},
              {"name":"cc","rename":null,"kind":"build","features":["y"]},
              {"name":"log","rename":null,"kind":null,"features":[]}
            ]}]}"#;

        assert_eq!(
            parse_candidates(json, "app").unwrap(),
            vec![
                dep_feature("serde", "sd", "derive"),
                dep_feature("tokio", "tokio", "full"),
                dep_feature("tokio", "tokio", "rt"),
            ]
        );
    }

    #[test]
    fn candidates_of_an_unknown_package_or_bad_json_are_errors() {
        assert!(matches!(
            parse_candidates(r#"{"packages":[]}"#, "app"),
            Err(Error::UnknownPackage(name)) if name == "app"
        ));
        assert!(parse_candidates("nope", "app").is_err());
    }

    fn removed(member: &str, key: &str, feature: &str) -> Removal {
        remove_feature(member, None, key, feature).unwrap()
    }

    #[test]
    fn a_feature_is_taken_out_of_an_inline_table_and_the_others_stay() {
        let out = removed(
            "[dependencies]\ntokio = { version = \"1\", features = [\"rt\", \"full\"] }\n",
            "tokio",
            "full",
        );

        assert_eq!(
            out.member,
            "[dependencies]\ntokio = { version = \"1\", features = [\"rt\"] }\n"
        );
        assert_eq!(out.places, vec![Place::Member]);
    }

    #[test]
    fn the_last_feature_takes_the_features_key_with_it() {
        let out = removed(
            "[dependencies]\ntokio = { version = \"1\", features = [\"full\"] }\n",
            "tokio",
            "full",
        );

        // Only the key is gone; the spacing toml_edit leaves behind is not the point.
        assert!(!out.member.contains("features"), "{}", out.member);
        assert!(out.member.contains("version = \"1\""));
    }

    #[test]
    fn the_table_and_dotted_spellings_work_too() {
        let table = removed(
            "[dependencies.tokio]\nversion = \"1\"\nfeatures = [\"rt\", \"full\"]\n",
            "tokio",
            "full",
        );
        let dotted = removed(
            "[dependencies]\ntokio.version = \"1\"\ntokio.features = [\"rt\", \"full\"]\n",
            "tokio",
            "full",
        );

        assert!(!table.member.contains("full") && table.member.contains("\"rt\""));
        assert!(!dotted.member.contains("full") && dotted.member.contains("\"rt\""));
    }

    #[test]
    fn target_specific_declarations_lose_it_as_well_as_the_plain_one() {
        let out = removed(
            "[dependencies]\ntokio = { version = \"1\", features = [\"full\"] }\n\n[target.'cfg(unix)'.dependencies]\ntokio = { version = \"1\", features = [\"full\", \"rt\"] }\n",
            "tokio",
            "full",
        );

        assert!(!out.member.contains("full"), "{}", out.member);
        assert!(out.member.contains("\"rt\""));
    }

    #[test]
    fn a_dependency_is_found_by_the_key_the_manifest_uses() {
        let out = removed(
            "[dependencies]\nsd = { package = \"serde\", version = \"1\", features = [\"derive\"] }\n",
            "sd",
            "derive",
        );

        assert!(!out.member.contains("derive"));
    }

    #[test]
    fn other_dependencies_with_the_same_feature_are_left_alone() {
        let out = removed(
            "[dependencies]\na = { version = \"1\", features = [\"std\"] }\nb = { version = \"1\", features = [\"std\"] }\n",
            "a",
            "std",
        );

        assert!(
            out.member
                .contains("b = { version = \"1\", features = [\"std\"] }")
        );
    }

    #[test]
    fn an_inheriting_member_loses_the_feature_in_the_workspace_root_too() {
        let out = remove_feature(
            "[dependencies]\ntokio = { workspace = true, features = [\"rt\"] }\n",
            Some("[workspace.dependencies]\ntokio = { version = \"1\", features = [\"full\"] }\n"),
            "tokio",
            "full",
        )
        .unwrap();

        assert_eq!(out.places, vec![Place::WorkspaceRoot]);
        let root = out.root.unwrap();
        assert!(
            !root.contains("full") && root.contains("version = \"1\""),
            "{root}"
        );
        assert!(out.member.contains("workspace = true"));
    }

    #[test]
    fn a_member_that_is_the_root_edits_its_own_workspace_table() {
        let out = remove_feature(
            "[workspace.dependencies]\ntokio = { version = \"1\", features = [\"full\"] }\n\n[dependencies]\ntokio = { workspace = true }\n",
            None,
            "tokio",
            "full",
        )
        .unwrap();

        assert_eq!(out.places, vec![Place::WorkspaceRoot]);
        assert_eq!(out.root, None);
        assert!(!out.member.contains("full"), "{}", out.member);
    }

    #[test]
    fn a_feature_written_in_both_places_is_removed_from_both() {
        let out = remove_feature(
            "[dependencies]\ntokio = { workspace = true, features = [\"full\"] }\n",
            Some("[workspace.dependencies]\ntokio = { version = \"1\", features = [\"full\"] }\n"),
            "tokio",
            "full",
        )
        .unwrap();

        assert_eq!(out.places, vec![Place::Member, Place::WorkspaceRoot]);
    }

    #[test]
    fn a_feature_that_is_not_written_out_is_an_error_not_a_silent_no_op() {
        for manifest in [
            "[dependencies]\ntokio = \"1\"\n",
            "[dependencies]\ntokio = { version = \"1\", features = [\"rt\"] }\n",
            "[dev-dependencies]\ntokio = { version = \"1\", features = [\"full\"] }\n",
            "[dependencies]\n",
        ] {
            assert!(
                matches!(
                    remove_feature(manifest, None, "tokio", "full"),
                    Err(Error::NotDeclared { .. })
                ),
                "{manifest}"
            );
        }
        assert!(matches!(
            remove_feature("not = [toml", None, "tokio", "full"),
            Err(Error::Toml(_))
        ));
    }
}
