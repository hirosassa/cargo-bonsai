//! Access to `cargo metadata`.

use std::path::Path;

use cargo_metadata::{Metadata, MetadataCommand};

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("failed to run `cargo metadata`: {0}")]
    Cargo(#[from] cargo_metadata::Error),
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
