//! Human-readable rendering of explanation chains.

use crate::feature_chain::{Because, Chain, DepKind, PackageId};

/// Renders a chain as text, from the queried feature to its root cause.
#[must_use]
pub fn render_chain(package: &PackageId, feature: &str, chain: &Chain) -> String {
    let header = format!("{package} feature `{feature}` is enabled because:\n");
    let steps = chain.steps.iter().map(|step| {
        let because = match &step.because {
            Because::Feature { package, feature } => format!("enabled by {package}/{feature}"),
            Because::Declaration {
                dependent,
                kind,
                target_cfg,
            } => {
                let kind = match kind {
                    DepKind::Normal => "",
                    DepKind::Build => " [build-dependency]",
                    DepKind::Dev => " [dev-dependency]",
                };
                let target = target_cfg
                    .as_ref()
                    .map_or_else(String::new, |t| format!(" [target: {t}]"));
                format!("declared in the manifest of {dependent}{kind}{target}")
            }
            Because::Requested => "requested by the user or a workspace member".to_owned(),
        };
        format!("  {}/{} <- {because}\n", step.package, step.feature)
    });
    std::iter::once(header).chain(steps).collect()
}
