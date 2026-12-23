//! Builds of a project with one dependency feature taken out of its manifest.
//!
//! Every edit is made to a [`ProjectCopy`]; the user's manifests are only read. A session
//! holds the copy and puts the edited manifests back after each build, so the next one starts
//! from the original text again.

use std::fs;
use std::io;
use std::path::PathBuf;

use crate::cargo_metadata::OwnFeatures;
use crate::dep_features::{self, DepFeature, Place, Removal};
use crate::project_copy::{self, ProjectCopy};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Copy(#[from] project_copy::Error),
    #[error("failed to read or write a manifest of the copy: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Edit(#[from] dep_features::Error),
}

pub struct Session {
    copy: ProjectCopy,
    member: PathBuf,
    member_text: String,
    /// The workspace root manifest, when it is a different file from the member's.
    root: Option<(PathBuf, String)>,
}

impl Session {
    /// Copies the project `own` belongs to.
    ///
    /// # Errors
    /// Fails when the copy cannot be made or its manifests cannot be read.
    pub fn open(own: &OwnFeatures) -> Result<Self, Error> {
        let copy = ProjectCopy::create(std::path::Path::new(&own.workspace_root))?;
        let member = copy.path_of(std::path::Path::new(&own.manifest_path))?;
        let member_text = fs::read_to_string(&member)?;
        let root_path = copy.root().join("Cargo.toml");
        let root = if root_path == member {
            None
        } else {
            let text = fs::read_to_string(&root_path)?;
            Some((root_path, text))
        };
        Ok(Self {
            copy,
            member,
            member_text,
            root,
        })
    }

    /// The copy, for its size.
    #[must_use]
    pub fn copy(&self) -> &ProjectCopy {
        &self.copy
    }

    /// The member's manifest inside the copy: what every build is pointed at.
    #[must_use]
    pub fn manifest_path(&self) -> &std::path::Path {
        &self.member
    }

    /// Takes `dep` out of the copy's manifests and says where it was written.
    ///
    /// # Errors
    /// Fails when the feature is not written out in the manifests, or the copy cannot be
    /// written.
    pub fn remove(&self, dep: &DepFeature) -> Result<Vec<Place>, Error> {
        let removal: Removal = dep_features::remove_feature(
            &self.member_text,
            self.root.as_ref().map(|(_, text)| text.as_str()),
            &dep.key,
            &dep.feature,
        )?;
        fs::write(&self.member, &removal.member)?;
        if let (Some((path, _)), Some(text)) = (&self.root, &removal.root) {
            fs::write(path, text)?;
        }
        Ok(removal.places)
    }

    /// Puts the original manifests back into the copy.
    ///
    /// # Errors
    /// Fails when the copy cannot be written.
    pub fn restore(&self) -> Result<(), Error> {
        fs::write(&self.member, &self.member_text)?;
        if let Some((path, text)) = &self.root {
            fs::write(path, text)?;
        }
        Ok(())
    }
}
