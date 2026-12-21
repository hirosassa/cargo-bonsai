//! Human-readable rendering of command results.

use crate::timings::{Timings, Unit};
use crate::tree::Chain;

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
}
