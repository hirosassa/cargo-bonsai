//! Human-readable rendering of command results.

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

fn unit_label(unit: &Unit) -> String {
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
    let mut units: Vec<&Unit> = timings.units.iter().collect();
    units.sort_by(|a, b| b.duration.total_cmp(&a.duration));

    let rows: Vec<String> = units
        .into_iter()
        .take(top)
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

fn render_chain_symbols(chain: &why_live::Chain) -> String {
    let rows: Vec<String> = chain
        .symbols
        .iter()
        .enumerate()
        .map(|(i, symbol)| {
            let prefix = if i == 0 { "" } else { "  <- " };
            // lld prints names already demangled; Apple's `ld` prints mangled ones.
            let name = symbols::demangle(symbol).unwrap_or_else(|| symbol.clone());
            let krate = name
                .contains("::")
                .then(|| symbols::crate_of(&name))
                .flatten()
                .map_or_else(String::new, |c| format!("  [{c}]"));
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
    let Some(shortest) = chains.iter().min_by_key(|c| c.symbols.len()) else {
        return String::new();
    };
    let others = chains.len().saturating_sub(1);
    let more = match others {
        0 => String::new(),
        1 => "(1 other reference path not shown)\n".to_owned(),
        n => format!("({n} other reference paths not shown)\n"),
    };
    format!("{}{more}", render_chain_symbols(shortest))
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
}
