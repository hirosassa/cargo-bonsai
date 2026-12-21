//! Parses the linker's `-why_live` output: the chains of references that keep a symbol alive.

/// One chain of references, from the queried symbol (first) to a root (last).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// Mangled symbol names, exactly as the linker prints them.
    pub symbols: Vec<String>,
    /// Why the last symbol is a root (e.g. `dont-dead-strip`), when the linker says so.
    pub reason: Option<String>,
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

/// Parses linker output into one chain per reference path.
///
/// The linker prints every path as its own run of lines, each starting from the queried
/// symbol, so a new chain begins whenever that first symbol shows up again.
///
/// # Errors
/// Fails when no `<symbol> from <object>` line is present.
pub fn parse(text: &str) -> Result<Vec<Chain>, ParseError> {
    let text = text.trim_start();
    let text = text.strip_prefix("linker stderr:").unwrap_or(text);

    let mut chains: Vec<Chain> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(symbol) = link_symbol(line) {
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
        } else if is_reason(line)
            && let Some(chain) = chains.last_mut()
        {
            chain.reason = Some(line.to_owned());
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
    fn output_without_any_chain_is_an_error() {
        assert_eq!(
            parse("ld: warning: something else\n").unwrap_err(),
            ParseError::NoChain
        );
        assert_eq!(parse("").unwrap_err(), ParseError::NoChain);
    }
}
