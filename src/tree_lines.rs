//! Splits `cargo tree --prefix depth` output into lines. Shared by the feature graph
//! (`tree`) and the forward dependency graph (`dep_graph`).

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ParseError {
    #[error("malformed line in `cargo tree` output: `{0}`")]
    BadLine(String),
    #[error("`{0}` would enable itself (several versions of one crate print identically)")]
    SelfReference(String),
    #[error("`{0}` is referenced but never expanded in `cargo tree` output")]
    UnresolvedReference(String),
}

/// One `--prefix depth` line, split into its parts.
pub(crate) struct Line<'a> {
    pub(crate) raw: &'a str,
    pub(crate) depth: usize,
    /// Text without the trailing `(*)` / `(command-line)` notes.
    pub(crate) text: &'a str,
    pub(crate) requested: bool,
    /// `(*)`: this node was already expanded elsewhere.
    pub(crate) reference: bool,
}

/// Strips a trailing ` (<note>)` and reports whether it was present.
fn strip_note<'a>(text: &'a str, note: &str) -> (&'a str, bool) {
    let suffix = format!(" ({note})");
    text.strip_suffix(&suffix)
        .map_or((text, false), |rest| (rest, true))
}

pub(crate) fn split_lines(text: &str) -> Result<Vec<Line<'_>>, ParseError> {
    let mut lines = Vec::new();
    let mut previous_depth = None::<usize>;
    for raw in text.lines().filter(|l| !l.trim().is_empty()) {
        let bad = || ParseError::BadLine(raw.to_owned());
        let digits = raw.bytes().take_while(u8::is_ascii_digit).count();
        let (depth, rest) = raw.split_at_checked(digits).ok_or_else(bad)?;
        let depth: usize = depth.parse().map_err(|_| bad())?;
        // A line may be at most one level deeper than the previous one.
        let max_depth = previous_depth.map_or(Some(0), |d| d.checked_add(1));
        if rest.is_empty() || max_depth.is_none_or(|max| depth > max) {
            return Err(bad());
        }
        previous_depth = Some(depth);

        // `(*)` and `(command-line)` may appear in either order.
        let (rest, reference_a) = strip_note(rest, "*");
        let (rest, requested) = strip_note(rest, "command-line");
        let (rest, reference_b) = strip_note(rest, "*");
        lines.push(Line {
            raw,
            depth,
            text: rest,
            requested,
            reference: reference_a || reference_b,
        });
    }
    Ok(lines)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn notes_are_recognised_in_either_order() {
        let lines =
            split_lines("0a v1.0.0\n1b v1.0.0 (*) (command-line)\n1c v1.0.0 (command-line) (*)\n")
                .unwrap();

        let seen: Vec<_> = lines
            .iter()
            .map(|l| (l.text, l.reference, l.requested))
            .collect();
        assert_eq!(
            seen,
            vec![
                ("a v1.0.0", false, false),
                ("b v1.0.0", true, true),
                ("c v1.0.0", true, true),
            ]
        );
    }

    #[test]
    fn a_line_deeper_than_parent_plus_one_is_rejected() {
        let err = split_lines("0a v1.0.0\n2b v1.0.0\n").err().unwrap();

        assert_eq!(err, ParseError::BadLine("2b v1.0.0".to_owned()));
    }

    #[test]
    fn blank_lines_are_skipped() {
        let lines = split_lines("0a v1.0.0\n\n   \n1b v1.0.0\n").unwrap();

        let seen: Vec<_> = lines.iter().map(|l| (l.depth, l.text)).collect();
        assert_eq!(seen, vec![(0, "a v1.0.0"), (1, "b v1.0.0")]);
    }
}
