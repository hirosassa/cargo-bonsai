//! Human-readable rendering of command results.

use crate::breakdown::{Breakdown, Row};
use crate::cost::Cost;
use crate::symbols;
use crate::timings::{Timings, Unit};
use crate::tree::Chain;
use crate::why_live;

/// Renders a chain: the queried feature first, then each enabler down to the root cause.
#[must_use]
pub fn render_chain(chain: &Chain) -> String {
    let lines: Vec<String> = chain
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let prefix = if i == 0 { "" } else { "  <- " };
            let marker = if node.requested {
                " [requested on the command line]"
            } else {
                ""
            };
            format!("{prefix}{}{marker}\n", node.id)
        })
        .collect();
    lines.concat()
}

pub(crate) fn unit_label(unit: &Unit) -> String {
    if unit.target.is_empty() {
        format!("{} v{}", unit.name, unit.version)
    } else {
        format!("{} v{} @ {}", unit.name, unit.version, unit.target)
    }
}

fn render_unit(unit: &Unit, critical: &[usize]) -> String {
    let marker = if critical.contains(&unit.index) {
        '*'
    } else {
        ' '
    };
    let features = if unit.features.is_empty() {
        String::new()
    } else {
        format!("  [{}]", unit.features.join(","))
    };
    format!(
        "{marker} {:>6.2}s  {}{features}\n",
        unit.duration,
        unit_label(unit)
    )
}

/// Renders the slowest units of a build, marking those on the critical path with `*`,
/// followed by the critical path itself.
#[must_use]
pub fn render_timings(timings: &Timings, top: usize) -> String {
    let critical = timings.critical_path();
    let rows: Vec<String> = slowest(timings, top)
        .into_iter()
        .map(|u| render_unit(u, &critical))
        .collect();
    let path: Vec<String> = critical
        .iter()
        .filter_map(|i| timings.units.iter().find(|u| u.index == *i))
        .map(unit_label)
        .collect();
    format!(
        "{}\nbuild took {:.2}s; durations are wall-clock and overlap; * = on the critical path\ncritical path: {}\n",
        rows.concat(),
        timings.total(),
        path.join(" -> ")
    )
}

/// A linker-reported symbol, demangled, with the crate it belongs to (when it has a path).
pub(crate) fn symbol_and_crate(symbol: &str) -> (String, Option<String>) {
    // lld prints names already demangled; Apple's `ld` prints mangled ones.
    let name = symbols::demangle(symbol).unwrap_or_else(|| symbol.to_owned());
    let krate = name
        .contains("::")
        .then(|| symbols::crate_of(&name))
        .flatten();
    (name, krate)
}

/// The chain `render_why` shows, and how many others there are.
pub(crate) fn shortest_chain(chains: &[why_live::Chain]) -> Option<(&why_live::Chain, usize)> {
    let shortest = chains.iter().min_by_key(|c| c.symbols.len())?;
    Some((shortest, chains.len().saturating_sub(1)))
}

/// The `top` slowest units, slowest first.
pub(crate) fn slowest(timings: &Timings, top: usize) -> Vec<&Unit> {
    let mut units: Vec<&Unit> = timings.units.iter().collect();
    units.sort_by(|a, b| b.duration.total_cmp(&a.duration));
    units.truncate(top);
    units
}

/// The `top` dependencies with the largest exclusive build time, largest first.
pub(crate) fn costliest(breakdown: &Breakdown, top: usize) -> Vec<&Row> {
    let mut rows: Vec<&Row> = breakdown.rows.iter().collect();
    rows.sort_by(|a, b| {
        b.cost
            .exclusive
            .seconds
            .total_cmp(&a.cost.exclusive.seconds)
    });
    rows.truncate(top);
    rows
}

fn render_chain_symbols(chain: &why_live::Chain) -> String {
    let rows: Vec<String> = chain
        .symbols
        .iter()
        .enumerate()
        .map(|(i, symbol)| {
            let prefix = if i == 0 { "" } else { "  <- " };
            let (name, krate) = symbol_and_crate(symbol);
            let krate = krate.map_or_else(String::new, |c| format!("  [{c}]"));
            format!("{prefix}{name}{krate}\n")
        })
        .collect();
    let reason = chain
        .reason
        .as_ref()
        .map_or_else(String::new, |r| format!("root: {r}\n"));
    format!("{}{reason}", rows.concat())
}

/// Renders the shortest reference chain that keeps a symbol alive, with each link's crate,
/// and how many other chains there are.
#[must_use]
pub fn render_why(chains: &[why_live::Chain]) -> String {
    let Some((shortest, others)) = shortest_chain(chains) else {
        return String::new();
    };
    let more = match others {
        0 => String::new(),
        1 => "(1 other reference path not shown)\n".to_owned(),
        n => format!("({n} other reference paths not shown)\n"),
    };
    format!("{}{more}", render_chain_symbols(shortest))
}

const KIB: u64 = 1024;

/// `1.5 KiB`-style size with one decimal (integer math, rounded down).
fn format_bytes(bytes: u64) -> String {
    let units = [(KIB.saturating_mul(KIB), "MiB"), (KIB, "KiB")];
    for (unit, label) in units {
        if bytes >= unit {
            let whole = bytes.checked_div(unit).unwrap_or(0);
            let tenths = bytes
                .checked_rem(unit)
                .and_then(|rest| rest.checked_mul(10))
                .and_then(|rest| rest.checked_div(unit))
                .unwrap_or(0);
            return format!("{whole}.{tenths} {label}");
        }
    }
    format!("{bytes} B")
}

fn render_row(row: &Row, with_sizes: bool) -> String {
    let Cost {
        seconds: excl,
        bytes: excl_bytes,
    } = row.cost.exclusive;
    let Cost {
        seconds: incl,
        bytes: incl_bytes,
    } = row.cost.inclusive;
    let size_cols = if with_sizes {
        format!(
            "{:>10}  {:>10}  ",
            format_bytes(excl_bytes),
            format_bytes(incl_bytes)
        )
    } else {
        String::new()
    };
    let features = if row.features.is_empty() {
        String::new()
    } else {
        format!("  [{}]", row.features.join(","))
    };
    format!(
        "{excl:>8.2}s  {incl:>8.2}s  {size_cols}{:>6}  {} v{}{features}\n",
        row.cost.exclusive_crates, row.cost.package.name, row.cost.package.version
    )
}

/// Renders one line per direct dependency, the costliest (by exclusive time) first.
///
/// *excl* is what removing the dependency would save; *incl* also counts crates shared
/// with other dependencies.
#[must_use]
pub fn render_breakdown(breakdown: &Breakdown, top: usize) -> String {
    let size_header = if breakdown.sized {
        format!("{:>10}  {:>10}  ", "excl size", "incl size")
    } else {
        String::new()
    };
    let lines: Vec<String> = costliest(breakdown, top)
        .into_iter()
        .map(|r| render_row(r, breakdown.sized))
        .collect();
    let own_size = if breakdown.sized {
        format!(", {}", format_bytes(breakdown.root_cost.bytes))
    } else {
        String::new()
    };
    let unclaimed = if breakdown.sized {
        let versions = if breakdown.ambiguous_crates.is_empty() {
            String::new()
        } else {
            format!(
                "; several versions, so not split: {}",
                breakdown.ambiguous_crates.join(", ")
            )
        };
        format!(
            "not attributed to any package: {} (std/core/alloc, generics they instantiate, C code{versions})\n",
            format_bytes(breakdown.unattributed_bytes)
        )
    } else {
        String::new()
    };
    let caveat = if breakdown.sized {
        "times are wall-clock sums and sizes come from symbol names, so treat them as a guide for where to look"
    } else {
        "times are wall-clock sums, so treat them as a guide for where to look (no binary was built, so no sizes)"
    };
    format!(
        "{:>9}  {:>9}  {size_header}{:>6}  dependency of {}\n{}{} itself: {:.2}s{own_size}\n{unclaimed}excl = only through that dependency (what removing it would save); incl = also counts crates shared with others\n{caveat}\n",
        "excl time",
        "incl time",
        "crates",
        breakdown.root,
        lines.concat(),
        breakdown.root.name,
        breakdown.root_cost.seconds,
    )
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::timings;

    fn timings_of(units: &str) -> Timings {
        timings::parse(&format!("const UNIT_DATA = [{units}];")).unwrap()
    }

    #[test]
    fn lists_the_slowest_first_with_features_and_critical_path_marks() {
        let timings = timings_of(
            r#"{"i":0,"name":"fast","version":"1.0.0","mode":"todo","features":[],"start":0.0,"duration":0.5,"unblocked_units":[1]},
               {"i":1,"name":"slow","version":"2.0.0","mode":"todo","features":["rt","net"],"start":0.5,"duration":3.0,"unblocked_units":[]},
               {"i":2,"name":"gen","version":"0.1.0","mode":"run-custom-build","target":" build-script (run)","features":[],"start":0.0,"duration":0.1,"unblocked_units":[]}"#,
        );

        let text = render_timings(&timings, 2);

        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.first().copied(),
            Some("*   3.00s  slow v2.0.0  [rt,net]")
        );
        assert_eq!(lines.get(1).copied(), Some("*   0.50s  fast v1.0.0"));
        assert!(!text.contains("gen v0.1.0"));
        assert!(text.contains("build took 3.50s"));
    }

    #[test]
    fn units_of_the_same_crate_are_told_apart_by_their_target() {
        let timings = timings_of(
            r#"{"i":0,"name":"libc","version":"0.2.1","mode":"todo","target":" build-script","features":[],"start":0.0,"duration":0.3,"unblocked_units":[1]},
               {"i":1,"name":"libc","version":"0.2.1","mode":"run-custom-build","target":" build-script (run)","features":[],"start":0.3,"duration":0.2,"unblocked_units":[2]},
               {"i":2,"name":"libc","version":"0.2.1","mode":"todo","target":"","features":["std"],"start":0.5,"duration":0.1,"unblocked_units":[]},
               {"i":3,"name":"app","version":"0.1.0","mode":"todo","target":" app \"bin\"","features":[],"start":0.6,"duration":0.05,"unblocked_units":[]}"#,
        );

        let text = render_timings(&timings, 10);

        assert!(text.contains("libc v0.2.1 @ build-script\n"), "{text}");
        assert!(
            text.contains("libc v0.2.1 @ build-script (run)\n"),
            "{text}"
        );
        assert!(text.contains("libc v0.2.1  [std]\n"), "{text}");
        assert!(text.contains("app v0.1.0 @ app \"bin\"\n"), "{text}");
    }

    #[test]
    fn the_critical_path_is_listed_in_order_even_beyond_the_top_n() {
        let timings = timings_of(
            r#"{"i":0,"name":"first","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":0.1,"unblocked_units":[1]},
               {"i":1,"name":"second","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.1,"duration":0.1,"unblocked_units":[2]},
               {"i":2,"name":"third","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.2,"duration":5.0,"unblocked_units":[]}"#,
        );

        let text = render_timings(&timings, 1);

        assert!(
            text.contains("critical path: first v1.0.0 -> second v1.0.0 -> third v1.0.0"),
            "{text}"
        );
    }

    fn chain(symbols: &[&str], reason: Option<&str>) -> why_live::Chain {
        why_live::Chain {
            symbols: symbols.iter().map(|s| (*s).to_owned()).collect(),
            reason: reason.map(str::to_owned),
        }
    }

    #[test]
    fn why_chain_shows_demangled_names_crates_and_the_root_reason() {
        let chains = [chain(
            &[
                "__RNvNtCslElat0oqjV8_3std5alloc8rust_oom",
                "l_anon.d6ff487609d11c32c0000927ad67527f.423",
                "_main",
            ],
            Some("initial-undef"),
        )];

        assert_eq!(
            render_why(&chains),
            "std::alloc::rust_oom  [std]\n  <- l_anon.d6ff487609d11c32c0000927ad67527f.423\n  <- _main\nroot: initial-undef\n"
        );
    }

    #[test]
    fn already_demangled_symbols_from_lld_get_their_crate() {
        let chains = [chain(
            &[
                "std::alloc::rust_oom",
                ".data.rel.ro..Lanon.1.2",
                "rust_eh_personality",
            ],
            None,
        )];

        assert_eq!(
            render_why(&chains),
            "std::alloc::rust_oom  [std]\n  <- .data.rel.ro..Lanon.1.2\n  <- rust_eh_personality\n"
        );
    }

    #[test]
    fn why_shows_the_shortest_path_and_counts_the_rest() {
        let chains = [
            chain(&["t", "a", "b", "_main"], None),
            chain(&["t", "_main"], None),
            chain(&["t", "c", "_main"], None),
        ];

        assert_eq!(
            render_why(&chains),
            "t\n  <- _main\n(2 other reference paths not shown)\n"
        );
    }

    #[test]
    fn breakdown_lists_costliest_dependency_first_with_sizes() {
        use crate::breakdown::breakdown;
        use crate::dep_graph::parse;
        use std::collections::BTreeMap;

        let graph = parse("0app v1.0.0\n1small v1.0.0\n1big v2.0.0\n2leaf v1.0.0\n").unwrap();
        let timings = timings_of(
            r#"{"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null},
               {"i":1,"name":"small","version":"1.0.0","mode":"todo","target":"","features":["x"],"start":0.0,"duration":0.5,"sections":null},
               {"i":2,"name":"big","version":"2.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":2.0,"sections":null},
               {"i":3,"name":"leaf","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null}"#,
        );
        let sizes = BTreeMap::from([("big".to_owned(), 2048), ("leaf".to_owned(), 1024)]);
        let result = breakdown(&graph, &timings, Some(&sizes)).unwrap();

        let text = render_breakdown(&result, 10);

        let lines: Vec<&str> = text.lines().collect();
        let (header, big, small) = (
            lines.first().unwrap(),
            lines.get(1).unwrap(),
            lines.get(2).unwrap(),
        );
        assert!(header.contains("dependency of app v1.0.0"), "{text}");
        assert!(big.contains("big v2.0.0"), "{text}");
        assert!(big.contains("3.0 KiB"), "{text}");
        assert!(big.contains("3.00s"), "{text}");
        assert!(small.contains("small v1.0.0  [x]"), "{text}");
        assert!(text.contains("app itself: 1.00s"), "{text}");
        assert!(
            text.contains("not attributed to any package: 0 B"),
            "{text}"
        );
    }

    #[test]
    fn breakdown_without_a_binary_has_no_size_columns() {
        use crate::breakdown::breakdown;
        use crate::dep_graph::parse;

        let graph = parse("0app v1.0.0\n1dep v1.0.0\n").unwrap();
        let result = breakdown(&graph, &timings_of(""), None).unwrap();

        let text = render_breakdown(&result, 10);

        assert!(!text.contains("excl size"), "{text}");
        assert!(!text.contains("-0.00"), "{text}");
        assert!(!text.contains("\n\n"), "{text}");
    }

    #[test]
    fn small_sizes_are_in_bytes_and_large_ones_scale() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(3 * 1024 * 1024 + 512 * 1024), "3.5 MiB");
    }
}
