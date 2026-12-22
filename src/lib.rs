pub mod ablate;
pub mod breakdown;
pub mod cargo_args;
pub mod cargo_build;
pub mod cargo_messages;
pub mod cargo_metadata;
pub mod cargo_tree;
pub mod cargo_why;
pub mod cost;
pub mod dep_graph;
pub mod detail;
pub mod json;
pub mod lines;
pub mod symbols;
pub mod text;
pub mod timings;
pub mod tree;
mod tree_lines;
pub mod why_live;

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod test_support {
    use crate::timings::{self, Timings};

    /// Parses unit JSON objects (comma-separated, as inside `UNIT_DATA = [..]`) into `Timings`.
    pub(crate) fn timings_of(units_json: &str) -> Timings {
        timings::parse(&format!("const UNIT_DATA = [{units_json}];\n")).unwrap()
    }
}
