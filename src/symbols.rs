//! Finds the exact (mangled) symbol names in a linked binary from a demangled query.

use std::collections::{BTreeMap, BTreeSet};

use object::{Object, ObjectSection, ObjectSymbol};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Symbol {
    /// The name as the linker knows it; pass this to `-why_live`.
    pub name: String,
    pub demangled: String,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a readable object file: {0}")]
    Object(#[from] object::Error),
    #[error("the summed symbol sizes overflow u64")]
    Overflow,
    #[error("a symbol lies outside its section (corrupt or unsupported binary)")]
    Layout,
    #[error("the sections claim more bytes than the file holds (corrupt or unsupported binary)")]
    SectionsExceedFile,
}

/// Bucket for symbols that belong to no Rust crate (C code, compiler-generated data).
pub const OTHER: &str = "[other]";

/// Demangles a Rust symbol; `None` for anything else (C symbols, `l_anon.*`, ...).
#[must_use]
pub fn demangle(symbol: &str) -> Option<String> {
    // Mach-O prefixes every symbol with an extra underscore.
    let name = symbol
        .strip_prefix('_')
        .filter(|s| s.starts_with("_R") || s.starts_with("_ZN"))
        .unwrap_or(symbol);
    rustc_demangle::try_demangle(name)
        .ok()
        .map(|d| format!("{d:#}"))
}

/// The crate a demangled symbol belongs to.
///
/// Fat LTO merges every crate into one object file, so the object name cannot tell crates
/// apart; the symbol path can. For `<Type as Trait>::f` the type's crate is used, unless the
/// type is a primitive, reference, slice or `dyn` (no path), in which case the trait's is.
#[must_use]
pub fn crate_of(demangled: &str) -> Option<String> {
    let path = demangled.strip_prefix('<').unwrap_or(demangled);
    let (self_type, trait_part) = match path.split_once(" as ") {
        Some((ty, rest)) => (ty, Some(rest)),
        None => (path, None),
    };
    let self_type = self_type
        .trim_start_matches(['&', '*'])
        .trim_start_matches("mut ");
    let self_type = self_type.strip_prefix("dyn ").unwrap_or(self_type);
    let chosen = if self_type.contains("::") {
        self_type
    } else {
        trait_part.unwrap_or(self_type)
    };
    let first = chosen.split("::").next()?;
    let first = first
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()?;
    (!first.is_empty()).then(|| first.to_owned())
}

/// A linker-reported symbol, demangled, with the crate it belongs to (when it has a path).
#[must_use]
pub fn name_and_crate(symbol: &str) -> (String, Option<String>) {
    // lld prints names already demangled; Apple's `ld` prints mangled ones.
    let name = demangle(symbol).unwrap_or_else(|| symbol.to_owned());
    let krate = name.contains("::").then(|| crate_of(&name)).flatten();
    (name, krate)
}

/// Defined symbols of `binary` whose demangled name contains `query`.
///
/// # Errors
/// Fails when `binary` is not a recognised object file.
pub fn find(binary: &[u8], query: &str) -> Result<Vec<Symbol>, Error> {
    let file = object::File::parse(binary)?;
    let found: BTreeSet<Symbol> = file
        .symbols()
        .filter(ObjectSymbol::is_definition)
        // Rust symbols are ASCII, so a name that is not valid UTF-8 cannot be one.
        .filter_map(|s| s.name().ok().map(str::to_owned))
        .filter_map(|name| {
            let demangled = demangle(&name)?;
            demangled
                .contains(query)
                .then_some(Symbol { name, demangled })
        })
        .collect();
    Ok(found.into_iter().collect())
}

/// Whether `section` describes the program (DWARF, `.debug_gdb_scripts`) instead of being part of it.
fn is_debug_section<'data>(section: &impl ObjectSection<'data>) -> Result<bool, Error> {
    // rustc marks its gdb-script section as loadable, so the kind alone does not say.
    Ok(section.kind() == object::SectionKind::Debug || section.name()?.contains("debug_"))
}

/// A defined symbol with the bytes it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Extent {
    pub name: String,
    pub address: u64,
    pub size: u64,
    /// In a `.debug_*` section: not part of the program, only of what describes it.
    pub in_debug_section: bool,
}

/// Every defined symbol of `binary` with its address and size in bytes.
///
/// Mach-O symbols carry no size, so a symbol without one extends to the next symbol in its
/// section (or the section's end). This is a heuristic, like `cargo-bloat`: inlined code is
/// charged to the symbol it was inlined into.
pub(crate) fn symbol_extents(binary: &[u8]) -> Result<Vec<Extent>, Error> {
    let file = object::File::parse(binary)?;
    // (section, address) -> (declared size, name); aliases at one address count once.
    let mut by_address = BTreeMap::new();
    for symbol in file.symbols().filter(ObjectSymbol::is_definition) {
        let Some(section) = symbol.section_index() else {
            continue;
        };
        by_address
            .entry((section.0, symbol.address()))
            .or_insert((symbol.size(), symbol.name()?.to_owned()));
    }

    let mut sized = Vec::with_capacity(by_address.len());
    let mut entries = by_address.into_iter().peekable();
    while let Some(((section, address), (declared, name))) = entries.next() {
        let size = if declared > 0 {
            declared
        } else {
            let next_in_section = entries
                .peek()
                .filter(|((next_section, _), _)| *next_section == section)
                .map(|((_, next_address), _)| *next_address);
            let section_end = {
                let section = file.section_by_index(object::SectionIndex(section))?;
                section.address().checked_add(section.size())
            };
            next_in_section
                .or(section_end)
                .and_then(|end| end.checked_sub(address))
                .ok_or(Error::Layout)?
        };
        let in_debug_section =
            is_debug_section(&file.section_by_index(object::SectionIndex(section))?)?;
        sized.push(Extent {
            name,
            address,
            size,
            in_debug_section,
        });
    }
    Ok(sized)
}

fn symbol_sizes(binary: &[u8]) -> Result<Vec<(String, u64)>, Error> {
    Ok(symbol_extents(binary)?
        .into_iter()
        .map(|e| (e.name, e.size))
        .collect())
}

fn add(sizes: &mut BTreeMap<String, u64>, key: String, size: u64) -> Result<(), Error> {
    let total = sizes.entry(key).or_default();
    *total = total.checked_add(size).ok_or(Error::Overflow)?;
    Ok(())
}

/// Bytes of defined symbols per crate (crate names use `_`, not `-`).
///
/// # Errors
/// Fails when `binary` is not a recognised object file or the totals overflow.
pub fn sizes_by_crate(binary: &[u8]) -> Result<BTreeMap<String, u64>, Error> {
    let mut sizes = BTreeMap::new();
    for (name, size) in symbol_sizes(binary)? {
        let owner = demangle(&name)
            .and_then(|d| crate_of(&d))
            .unwrap_or_else(|| OTHER.to_owned());
        add(&mut sizes, owner, size)?;
    }
    Ok(sizes)
}

/// What the file is made of, by section, so that the rows add up to the file's size.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SectionSizes {
    /// Sections with the same name (Mach-O `__const` in `__TEXT` and `__DATA_CONST`) summed,
    /// largest first. Debug sections and sections without file contents (`.bss`) are not here.
    pub rows: Vec<(String, u64)>,
    /// All debug sections together.
    pub debug: u64,
    /// What no section covers: headers, padding and, on macOS, the symbol and string tables
    /// (ELF lists `.symtab` and `.strtab` as sections of their own).
    pub other: u64,
    /// The size of the file.
    pub total: u64,
}

/// A section that is large enough to be worth a second look at the build profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionHint {
    /// Unwind tables (`.eh_frame` / `__eh_frame`).
    UnwindTables,
    DebugInfo,
}

impl SectionHint {
    /// A pointer, not a verdict: each setting changes behaviour, not only size.
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::UnwindTables => {
                "Unwind tables (.eh_frame) are a tenth or more of the file. `panic = \"abort\"` in the profile may shrink them, but it changes how panics behave, so check that first."
            }
            Self::DebugInfo => {
                "Debug info is a tenth or more of the file. `strip` or a lower `debug` level in the profile may shrink it; a release binary you ship rarely needs it."
            }
        }
    }
}

impl SectionSizes {
    /// Whether `bytes` is at least a tenth of the file.
    fn is_large(&self, bytes: u64) -> bool {
        bytes.saturating_mul(10) >= self.total && bytes > 0
    }

    /// Profile settings worth reviewing, when the sections they affect are large.
    #[must_use]
    pub fn hints(&self) -> Vec<SectionHint> {
        let unwind: u64 = self
            .rows
            .iter()
            .filter(|(name, _)| name.trim_start_matches(['.', '_']).starts_with("eh_frame"))
            .map(|(_, bytes)| *bytes)
            .fold(0, u64::saturating_add);
        let mut hints = Vec::new();
        if self.is_large(unwind) {
            hints.push(SectionHint::UnwindTables);
        }
        if self.is_large(self.debug) {
            hints.push(SectionHint::DebugInfo);
        }
        hints
    }
}

/// Bytes of `binary` per section; the rows, the debug sections and `other` sum to its size.
///
/// # Errors
/// Fails when `binary` is not a recognised object file, the totals overflow, or its sections
/// overlap so that they claim more than the file holds.
pub fn sizes_by_section(binary: &[u8]) -> Result<SectionSizes, Error> {
    let file = object::File::parse(binary)?;
    let mut by_name = BTreeMap::new();
    let mut debug = 0u64;
    for section in file.sections() {
        // Zero-fill sections (`.bss`) take no room in the file.
        let Some((_, size)) = section.file_range() else {
            continue;
        };
        if is_debug_section(&section)? {
            debug = debug.checked_add(size).ok_or(Error::Overflow)?;
        } else {
            add(&mut by_name, section.name()?.to_owned(), size)?;
        }
    }
    let total = u64::try_from(binary.len()).map_err(|_| Error::Overflow)?;
    let covered = by_name
        .values()
        .try_fold(debug, |sum, bytes| sum.checked_add(*bytes))
        .ok_or(Error::Overflow)?;
    let other = total
        .checked_sub(covered)
        .ok_or(Error::SectionsExceedFile)?;
    let mut rows: Vec<(String, u64)> = by_name.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(SectionSizes {
        rows,
        debug,
        other,
        total,
    })
}

/// Removes generic arguments (`Vec<T>::push`, `drop_in_place::<T>`) but keeps the `<T as Trait>`
/// of qualified paths, so every instantiation of one function maps to the same string.
#[must_use]
pub fn strip_generics(demangled: &str) -> String {
    let mut out = String::with_capacity(demangled.len());
    // One entry per open `<`: true for generic arguments (dropped), false for `<T as Trait>`.
    let mut open: Vec<bool> = Vec::new();
    let mut previous = None;
    for c in demangled.chars() {
        let dropping = open.iter().any(|generic| *generic);
        match c {
            '<' => {
                let generic =
                    previous.is_some_and(|p: char| p.is_alphanumeric() || p == '_' || p == ':');
                if generic && !dropping {
                    // `f::<T>`: the turbofish separator goes with the arguments.
                    if out.ends_with("::") {
                        out.truncate(out.len().saturating_sub(2));
                    }
                } else if !dropping {
                    out.push(c);
                }
                open.push(generic);
            }
            // `->` of fn-pointer types is no bracket.
            '>' if previous != Some('-') && !open.is_empty() => {
                if open.pop() == Some(false) && !dropping {
                    out.push(c);
                }
            }
            _ if !dropping => out.push(c),
            _ => {}
        }
        previous = Some(c);
    }
    out
}

/// Names the compiler-support library defines without a Rust path (`memcpy`, `__udivti3`, ...).
fn is_compiler_builtin(symbol: &str) -> bool {
    // Mach-O adds one more underscore to every name.
    [Some(symbol), symbol.strip_prefix('_')]
        .into_iter()
        .flatten()
        .any(|name| {
            matches!(
                name,
                "memcpy" | "memmove" | "memset" | "memcmp" | "bcmp" | "__rust_probestack"
            ) || name.starts_with("__aeabi_")
                || (name.starts_with("__")
                    && ["di3", "ti3", "sf2", "df2", "sf3", "df3", "tf3"]
                        .iter()
                        .any(|suffix| name.ends_with(suffix)))
        })
}

/// The module a symbol lives in: its path without generics, cut to `depth` segments and
/// never including the function name (`core::fmt::write` at depth 2 is `core::fmt`).
///
/// Symbols without a Rust path land in `compiler_builtins` when they are one of its
/// well-known names, otherwise in [`OTHER`].
#[must_use]
pub fn module_of(symbol: &str, depth: usize) -> String {
    let Some(demangled) = demangle(symbol) else {
        return if is_compiler_builtin(symbol) {
            "compiler_builtins".to_owned()
        } else {
            OTHER.to_owned()
        };
    };
    let Some(krate) = crate_of(&demangled) else {
        return OTHER.to_owned();
    };
    // The path `crate_of` picked the crate from, so type and trait impls follow the type.
    let stripped = strip_generics(&demangled);
    let path = stripped.strip_prefix('<').unwrap_or(&stripped);
    let path = path.split(" as ").next().unwrap_or(path);
    let segments: Vec<&str> = path.split("::").collect();
    let (_, modules) = segments.split_last().unwrap_or((&"", &[]));
    let keep = depth.max(1).min(modules.len().max(1));
    let joined = modules
        .iter()
        .take(keep)
        .copied()
        .collect::<Vec<_>>()
        .join("::");
    if joined.starts_with(&krate) {
        joined
    } else {
        krate
    }
}

/// Bytes of defined symbols per module, `depth` path segments deep (crate included), with
/// `core`, `alloc` and `compiler_builtins` as buckets of their own.
///
/// # Errors
/// Fails when `binary` is not a recognised object file or the totals overflow.
pub fn sizes_by_module(binary: &[u8], depth: usize) -> Result<BTreeMap<String, u64>, Error> {
    let mut sizes = BTreeMap::new();
    for (name, size) in symbol_sizes(binary)? {
        add(&mut sizes, module_of(&name, depth), size)?;
    }
    Ok(sizes)
}

/// One generic function that was instantiated more than once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Duplicate {
    /// The function without its generic arguments.
    pub function: String,
    pub instances: usize,
    /// Sum of all instances' sizes.
    pub bytes: u64,
}

/// Functions present in several monomorphized copies, largest total first.
///
/// # Errors
/// Fails when `binary` is not a recognised object file or the totals overflow.
pub fn duplicates(binary: &[u8]) -> Result<Vec<Duplicate>, Error> {
    let mut groups: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    for (name, size) in symbol_sizes(binary)? {
        let Some(demangled) = demangle(&name).filter(|d| d.contains("::")) else {
            continue;
        };
        let group = groups.entry(strip_generics(&demangled)).or_default();
        group.0 = group.0.saturating_add(1);
        group.1 = group.1.checked_add(size).ok_or(Error::Overflow)?;
    }
    let mut found: Vec<Duplicate> = groups
        .into_iter()
        .filter(|(_, (instances, _))| *instances > 1)
        .map(|(function, (instances, bytes))| Duplicate {
            function,
            instances,
            bytes,
        })
        .collect();
    found.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.function.cmp(&b.function))
    });
    Ok(found)
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PickError {
    #[error("no symbol in the binary matches `{0}` (it may have been inlined or stripped)")]
    NoMatch(String),
    #[error("`{query}` matches {count} symbols; narrow it down. Some of them:\n{examples}")]
    Ambiguous {
        query: String,
        count: usize,
        examples: String,
    },
}

/// The one symbol the user means: the only match, or the only one whose whole demangled
/// name equals `query`.
///
/// # Errors
/// Fails when nothing matches, or several candidates remain.
pub fn pick(found: Vec<Symbol>, query: &str) -> Result<Symbol, PickError> {
    if let [only] = found
        .iter()
        .filter(|s| s.demangled == query)
        .collect::<Vec<_>>()
        .as_slice()
    {
        return Ok((*only).clone());
    }
    let mut all = found;
    all.sort();
    match all.as_slice() {
        [] => Err(PickError::NoMatch(query.to_owned())),
        [only] => Ok(only.clone()),
        _ => Err(PickError::Ambiguous {
            query: query.to_owned(),
            count: all.len(),
            examples: list_candidates(&all),
        }),
    }
}

/// Up to ten candidates, one per line. Identical demangled names (the same function in two
/// crate versions) are told apart by their mangled names.
fn list_candidates(all: &[Symbol]) -> String {
    all.iter()
        .take(10)
        .map(|s| {
            let twins = all.iter().filter(|o| o.demangled == s.demangled).count() > 1;
            if twins {
                format!("  {}  ({})", s.demangled, s.name)
            } else {
                format!("  {}", s.demangled)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn this_binary() -> Vec<u8> {
        std::fs::read(std::env::current_exe().unwrap()).unwrap()
    }

    #[test]
    fn finds_a_function_of_the_running_test_binary_by_demangled_substring() {
        let found = find(&this_binary(), "cargo_bonsai::symbols::demangle").unwrap();

        assert!(
            found
                .iter()
                .any(|s| s.demangled.contains("cargo_bonsai::symbols::demangle")),
            "{found:?}"
        );
        // The returned name round-trips through the demangler.
        let first = found.first().unwrap();
        assert_eq!(
            demangle(&first.name).as_deref(),
            Some(first.demangled.as_str())
        );
    }

    #[test]
    fn sizes_the_running_test_binary_per_crate() {
        let sizes = sizes_by_crate(&this_binary()).unwrap();

        assert!(
            sizes.get("cargo_bonsai").copied().unwrap_or(0) > 0,
            "{sizes:?}"
        );
        assert!(sizes.get("std").copied().unwrap_or(0) > 0, "{sizes:?}");
        assert!(sizes.contains_key(OTHER), "{sizes:?}");
        // Gap-filling must not invent more bytes than the file holds.
        let total: u64 = sizes.values().sum();
        let file_len = u64::try_from(this_binary().len()).unwrap();
        assert!(total <= file_len.saturating_mul(4), "{total}");
    }

    #[test]
    fn sizing_garbage_is_rejected() {
        assert!(sizes_by_crate(b"definitely not an object file").is_err());
    }

    #[test]
    fn an_unknown_query_finds_nothing() {
        assert_eq!(
            find(&this_binary(), "no::such::function::anywhere").unwrap(),
            Vec::new()
        );
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(find(b"definitely not an object file", "x").is_err());
    }

    #[test]
    fn demangling_handles_the_macho_extra_underscore_and_rejects_plain_symbols() {
        assert_eq!(
            demangle("__RNvNtCslElat0oqjV8_3std5alloc8rust_oom").as_deref(),
            Some("std::alloc::rust_oom")
        );
        assert_eq!(demangle("_main"), None);
        assert_eq!(
            demangle("l_anon.d6ff487609d11c32c0000927ad67527f.423"),
            None
        );
    }

    fn sym(demangled: &str) -> Symbol {
        Symbol {
            name: format!("_{demangled}"),
            demangled: demangled.to_owned(),
        }
    }

    #[test]
    fn a_whole_name_match_beats_longer_substring_matches() {
        let found = vec![
            sym("std::alloc::rust_oom::{closure#0}"),
            sym("std::alloc::rust_oom"),
        ];

        assert_eq!(
            pick(found, "std::alloc::rust_oom").unwrap(),
            sym("std::alloc::rust_oom")
        );
    }

    #[test]
    fn the_only_match_is_taken() {
        assert_eq!(pick(vec![sym("a::b")], "b").unwrap(), sym("a::b"));
    }

    #[test]
    fn nothing_matching_is_an_error() {
        assert_eq!(
            pick(Vec::new(), "x").unwrap_err(),
            PickError::NoMatch("x".to_owned())
        );
    }

    #[test]
    fn several_candidates_are_listed_in_the_error() {
        let found = vec![sym("a::f::<u8>"), sym("a::f::<u16>")];

        let err = pick(found, "a::f").unwrap_err();

        assert_eq!(
            err,
            PickError::Ambiguous {
                query: "a::f".to_owned(),
                count: 2,
                examples: "  a::f::<u16>\n  a::f::<u8>".to_owned(),
            }
        );
    }

    #[test]
    fn crate_comes_from_the_demangled_path() {
        let of = |s: &str| crate_of(s);

        assert_eq!(of("std::alloc::rust_oom").as_deref(), Some("std"));
        assert_eq!(
            of("<rustc_demangle::v0::Printer>::print_type").as_deref(),
            Some("rustc_demangle")
        );
        assert_eq!(
            of("<alloc::string::String as core::fmt::Write>::write_str").as_deref(),
            Some("alloc")
        );
        assert_eq!(of("dep::gen::<u8>").as_deref(), Some("dep"));
        assert_eq!(of("app::main::{closure#0}").as_deref(), Some("app"));
    }

    #[test]
    fn a_pathless_self_type_falls_back_to_the_traits_crate() {
        let of = |s: &str| crate_of(s);

        assert_eq!(of("<u8 as dep::T>::go").as_deref(), Some("dep"));
        assert_eq!(
            of("<&str as core::fmt::Display>::fmt").as_deref(),
            Some("core")
        );
        assert_eq!(
            of("<dyn core::any::Any>::is::<u8>").as_deref(),
            Some("core")
        );
        assert_eq!(of("<[u8]>::to_vec"), None);
    }

    #[test]
    fn twins_with_one_demangled_name_are_told_apart_by_mangled_name() {
        let twin = |name: &str| Symbol {
            name: name.to_owned(),
            demangled: "dep::marker_fn".to_owned(),
        };

        let err = pick(vec![twin("_Ra"), twin("_Rb")], "dep::marker_fn").unwrap_err();

        assert_eq!(
            err,
            PickError::Ambiguous {
                query: "dep::marker_fn".to_owned(),
                count: 2,
                examples: "  dep::marker_fn  (_Ra)\n  dep::marker_fn  (_Rb)".to_owned(),
            }
        );
    }

    #[test]
    fn name_and_crate_demangles_mangled_and_keeps_plain_names() {
        assert_eq!(
            name_and_crate("__RNvNtCslElat0oqjV8_3std5alloc8rust_oom"),
            ("std::alloc::rust_oom".to_owned(), Some("std".to_owned()))
        );
        assert_eq!(name_and_crate("_main"), ("_main".to_owned(), None));
        assert_eq!(
            name_and_crate("tokio::runtime::spawn"),
            ("tokio::runtime::spawn".to_owned(), Some("tokio".to_owned()))
        );
    }

    #[test]
    fn strip_generics_unifies_instantiations_but_keeps_qualified_paths() {
        for (input, expected) in [
            ("alloc::vec::Vec<u8>::push", "alloc::vec::Vec::push"),
            (
                "alloc::vec::Vec<alloc::vec::Vec<u8>>::push",
                "alloc::vec::Vec::push",
            ),
            (
                "core::ptr::drop_in_place::<alloc::string::String>",
                "core::ptr::drop_in_place",
            ),
            (
                "<alloc::vec::Vec<T> as core::ops::drop::Drop>::drop",
                "<alloc::vec::Vec as core::ops::drop::Drop>::drop",
            ),
            (
                "core::ops::function::FnOnce::call_once<fn(u8) -> u8>",
                "core::ops::function::FnOnce::call_once",
            ),
            ("plain::path", "plain::path"),
        ] {
            assert_eq!(strip_generics(input), expected, "{input}");
        }
    }

    #[test]
    fn module_of_cuts_to_depth_and_never_includes_the_function() {
        let mangled = |p: &str| format!("_ZN{p}17h0123456789abcdefE");
        let core_fmt = mangled("4core3fmt5write");
        assert_eq!(module_of(&core_fmt, 2), "core::fmt");
        assert_eq!(module_of(&core_fmt, 1), "core");
        // Deeper than the path: stops before the function name.
        assert_eq!(module_of(&core_fmt, 5), "core::fmt");
        let vec_push = mangled("5alloc3vec12Vec$LT$T$GT$4push");
        assert_eq!(module_of(&vec_push, 3), "alloc::vec::Vec");
    }

    #[test]
    fn module_of_gives_compiler_builtins_their_own_bucket() {
        for name in [
            "memcpy",
            "_memcpy",
            "__udivti3",
            "__aeabi_memcpy",
            "__rust_probestack",
        ] {
            assert_eq!(module_of(name, 2), "compiler_builtins", "{name}");
        }
        assert_eq!(module_of("some_c_function", 2), OTHER);
    }

    #[test]
    fn module_sizes_add_up_to_the_crate_sizes() {
        let binary = this_binary();

        let modules = sizes_by_module(&binary, 2).unwrap();
        let crates = sizes_by_crate(&binary).unwrap();

        let total = |m: &BTreeMap<String, u64>| m.values().sum::<u64>();
        assert_eq!(total(&modules), total(&crates));
        assert!(
            modules.contains_key("core::fmt"),
            "{:?}",
            modules.keys().take(30).collect::<Vec<_>>()
        );
        assert!(modules.keys().any(|k| k.starts_with("cargo_bonsai::")));
    }

    #[test]
    fn duplicates_finds_generic_functions_instantiated_repeatedly() {
        let found = duplicates(&this_binary()).unwrap();

        assert!(found.iter().all(|d| d.instances > 1));
        assert!(found.is_sorted_by(|a, b| a.bytes >= b.bytes));
        assert!(
            found
                .iter()
                .any(|d| d.function.contains("drop_glue") || d.function.contains("drop_in_place")),
            "{:?}",
            found.iter().take(5).collect::<Vec<_>>()
        );
    }

    #[test]
    fn section_rows_debug_and_other_add_up_to_the_file_size() {
        let binary = this_binary();

        let sections = sizes_by_section(&binary).unwrap();

        let sum: u64 =
            sections.rows.iter().map(|(_, b)| b).sum::<u64>() + sections.debug + sections.other;
        assert_eq!(sum, sections.total);
        assert_eq!(sections.total, u64::try_from(binary.len()).unwrap());
        assert!(sections.rows.is_sorted_by(|a, b| a.1 >= b.1));
        assert!(
            sections
                .rows
                .iter()
                .any(|(n, _)| n == ".text" || n == "__text"),
            "{:?}",
            sections.rows
        );
        assert!(sections.rows.iter().all(|(n, _)| !n.contains("debug_")));
        let mut names: Vec<_> = sections.rows.iter().map(|(n, _)| n).collect();
        names.dedup();
        assert_eq!(
            names.len(),
            sections.rows.len(),
            "same-named sections are summed"
        );
    }

    #[test]
    fn a_file_that_is_not_an_object_is_an_error() {
        assert!(sizes_by_section(b"not an object file").is_err());
    }

    fn sections(rows: &[(&str, u64)], debug: u64, total: u64) -> SectionSizes {
        SectionSizes {
            rows: rows.iter().map(|(n, b)| ((*n).to_owned(), *b)).collect(),
            debug,
            other: 0,
            total,
        }
    }

    #[test]
    fn large_unwind_tables_and_debug_info_each_give_a_hint_in_either_format() {
        for eh in [".eh_frame", "__eh_frame"] {
            let found = sections(&[(".text", 700), (eh, 100)], 100, 1000).hints();
            assert_eq!(
                found,
                [SectionHint::UnwindTables, SectionHint::DebugInfo],
                "{eh}"
            );
        }
    }

    #[test]
    fn small_sections_give_no_hint() {
        assert_eq!(
            sections(&[(".text", 900), (".eh_frame", 99)], 99, 1000).hints(),
            Vec::new()
        );
        assert_eq!(sections(&[], 0, 0).hints(), Vec::new());
    }

    #[test]
    fn hint_texts_point_at_the_settings_without_promising_a_saving() {
        assert!(SectionHint::UnwindTables.text().contains("panic"));
        assert!(SectionHint::DebugInfo.text().contains("strip"));
        assert!(SectionHint::DebugInfo.text().contains("may"));
    }
}
