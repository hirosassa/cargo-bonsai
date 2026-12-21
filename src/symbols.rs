//! Finds the exact (mangled) symbol names in a linked binary from a demangled query.

use std::collections::BTreeSet;

use object::{Object, ObjectSymbol};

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
}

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
}
