//! Human-readable rendering of explanation chains.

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
