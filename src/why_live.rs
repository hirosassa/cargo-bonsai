//! Parses the linker's "why is this symbol live" output (Apple `ld` `-why_live`, lld
//! `--why-live`): the chains of references that keep a symbol alive.

/// One chain of references, from the queried symbol (first) to a root (last).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// Symbol names exactly as the linker prints them: mangled (Apple `ld`) or demangled (lld).
    pub symbols: Vec<String>,
    /// Why the last symbol is a root (e.g. `dont-dead-strip`), when the linker says so.
    pub reason: Option<String>,
}

/// The chain to show, and how many other chains there are.
#[must_use]
pub fn shortest(chains: &[Chain]) -> Option<(&Chain, usize)> {
    let shortest = chains.iter().min_by_key(|c| c.symbols.len())?;
    Some((shortest, chains.len().saturating_sub(1)))
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ParseError {
    #[error(
        "the linker reported no reference chain (is the symbol dead-stripped, or the name wrong?)"
    )]
    NoChain,
}

/// A `<symbol> from <object>` line; the symbol never contains whitespace.
fn link_symbol(line: &str) -> Option<&str> {
    let (symbol, _object) = line.split_once(" from ")?;
    let symbol = symbol.trim();
    (!symbol.is_empty() && !symbol.contains(char::is_whitespace) && !symbol.starts_with("ld:"))
        .then_some(symbol)
}

/// A bare lowercase word such as `initial-undef` that explains why a chain ends.
fn is_reason(line: &str) -> bool {
    line.starts_with(|c: char| c.is_ascii_lowercase())
        && line.chars().all(|c| c.is_ascii_lowercase() || c == '-')
}

/// The symbol inside an lld `<object>:(<symbol>)` item and the annotation after it, if any,
/// as in `<object>:(_start) (entry point)`.
fn lld_item(item: &str) -> Option<(&str, Option<&str>)> {
    let (_object, inner) = item.split_once(":(")?;
    let inner = inner.trim_end();
    let (symbol, note) = match inner.rfind(") (") {
        Some(end) if inner.ends_with(')') => (
            inner.get(..end)?,
            inner.get(end.checked_add(3)?..inner.len().checked_sub(1)?),
        ),
        _ => (inner.strip_suffix(')')?, None),
    };
    (!symbol.is_empty()).then_some((symbol, note))
}

/// One meaningful line of linker output.
enum Entry<'a> {
    /// lld: `live symbol: <item>` starts a chain.
    LldStart(&'a str, Option<&'a str>),
    /// lld: `>>> referenced by: <item>` continues it.
    LldNext(&'a str, Option<&'a str>),
    /// ld-prime: `<symbol> from <object>`.
    MachO(&'a str),
    Reason(&'a str),
}

fn entry(line: &str) -> Option<Entry<'_>> {
    // rustc labels each diagnostic block with the stream it came from.
    let raw = line.trim();
    let line = raw
        .strip_prefix("linker stderr:")
        .or_else(|| raw.strip_prefix("linker stdout:"))
        .unwrap_or(raw)
        .trim();
    if let Some(item) = line.strip_prefix("live symbol:") {
        lld_item(item.trim()).map(|(s, n)| Entry::LldStart(s, n))
    } else if let Some(item) = line.strip_prefix(">>> referenced by:") {
        lld_item(item.trim()).map(|(s, n)| Entry::LldNext(s, n))
    } else if let Some(symbol) = link_symbol(line) {
        Some(Entry::MachO(symbol))
    } else {
        // Judged on the unlabelled text: `linker stdout: whatever` is not a reason.
        is_reason(raw).then_some(Entry::Reason(raw))
    }
}

/// Parses linker output into one chain per reference path. Understands Apple's `ld` and lld.
///
/// ld-prime prints every path as its own run of lines, each starting from the queried
/// symbol, so a new chain begins whenever that first symbol shows up again. lld starts each
/// chain with a `live symbol:` line.
///
/// # Errors
/// Fails when no reference chain is present.
pub fn parse(text: &str) -> Result<Vec<Chain>, ParseError> {
    let mut chains: Vec<Chain> = Vec::new();
    for parsed in text.lines().filter_map(entry) {
        match parsed {
            Entry::LldStart(symbol, note) => chains.push(Chain {
                symbols: vec![symbol.to_owned()],
                reason: note.map(str::to_owned),
            }),
            Entry::LldNext(symbol, note) => {
                if let Some(chain) = chains.last_mut() {
                    chain.symbols.push(symbol.to_owned());
                    chain.reason = note.map(str::to_owned);
                }
            }
            Entry::MachO(symbol) => {
                let starts_new = chains
                    .last()
                    .is_none_or(|c| c.symbols.first().is_some_and(|first| first == symbol));
                if starts_new {
                    chains.push(Chain {
                        symbols: Vec::new(),
                        reason: None,
                    });
                }
                if let Some(chain) = chains.last_mut() {
                    chain.symbols.push(symbol.to_owned());
                }
            }
            Entry::Reason(word) => {
                if let Some(chain) = chains.last_mut() {
                    chain.reason = Some(word.to_owned());
                }
            }
        }
    }
    if chains.is_empty() {
        return Err(ParseError::NoChain);
    }
    Ok(chains)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn symbols(chain: &Chain) -> Vec<&str> {
        chain.symbols.iter().map(String::as_str).collect()
    }

    #[test]
    fn reads_one_chain_in_order_ignoring_the_rustc_prefix() {
        let chains = parse(
            "linker stderr: __RNvNtCslElat0oqjV8_3std5alloc8rust_oom from /t/a.rcgu.o\n\
             __RNvCs6dWlJzLIJ2Z_7___rustc17rust_begin_unwind from /t/a.rcgu.o\n",
        )
        .unwrap();

        assert_eq!(chains.len(), 1);
        assert_eq!(
            symbols(chains.first().unwrap()),
            vec![
                "__RNvNtCslElat0oqjV8_3std5alloc8rust_oom",
                "__RNvCs6dWlJzLIJ2Z_7___rustc17rust_begin_unwind"
            ]
        );
    }

    #[test]
    fn each_path_from_the_queried_symbol_is_its_own_chain() {
        let chains = parse(
            "target from /t/a.o\nvia_a from /t/a.o\n_main from /t/a.o\n\
             target from /t/a.o\nvia_b from /t/a.o\n_main from /t/a.o\n",
        )
        .unwrap();

        assert_eq!(chains.len(), 2);
        assert_eq!(
            symbols(chains.first().unwrap()),
            vec!["target", "via_a", "_main"]
        );
        assert_eq!(
            symbols(chains.get(1).unwrap()),
            vec!["target", "via_b", "_main"]
        );
    }

    #[test]
    fn a_trailing_reason_word_marks_why_the_root_is_live() {
        let chains = parse("_main from /t/a.o\n         initial-undef\n").unwrap();

        assert_eq!(
            chains.first().unwrap().reason.as_deref(),
            Some("initial-undef")
        );
    }

    #[test]
    fn paths_and_other_text_are_not_mistaken_for_reasons_or_links() {
        let chains = parse(
            "_main from /My Projects/a b.o\n\
             /Applications/Xcode.app/usr/lib/libsystem_kernel.tbd\n\
             ld: warning: reducing alignment from 0x8000 to 0x4000\n\
             linker stdout: whatever\n",
        )
        .unwrap();

        assert_eq!(chains.len(), 1);
        assert_eq!(symbols(chains.first().unwrap()), vec!["_main"]);
        assert_eq!(chains.first().unwrap().reason, None);
    }

    #[test]
    fn reads_lld_output_with_demangled_names_and_section_roots() {
        // Real `ld.lld --why-live` output (paths shortened); it comes on linker *stdout*.
        let chains = parse(
            "linker stdout: live symbol: libstd-f9f1.rlib:(std::sys::backtrace::__rust_end_short_backtrace::<std::alloc::rust_oom::{closure#0}, !>)\n\
             >>> referenced by: libstd-f9f1.rlib:(std::alloc::rust_oom)\n\
             >>> referenced by: libstd-f9f1.rlib:(<std::panicking::StaticStrPayload as core::panic::PanicPayload>::take_box)\n\
             >>> referenced by: libstd-f9f1.rlib:(.data.rel.ro..Lanon.f1b2.124)\n\
             >>> referenced by: libstd-f9f1.rlib:(rust_eh_personality)\n\
             >>> referenced by: libstd-f9f1.rlib:(.eh_frame) (exception handling frame)\n",
        )
        .unwrap();

        assert_eq!(chains.len(), 1);
        assert_eq!(
            symbols(chains.first().unwrap()),
            vec![
                "std::sys::backtrace::__rust_end_short_backtrace::<std::alloc::rust_oom::{closure#0}, !>",
                "std::alloc::rust_oom",
                "<std::panicking::StaticStrPayload as core::panic::PanicPayload>::take_box",
                ".data.rel.ro..Lanon.f1b2.124",
                "rust_eh_personality",
                ".eh_frame",
            ]
        );
    }

    #[test]
    fn lld_annotations_become_the_reason_the_chain_ends() {
        let chains = parse(
            "live symbol: a.o:(f)\n>>> referenced by: Scrt1.o:(_start) (entry point)\n\
             live symbol: a.o:(g)\n>>> referenced by: a.o:(.eh_frame) (exception handling frame)\n",
        )
        .unwrap();

        assert_eq!(symbols(chains.first().unwrap()), vec!["f", "_start"]);
        assert_eq!(
            chains.first().unwrap().reason.as_deref(),
            Some("entry point")
        );
        assert_eq!(
            chains.get(1).unwrap().reason.as_deref(),
            Some("exception handling frame")
        );
    }

    #[test]
    fn lld_symbols_ending_in_a_parenthesis_keep_it() {
        let chains =
            parse("live symbol: a.o:(f::<(u8, u8)>)\n>>> referenced by: a.o:(main)\n").unwrap();

        assert_eq!(
            symbols(chains.first().unwrap()),
            vec!["f::<(u8, u8)>", "main"]
        );
    }

    #[test]
    fn each_lld_live_symbol_block_is_its_own_chain() {
        let chains = parse(
            "live symbol: a.o:(t1)\n>>> referenced by: a.o:(main)\n\
             live symbol: a.o:(t2)\n>>> referenced by: a.o:(main)\n",
        )
        .unwrap();

        assert_eq!(chains.len(), 2);
        assert_eq!(symbols(chains.get(1).unwrap()), vec!["t2", "main"]);
    }

    #[test]
    fn output_without_any_chain_is_an_error() {
        assert_eq!(
            parse("ld: warning: something else\n").unwrap_err(),
            ParseError::NoChain
        );
        assert_eq!(parse("").unwrap_err(), ParseError::NoChain);
    }

    #[test]
    fn shortest_counts_the_other_chains() {
        let chain = |symbols: &[&str]| Chain {
            symbols: symbols.iter().map(|s| (*s).to_owned()).collect(),
            reason: None,
        };
        let chains = [
            chain(&["t", "a", "b", "_main"]),
            chain(&["t", "_main"]),
            chain(&["t", "x", "_main"]),
        ];

        let (picked, others) = shortest(&chains).unwrap();

        assert_eq!(symbols(picked), ["t", "_main"]);
        assert_eq!(others, 2);
    }

    #[test]
    fn shortest_of_no_chain_is_none() {
        assert_eq!(shortest(&[]), None);
    }
}
