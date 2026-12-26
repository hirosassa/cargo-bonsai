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
pub mod incremental;
pub mod json;
pub mod kinds;
pub mod lines;
pub mod parallelism;
pub mod project_copy;
pub mod rebuild;
pub mod suggest;
pub mod symbols;
pub mod text;
pub mod timings;
pub mod tree;
mod tree_lines;
pub mod tune;
pub mod unification;
pub mod unused;
pub mod whatif;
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

    /// For `time --what-if` / `--parallelism` output: 0 (1s) -> 1 (4s) -> 3 (1s) is the longest
    /// chain; 0 -> 2 (2s) -> 3 the shorter one.
    pub(crate) fn analysis_sample() -> Timings {
        timings_of(
            r#"
        {"i":0,"name":"root","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"unblocked_units":[1,2],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"slow","version":"1.0.0","mode":"todo","target":"","features":[],"start":1.0,"duration":4.0,"unblocked_units":[3],"unblocked_rmeta_units":[],"sections":null},
        {"i":2,"name":"quick","version":"1.0.0","mode":"todo","target":"","features":[],"start":1.0,"duration":2.0,"unblocked_units":[3],"unblocked_rmeta_units":[],"sections":null},
        {"i":3,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":5.0,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        )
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
