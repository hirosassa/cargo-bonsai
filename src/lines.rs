//! Attributes symbol sizes to source files through the binary's DWARF line tables.
//!
//! A symbol's whole size goes to the file of its entry address, taken from the outermost
//! frame: code inlined into a function is charged to the file of the function it ended up in,
//! never to the file it was written in (so `core/iter/range.rs` does not collect what a
//! loop in your crate pulled in). Files reached by `include!` count under the included file.
//! Symbols with no line entry (data, C code, stubs) are summed apart.

use std::borrow::Cow;
use std::collections::BTreeMap;

use object::{Object, ObjectSection};

use crate::symbols::{self, symbol_extents};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Symbols(#[from] symbols::Error),
    #[error("not a readable object file: {0}")]
    Object(#[from] object::Error),
    #[error("unreadable DWARF: {0}")]
    Dwarf(#[from] gimli::Error),
    #[error(
        "the binary carries no line information, so sizes cannot be tied to source files \
         (a `[profile]` override of `debug` or `split-debuginfo` can remove it)"
    )]
    NoLineInfo,
    #[error("the summed symbol sizes overflow u64")]
    Overflow,
}

/// Bytes per source file, largest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSizes {
    /// `Some(n)`: paths deeper than `n` components are folded into their directory
    /// (`src/a/b.rs` at 2 is `src/a/`).
    pub depth: Option<usize>,
    pub rows: Vec<(String, u64)>,
    /// Symbols the line tables do not cover; counted so rows and this sum to the binary's
    /// symbol bytes.
    pub no_line_info: u64,
}

impl FileSizes {
    /// The `top` largest files, then how many files and bytes were left out.
    #[must_use]
    pub fn split_top(&self, top: usize) -> (&[(String, u64)], usize, u64) {
        let (shown, rest) = self
            .rows
            .split_at_checked(top)
            .unwrap_or((self.rows.as_slice(), &[]));
        let bytes = rest.iter().fold(0u64, |sum, (_, b)| sum.saturating_add(*b));
        (shown, rest.len(), bytes)
    }
}

/// Resolves every symbol of `binary` to a file and sums the sizes per file.
///
/// `debug` holds the DWARF when it is not in `binary` itself (a macOS `.dSYM`). Paths are
/// shown relative to the first of `roots` that contains them; see [`display_path`].
///
/// # Errors
/// Fails when an object file or its DWARF cannot be read, the totals overflow, or no symbol
/// has line information at all.
pub fn sizes_by_file(
    binary: &[u8],
    debug: Option<&[u8]>,
    roots: &[String],
    depth: Option<usize>,
) -> Result<FileSizes, Error> {
    let debug_file = object::File::parse(debug.unwrap_or(binary))?;
    let endian = if debug_file.is_little_endian() {
        gimli::RunTimeEndian::Little
    } else {
        gimli::RunTimeEndian::Big
    };
    let sections = gimli::DwarfSections::load(|id| -> Result<Cow<'_, [u8]>, gimli::Error> {
        // A section the compiler did not emit is simply empty; one that cannot be read is not.
        match debug_file.section_by_name(id.name()) {
            Some(section) => section.uncompressed_data().map_err(|_| gimli::Error::Io),
            None => Ok(Cow::Borrowed(&[])),
        }
    })?;
    let dwarf = sections.borrow(|data| gimli::EndianSlice::new(data, endian));
    let context = addr2line::Context::from_dwarf(dwarf)?;

    let mut by_file: BTreeMap<String, u64> = BTreeMap::new();
    let mut no_line_info = 0u64;
    let mut any_resolved = false;
    for extent in symbol_extents(binary)?
        .into_iter()
        .filter(|e| !e.in_debug_section)
    {
        match outermost_file(&context, extent.address) {
            Some(file) => {
                any_resolved = true;
                let key = fold(&display_path(&file, roots), depth);
                let total = by_file.entry(key).or_default();
                *total = total.checked_add(extent.size).ok_or(Error::Overflow)?;
            }
            None => {
                no_line_info = no_line_info
                    .checked_add(extent.size)
                    .ok_or(Error::Overflow)?;
            }
        }
    }
    if !any_resolved {
        return Err(Error::NoLineInfo);
    }
    let mut rows: Vec<(String, u64)> = by_file.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(FileSizes {
        depth,
        rows,
        no_line_info,
    })
}

/// The file of the function that physically contains `address` (the last frame of the
/// inline chain); `None` when the line tables say nothing about it.
fn outermost_file<R: gimli::Reader>(
    context: &addr2line::Context<R>,
    address: u64,
) -> Option<String> {
    let mut frames = context.find_frames(address).skip_all_loads().ok()?;
    let mut outermost = None;
    while let Ok(Some(frame)) = frames.next() {
        outermost = Some(frame);
    }
    outermost?.location?.file.map(str::to_owned)
}

/// A readable form of a path rustc recorded:
///
/// - `/rustc/<hash>/library/core/src/x.rs` is `library/core/src/x.rs`;
/// - registry sources are `<crate>-<version>/src/x.rs`;
/// - git checkouts are `<repo>-<hash>/<rev>/src/x.rs`;
/// - files a build script generated are `<package>/OUT_DIR/x.rs`;
/// - files under one of `roots` (the workspace) are relative to it;
/// - anything else is left as it is.
#[must_use]
pub fn display_path(raw: &str, roots: &[String]) -> String {
    let raw = &collapse_parent_dirs(raw);
    let segments: Vec<&str> = raw.split('/').collect();
    if let ["", "rustc", hash, rest @ ..] = segments.as_slice() {
        if hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return rest.join("/");
        }
    }
    // std is built with its dependencies remapped to `/cargo/registry/<hash>/<crate>/...`.
    if let ["", "cargo", "registry", _hash, rest @ ..] = segments.as_slice() {
        return rest.join("/");
    }
    for (i, window) in segments.windows(3).enumerate() {
        let after = |n: usize| segments.get(i.saturating_add(n)..).unwrap_or_default();
        match window {
            ["registry", "src", _index] => return after(3).join("/"),
            ["git", "checkouts", _repo] => return after(2).join("/"),
            _ => {}
        }
    }
    if let Some(shown) = out_dir_path(&segments) {
        return shown;
    }
    for root in roots {
        let prefix = format!("{}/", root.trim_end_matches('/'));
        if let Some(relative) = raw.strip_prefix(&prefix) {
            return relative.to_owned();
        }
    }
    raw.to_owned()
}

/// Resolves `a/b/../c` to `a/c`, which is how `include!("../x.rs")` and std's
/// `src/../../backtrace` paths are recorded. A `..` with nothing to climb out of stays.
fn collapse_parent_dirs(path: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        if segment == ".."
            && kept
                .last()
                .is_some_and(|last| !last.is_empty() && *last != "..")
        {
            kept.pop();
        } else {
            kept.push(segment);
        }
    }
    kept.join("/")
}

/// `.../build/<package>-<hash>/out/<file>` as `<package>/OUT_DIR/<file>`.
fn out_dir_path(segments: &[&str]) -> Option<String> {
    let at = segments.iter().position(|s| *s == "build")?;
    let package_dir = segments.get(at.checked_add(1)?)?;
    let after_dir = segments.get(at.checked_add(2)?)?;
    let rest = segments.get(at.checked_add(3)?..)?;
    if *after_dir != "out" || rest.is_empty() {
        return None;
    }
    let (package, hash) = package_dir.rsplit_once('-')?;
    (hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("{package}/OUT_DIR/{}", rest.join("/")))
}

/// Keeps the first `depth` components; a deeper path becomes its directory with a trailing `/`.
fn fold(path: &str, depth: Option<usize>) -> String {
    let Some(depth) = depth else {
        return path.to_owned();
    };
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() <= depth {
        return path.to_owned();
    }
    let kept: Vec<&str> = segments.into_iter().take(depth).collect();
    format!("{}/", kept.join("/"))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn roots() -> Vec<String> {
        vec!["/work/app".to_owned()]
    }

    #[test]
    fn rustc_sources_lose_the_commit_prefix() {
        let hash = "20ddd01716a87c0fcf06ae4752d85a4abc15bcdf";

        assert_eq!(
            display_path(
                &format!("/rustc/{hash}/library/core/src/iter/range.rs"),
                &roots()
            ),
            "library/core/src/iter/range.rs"
        );
    }

    #[test]
    fn a_rustc_prefix_without_a_commit_hash_is_left_alone() {
        assert_eq!(display_path("/rustc/dev/x.rs", &roots()), "/rustc/dev/x.rs");
    }

    #[test]
    fn registry_dependencies_start_at_the_crate_directory() {
        assert_eq!(
            display_path(
                "/home/u/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/serde-1.0.200/src/de/mod.rs",
                &roots()
            ),
            "serde-1.0.200/src/de/mod.rs"
        );
    }

    #[test]
    fn dependencies_vendored_into_the_standard_library_start_at_the_crate_directory() {
        assert_eq!(
            display_path(
                "/cargo/registry/25cdd57fae9f0462/gimli-0.34.0/src/read/unit.rs",
                &roots()
            ),
            "gimli-0.34.0/src/read/unit.rs"
        );
    }

    #[test]
    fn git_checkouts_start_at_the_repository_directory() {
        assert_eq!(
            display_path(
                "/home/u/.cargo/git/checkouts/foo-0123456789abcdef/abc1234/src/lib.rs",
                &roots()
            ),
            "foo-0123456789abcdef/abc1234/src/lib.rs"
        );
    }

    #[test]
    fn build_script_output_is_named_after_its_package() {
        assert_eq!(
            display_path(
                "/tmp/t/release/build/ring-0123456789abcdef/out/gen.rs",
                &roots()
            ),
            "ring/OUT_DIR/gen.rs"
        );
    }

    #[test]
    fn a_build_directory_that_is_not_build_script_output_is_not_rewritten() {
        assert_eq!(
            display_path("/x/build/tools/src/a.rs", &[]),
            "/x/build/tools/src/a.rs"
        );
    }

    #[test]
    fn workspace_files_are_relative_and_others_stay_absolute() {
        assert_eq!(
            display_path("/work/app/src/main.rs", &roots()),
            "src/main.rs"
        );
        assert_eq!(
            display_path("/elsewhere/lib/src/a.rs", &roots()),
            "/elsewhere/lib/src/a.rs"
        );
    }

    #[test]
    fn a_root_matches_only_whole_directories() {
        assert_eq!(
            display_path("/work/app2/src/main.rs", &roots()),
            "/work/app2/src/main.rs"
        );
    }

    #[test]
    fn parent_directory_hops_are_resolved_lexically() {
        let roots = roots();

        assert_eq!(display_path("/work/app/src/../gen.inc", &roots), "gen.inc");
        assert_eq!(
            display_path(
                "/rustc/20ddd01716a87c0fcf06ae4752d85a4abc15bcdf/library/std/src/../../backtrace/src/x.rs",
                &roots
            ),
            "library/backtrace/src/x.rs"
        );
        assert_eq!(display_path("../x.rs", &[]), "../x.rs");
    }

    #[test]
    fn deep_paths_fold_into_their_directory_and_short_ones_stay() {
        assert_eq!(fold("src/a/b/c.rs", Some(2)), "src/a/");
        assert_eq!(fold("src/a.rs", Some(2)), "src/a.rs");
        assert_eq!(fold("src/a/b.rs", None), "src/a/b.rs");
    }

    #[test]
    fn a_binary_without_dwarf_is_an_error_not_an_empty_table() {
        // Any object file that has symbols but no `.debug_*` sections will do: this very
        // test executable on platforms that strip debug info is not guaranteed, so build the
        // smallest ELF by hand.
        let elf = object_with_one_symbol();

        let err = sizes_by_file(&elf, None, &[], None).unwrap_err();

        assert!(matches!(err, Error::NoLineInfo), "{err:?}");
    }

    /// A relocatable ELF with a `.text` section and one global function symbol.
    fn object_with_one_symbol() -> Vec<u8> {
        use object::write::{Object as Out, Symbol, SymbolSection};
        use object::{
            Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind,
            SymbolScope,
        };
        let mut obj = Out::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
        let text = obj.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
        let offset = obj.append_section_data(text, &[0x90; 8], 1);
        obj.add_symbol(Symbol {
            name: b"f".to_vec(),
            value: offset,
            size: 8,
            kind: SymbolKind::Text,
            scope: SymbolScope::Dynamic,
            weak: false,
            section: SymbolSection::Section(text),
            flags: SymbolFlags::None,
        });
        obj.write().unwrap()
    }
}
