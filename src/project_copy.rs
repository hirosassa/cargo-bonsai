//! A throw-away copy of a project, so a manifest can be rewritten and built without the
//! user's files ever being touched.
//!
//! The copy lives in a [`tempfile::TempDir`] and is deleted when [`ProjectCopy`] is dropped.
//! A process killed by a signal never runs that drop, so its copy stays in the system's
//! temporary directory until that is cleaned.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use toml_edit::{DocumentMut, Item, TableLike, value};

/// A copy larger than this deserves a warning: every build then runs from a big tree.
pub const LARGE_COPY_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to copy the project: {0}")]
    Io(#[from] io::Error),
    #[error("`{}` is not valid TOML: {source}", path.display())]
    Manifest {
        path: PathBuf,
        source: toml_edit::TomlError,
    },
    #[error("`{}` is not inside the copied project", .0.display())]
    Outside(PathBuf),
    #[error("`{}` is not valid UTF-8", .0.display())]
    NotUtf8(PathBuf),
}

/// What a project copy holds.
#[derive(Debug)]
pub struct ProjectCopy {
    /// Held for its `Drop`, which deletes the copy.
    _dir: TempDir,
    root: PathBuf,
    original: PathBuf,
    pub files: usize,
    pub bytes: u64,
}

impl ProjectCopy {
    /// Copies the project in `original_root` (the workspace root, or the package directory
    /// of a project that is not in a workspace).
    ///
    /// A git repository is copied by `git ls-files`, so ignored build output and vendored
    /// directories (`node_modules`) stay behind; anything else, except `target/` and `.git/`.
    /// `Cargo.lock`, the toolchain file and `.cargo/` come along even when ignored: a copy
    /// without the lock would resolve afresh, and may not resolve offline at all.
    ///
    /// Every copied manifest keeps its `path` dependencies that point outside the project
    /// by turning them into absolute paths, since the copy lives elsewhere.
    ///
    /// # Errors
    /// Fails when a file cannot be read or written, or a manifest is not valid TOML.
    pub fn create(original_root: &Path) -> Result<Self, Error> {
        let original = fs::canonicalize(original_root)?;
        let dir = tempfile::tempdir()?;
        // Same last component as the original, so paths in messages stay recognisable.
        let root = dir.path().join(original.file_name().unwrap_or_default());
        fs::create_dir(&root)?;
        let mut files = 0_usize;
        let mut bytes = 0_u64;
        for relative in listing(&original)? {
            let from = original.join(&relative);
            let to = root.join(&relative);
            let (count, size) = copy_entry(&from, &to)?;
            files = files.saturating_add(count);
            bytes = bytes.saturating_add(size);
            if relative.file_name().is_some_and(|n| n == "Cargo.toml") && to.is_file() {
                let text = fs::read_to_string(&to).map_err(|e| match e.kind() {
                    io::ErrorKind::InvalidData => Error::NotUtf8(from.clone()),
                    _ => Error::Io(e),
                })?;
                let manifest_dir = from.parent().unwrap_or(&original);
                let rewritten =
                    absolutize_outside_paths(&text, manifest_dir, &original).map_err(|source| {
                        Error::Manifest {
                            path: from.clone(),
                            source,
                        }
                    })?;
                fs::write(&to, rewritten)?;
            }
        }
        Ok(Self {
            _dir: dir,
            root,
            original,
            files,
            bytes,
        })
    }

    /// The copy's root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a file of the original project is in the copy.
    ///
    /// # Errors
    /// Fails when the path does not exist or is not inside the original project.
    pub fn path_of(&self, original: &Path) -> Result<PathBuf, Error> {
        let real = fs::canonicalize(original)?;
        let relative = real
            .strip_prefix(&self.original)
            .map_err(|_| Error::Outside(real.clone()))?;
        Ok(self.root.join(relative))
    }
}

/// Files to copy, relative to `root`.
fn listing(root: &Path) -> Result<Vec<PathBuf>, io::Error> {
    let mut paths = match git_listing(root) {
        Some(paths) => paths,
        None => walk(root, root)?,
    };
    for extra in [
        "Cargo.lock",
        "rust-toolchain",
        "rust-toolchain.toml",
        ".cargo",
    ] {
        let extra = PathBuf::from(extra);
        if root.join(&extra).exists() && !paths.contains(&extra) {
            paths.push(extra);
        }
    }
    Ok(paths)
}

/// What `git` tracks or would track under `root`; `None` outside a repository or without git.
fn git_listing(root: &Path) -> Option<Vec<PathBuf>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let paths = out
        .stdout
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .filter_map(|name| std::str::from_utf8(name).ok())
        .map(PathBuf::from)
        .collect();
    Some(paths)
}

/// Every file under `dir` except `target/` at the top and `.git` anywhere.
fn walk(root: &Path, dir: &Path) -> Result<Vec<PathBuf>, io::Error> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" || (dir == root && name == "target") {
            continue;
        }
        if entry.file_type()?.is_dir() {
            found.extend(walk(root, &path)?);
        } else if let Ok(relative) = path.strip_prefix(root) {
            found.push(relative.to_path_buf());
        }
    }
    Ok(found)
}

/// Copies a file, or a whole directory (a git submodule, `.cargo/`); returns files and bytes.
/// A path that no longer exists (tracked but deleted) is skipped.
fn copy_entry(from: &Path, to: &Path) -> Result<(usize, u64), io::Error> {
    let Ok(metadata) = fs::metadata(from) else {
        return Ok((0, 0));
    };
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    if metadata.is_dir() {
        fs::create_dir_all(to)?;
        let (mut files, mut bytes) = (0_usize, 0_u64);
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if entry.file_name() == ".git" {
                continue;
            }
            let (f, b) = copy_entry(&entry.path(), &to.join(entry.file_name()))?;
            files = files.saturating_add(f);
            bytes = bytes.saturating_add(b);
        }
        return Ok((files, bytes));
    }
    Ok((1, fs::copy(from, to)?))
}

/// `path` with `.` and `..` resolved by name, without looking at the file system.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                // `/..` is `/`; a relative path keeps the `..` it cannot resolve.
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other),
        }
    }
    out
}

/// Rewrites the `path` of every dependency that points outside `root` into an absolute
/// path; `manifest_dir` is where the manifest originally was. Paths inside `root` stay
/// relative, since the copy has them too (and must use its own, edited, files).
///
/// Covers `[dependencies]` and its dev/build/target forms, `[workspace.dependencies]`,
/// `[patch]` and `[replace]`.
///
/// # Errors
/// Fails when `manifest` is not valid TOML.
pub fn absolutize_outside_paths(
    manifest: &str,
    manifest_dir: &Path,
    root: &Path,
) -> Result<String, toml_edit::TomlError> {
    let mut doc: DocumentMut = manifest.parse()?;
    let mut fix = |table: &mut dyn TableLike| {
        for (_, entry) in table.iter_mut() {
            let Some(dep) = entry.as_table_like_mut() else {
                continue;
            };
            let Some(path) = dep.get_mut("path") else {
                continue;
            };
            let Some(text) = path.as_str() else { continue };
            let resolved = normalize(&manifest_dir.join(text));
            if !resolved.starts_with(root) {
                *path = value(resolved.to_string_lossy().into_owned());
            }
        }
    };
    for (name, item) in doc.as_table_mut().iter_mut() {
        match name.get() {
            "dependencies" | "dev-dependencies" | "build-dependencies" | "replace" => {
                visit(item, &mut fix);
            }
            "target" => {
                for (_, target) in item
                    .as_table_like_mut()
                    .into_iter()
                    .flat_map(|t| t.iter_mut())
                {
                    for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
                        if let Some(deps) = target.get_mut(kind) {
                            visit(deps, &mut fix);
                        }
                    }
                }
            }
            "workspace" => {
                if let Some(deps) = item
                    .as_table_like_mut()
                    .and_then(|w| w.get_mut("dependencies"))
                {
                    visit(deps, &mut fix);
                }
            }
            "patch" => {
                for (_, source) in item
                    .as_table_like_mut()
                    .into_iter()
                    .flat_map(|t| t.iter_mut())
                {
                    visit(source, &mut fix);
                }
            }
            _ => {}
        }
    }
    Ok(doc.to_string())
}

fn visit(item: &mut Item, fix: &mut impl FnMut(&mut dyn TableLike)) {
    if let Some(table) = item.as_table_like_mut() {
        fix(table);
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn rewrite(manifest: &str) -> String {
        absolutize_outside_paths(manifest, Path::new("/proj/app"), Path::new("/proj")).unwrap()
    }

    #[test]
    fn a_path_outside_the_project_becomes_absolute_and_one_inside_stays() {
        let out = rewrite(
            "[dependencies]\nout = { path = \"../../elsewhere/out\" }\nin = { path = \"../lib\" }\nreg = \"1\"\n",
        );

        assert!(out.contains("path = \"/elsewhere/out\""), "{out}");
        assert!(out.contains("path = \"../lib\""), "{out}");
        assert!(out.contains("reg = \"1\""));
    }

    #[test]
    fn every_section_that_can_hold_a_path_is_covered() {
        let out = rewrite(
            "[dev-dependencies]\na = { path = \"../../o/a\" }\n\n[build-dependencies.b]\npath = \"../../o/b\"\n\n[target.'cfg(unix)'.dependencies]\nc = { path = \"../../o/c\" }\n\n[workspace.dependencies]\nd = { path = \"../../o/d\" }\n\n[patch.crates-io]\ne = { path = \"../../o/e\" }\n\n[replace]\n\"f:1.0.0\" = { path = \"../../o/f\" }\n",
        );

        for name in ["a", "b", "c", "d", "e", "f"] {
            assert!(
                out.contains(&format!("path = \"/o/{name}\"")),
                "{name}: {out}"
            );
        }
    }

    #[test]
    fn paths_are_judged_by_where_the_manifest_was_not_by_the_copy() {
        let out = absolutize_outside_paths(
            "[dependencies]\nx = { path = \"../x\" }\n",
            Path::new("/proj"),
            Path::new("/proj"),
        )
        .unwrap();

        assert!(out.contains("path = \"/x\""), "{out}");
    }

    #[test]
    fn a_manifest_that_is_not_toml_is_an_error() {
        assert!(absolutize_outside_paths("x = [", Path::new("/p"), Path::new("/p")).is_err());
    }

    #[test]
    fn dots_are_resolved_by_name() {
        assert_eq!(
            normalize(Path::new("/a/b/../c/./d")),
            PathBuf::from("/a/c/d")
        );
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn files_under(dir: &Path) -> Vec<String> {
        let mut found: Vec<String> = walk(dir, dir)
            .unwrap()
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn outside_git_everything_but_target_and_git_is_copied() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        write(&root.join("Cargo.toml"), "[package]\nname = \"p\"\n");
        write(&root.join("src/lib.rs"), "");
        write(&root.join("target/debug/x"), "build output");
        write(&root.join("sub/target/keep"), "");
        write(&root.join(".git/HEAD"), "");

        let copy = ProjectCopy::create(&root).unwrap();

        assert_eq!(
            files_under(copy.root()),
            vec!["Cargo.toml", "src/lib.rs", "sub/target/keep"]
        );
        assert_eq!(copy.files, 3);
    }

    #[test]
    fn in_a_git_repository_ignored_files_stay_behind_but_the_lock_comes_along() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        write(&root.join("Cargo.toml"), "[package]\nname = \"p\"\n");
        write(&root.join("Cargo.lock"), "# lock\n");
        write(&root.join("src/lib.rs"), "");
        write(&root.join("node_modules/big/file"), "");
        write(&root.join("untracked.rs"), "");
        write(&root.join(".cargo/config.toml"), "");
        write(
            &root.join(".gitignore"),
            "node_modules\nCargo.lock\n.cargo\n",
        );
        let init = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(init.success());

        let copy = ProjectCopy::create(&root).unwrap();

        assert_eq!(
            files_under(copy.root()),
            vec![
                ".cargo/config.toml",
                ".gitignore",
                "Cargo.lock",
                "Cargo.toml",
                "src/lib.rs",
                "untracked.rs"
            ]
        );
    }

    #[test]
    fn the_copy_goes_away_with_the_value_and_the_original_is_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let manifest = "[package]\nname = \"p\"\n\n[dependencies]\nx = { path = \"../x\" }\n";
        write(&root.join("Cargo.toml"), manifest);
        let copy = ProjectCopy::create(&root).unwrap();
        let copied_root = copy.root().to_path_buf();
        let copied = fs::read_to_string(copied_root.join("Cargo.toml")).unwrap();

        drop(copy);

        assert!(!copied_root.exists());
        let outside = fs::canonicalize(dir.path()).unwrap().join("x");
        assert!(
            copied.contains(&format!("path = \"{}\"", outside.display())),
            "{copied}"
        );
        assert_eq!(
            fs::read_to_string(root.join("Cargo.toml")).unwrap(),
            manifest
        );
    }

    #[test]
    fn a_path_of_the_original_maps_into_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        write(&root.join("app/Cargo.toml"), "[package]\nname = \"app\"\n");
        let copy = ProjectCopy::create(&root).unwrap();

        let mapped = copy.path_of(&root.join("app/Cargo.toml")).unwrap();

        assert_eq!(mapped, copy.root().join("app/Cargo.toml"));
        assert!(mapped.is_file());
        assert!(matches!(copy.path_of(dir.path()), Err(Error::Outside(_))));
    }

    #[test]
    fn leading_parent_components_that_cannot_be_resolved_are_kept() {
        assert_eq!(
            normalize(Path::new("../../a/./b/../c")),
            PathBuf::from("../../a/c")
        );
    }

    #[test]
    fn a_tracked_but_deleted_path_is_skipped_without_creating_anything() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("out/gone.rs");

        let copied = copy_entry(&dir.path().join("gone.rs"), &to).unwrap();

        assert_eq!(copied, (0, 0));
        assert!(!dir.path().join("out").exists());
    }

    #[test]
    fn a_copied_directory_counts_its_files_and_leaves_nested_git_dirs_behind() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("sub/a.txt"), "abc");
        write(&dir.path().join("sub/deep/b.txt"), "de");
        write(&dir.path().join("sub/.git/HEAD"), "ref");

        let copied = copy_entry(&dir.path().join("sub"), &dir.path().join("copy")).unwrap();

        assert_eq!(copied, (2, 5));
        assert!(dir.path().join("copy/deep/b.txt").is_file());
        assert!(!dir.path().join("copy/.git").exists());
    }

    #[test]
    fn a_manifest_that_is_not_utf8_is_reported_as_such() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("Cargo.toml"), [0xff, 0xfe, 0x00]).unwrap();

        let err = ProjectCopy::create(&root).unwrap_err();

        assert!(
            matches!(err, Error::NotUtf8(ref p) if p.ends_with("Cargo.toml")),
            "{err}"
        );
    }

    #[test]
    fn a_manifest_that_is_not_toml_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        write(&root.join("member/Cargo.toml"), "x = [");

        let err = ProjectCopy::create(&root).unwrap_err();

        assert!(
            matches!(err, Error::Manifest { ref path, .. } if path.ends_with("member/Cargo.toml")),
            "{err}"
        );
    }

    #[test]
    fn parent_of_the_root_stays_the_root() {
        assert_eq!(normalize(Path::new("/../a")), PathBuf::from("/a"));
    }

    #[test]
    fn a_tracked_lock_is_listed_once_so_the_file_count_is_not_inflated() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        write(&root.join("Cargo.toml"), "[package]\nname = \"p\"\n");
        write(&root.join("Cargo.lock"), "# lock\n");
        for args in [vec!["init", "-q"], vec!["add", "."]] {
            let status = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }

        let copy = ProjectCopy::create(&root).unwrap();

        assert_eq!(copy.files, 2);
    }
}
