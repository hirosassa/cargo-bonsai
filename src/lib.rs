pub mod ablate;
pub mod breakdown;
pub mod cargo_args;
pub mod cargo_build;
pub mod cargo_messages;
pub mod cargo_metadata;
pub mod cargo_tree;
pub mod cargo_why;
pub mod cost;
pub mod dep_features;
pub mod dep_graph;
pub mod dep_session;
pub mod detail;
pub mod diff;
pub mod duplicates;
pub mod json;
pub mod kinds;
pub mod lines;
pub mod project_copy;
pub mod suggest;
pub mod symbols;
pub mod text;
pub mod timings;
pub mod tree;
mod tree_lines;
pub mod unification;
pub mod unused;
pub mod why_live;
pub mod workspace;

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod test_support {
    use crate::timings::{self, Timings};

    /// Parses unit JSON objects (comma-separated, as inside `UNIT_DATA = [..]`) into `Timings`.
    pub(crate) fn timings_of(units_json: &str) -> Timings {
        timings::parse(&format!("const UNIT_DATA = [{units_json}];\n")).unwrap()
    }

    /// A two-report diff: `a` grows (+0.5s, +1 KiB) and a dependency `new` appears.
    pub(crate) fn sample_diff() -> crate::diff::Diff {
        let report = |a_seconds: f64, a_bytes: u64, extra: &str| -> crate::diff::ReportFile {
            serde_json::from_str(&format!(
                r#"{{"package":"app v1.0.0","own":{{"seconds":1.0,"bytes":1000}},"sized":true,
                "unattributed_bytes":0,"dependencies":[
                {{"name":"a","version":"1.0.0","exclusive":{{"seconds":{a_seconds},"bytes":{a_bytes}}},"exclusive_crates":1}}{extra}]}}"#
            ))
            .unwrap()
        };
        let new = r#",{"name":"new","version":"0.1.0","exclusive":{"seconds":0.25,"bytes":2048},"exclusive_crates":2}"#;
        crate::diff::compare(&report(1.0, 1000, ""), &report(1.5, 2024, new)).unwrap()
    }
}
