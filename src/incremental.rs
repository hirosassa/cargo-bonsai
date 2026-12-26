//! What a rebuild after touching one source file recompiled, and how long it took.
//!
//! The timing report of the second build lists only the units cargo recompiled, so it already
//! is the answer to "what did this change cost". The linker runs inside the last unit of a
//! binary, so cargo's report has no separate entry for linking; what is
//! left of the wall-clock time once the longest chain of units is subtracted is shown as
//! "link and other", an estimate.

use crate::timings::{Timings, Unit};

/// One unit that was compiled again.
#[derive(Debug, Clone, PartialEq)]
pub struct Recompiled {
    pub name: String,
    pub version: String,
    /// What the unit builds, e.g. `app "bin"`; empty for a plain library.
    pub target: String,
    pub seconds: f64,
    /// How the unit is named in the text output.
    pub label: String,
}

impl Recompiled {
    fn from_unit(unit: &Unit) -> Self {
        Self {
            name: unit.name.clone(),
            version: unit.version.clone(),
            target: unit.target.clone(),
            seconds: unit.duration,
            label: unit.to_string(),
        }
    }

    fn links(&self) -> bool {
        ends_in_link(&self.target)
    }
}

/// Whether a unit building `target` ends in a link step (a binary; cargo's report does not name the crate type of library units, so a dynamic library is not recognised).
fn ends_in_link(target: &str) -> bool {
    target.ends_with("\"bin\"")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Incremental {
    /// The units that were recompiled, slowest first.
    pub recompiled: Vec<Recompiled>,
    /// Units the build used but found up to date.
    pub fresh: usize,
    /// Wall-clock seconds of the whole rebuild.
    pub total_seconds: f64,
    /// Sum of the durations along the longest dependency chain among the recompiled units.
    pub chain_seconds: f64,
    chain_ends_in_link: bool,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("the rebuild recompiled nothing: is the touched file part of the build?")]
    NothingRecompiled,
}

/// A rebuild is a link-heavy one when its slowest unit links and takes at least this share of
/// the whole rebuild.
const LINK_SHARE: f64 = 0.5;

/// Summarises the timing report of a rebuild that took `total_seconds`, of which `fresh`
/// units needed no compilation.
///
/// # Errors
/// Fails when no unit was recompiled, which means the touched file is not in the build.
pub fn analyze(timings: &Timings, total_seconds: f64, fresh: usize) -> Result<Incremental, Error> {
    if timings.units.is_empty() {
        return Err(Error::NothingRecompiled);
    }
    let recompiled: Vec<Recompiled> = timings
        .slowest(timings.units.len())
        .into_iter()
        .map(Recompiled::from_unit)
        .collect();
    let chain = timings.critical_units();
    Ok(Incremental {
        chain_seconds: chain.iter().map(|u| u.duration).sum(),
        chain_ends_in_link: chain.last().is_some_and(|u| ends_in_link(&u.target)),
        recompiled,
        fresh,
        total_seconds,
    })
}

impl Incremental {
    /// Rebuild time the chain of units does not explain: cargo's own work, and whatever a
    /// unit's duration leaves out. Never negative: durations of units that overlap (a library
    /// and its metadata) can add up to more than the wall-clock time.
    #[must_use]
    pub fn other_seconds(&self) -> f64 {
        (self.total_seconds - self.chain_seconds).max(0.0)
    }

    /// Whether a slow link is a plausible reason for the rebuild being slow.
    ///
    /// The link is part of the last unit's seconds, so this is only a hint: the unit's own
    /// compilation is in the same figure.
    #[must_use]
    pub fn link_may_dominate(&self) -> bool {
        self.chain_ends_in_link
            && self
                .recompiled
                .first()
                .is_some_and(|u| u.links() && u.seconds >= self.total_seconds * LINK_SHARE)
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_support::timings_of;

    /// `dep` (0.5s) released `app`'s compile (1.5s, a binary); a `fresh` library is not listed.
    fn rebuilt_binary() -> Timings {
        timings_of(
            r#"
        {"i":0,"name":"dep","version":"0.2.0","mode":"todo","target":"","features":[],"start":0.0,"duration":0.5,"unblocked_units":[1],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"app","version":"0.1.0","mode":"todo","target":"app \"bin\"","features":[],"start":0.5,"duration":1.5,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        )
    }

    #[test]
    fn lists_the_recompiled_units_slowest_first_with_name_version_and_seconds() {
        let result = analyze(&rebuilt_binary(), 2.25, 3).unwrap();

        let rows: Vec<(&str, &str, f64)> = result
            .recompiled
            .iter()
            .map(|u| (u.name.as_str(), u.version.as_str(), u.seconds))
            .collect();
        assert_eq!(rows, [("app", "0.1.0", 1.5), ("dep", "0.2.0", 0.5)]);
        assert_eq!(
            result.recompiled.first().map(|u| u.label.as_str()),
            Some("app v0.1.0 @ app \"bin\"")
        );
        assert_eq!(result.fresh, 3);
    }

    #[test]
    fn what_the_chain_does_not_explain_is_link_and_other() {
        let result = analyze(&rebuilt_binary(), 2.25, 0).unwrap();

        assert!((result.chain_seconds - 2.0).abs() < 1e-9);
        assert!((result.other_seconds() - 0.25).abs() < 1e-9);
    }

    #[test]
    fn link_and_other_is_never_negative() {
        let result = analyze(&rebuilt_binary(), 1.0, 0).unwrap();

        assert!(result.other_seconds().abs() < f64::EPSILON);
    }

    #[test]
    fn a_rebuild_that_recompiled_nothing_is_an_error() {
        let none = timings_of("");

        assert_eq!(analyze(&none, 0.1, 5), Err(Error::NothingRecompiled));
    }

    #[test]
    fn a_slow_binary_unit_may_be_the_link() {
        let result = analyze(&rebuilt_binary(), 2.0, 0).unwrap();

        assert!(result.link_may_dominate());
    }

    #[test]
    fn a_fast_binary_unit_is_not_blamed_on_the_link() {
        let timings = timings_of(
            r#"
        {"i":0,"name":"dep","version":"0.2.0","mode":"todo","target":"","features":[],"start":0.0,"duration":4.0,"unblocked_units":[1],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"app","version":"0.1.0","mode":"todo","target":"app \"bin\"","features":[],"start":4.0,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        );

        let result = analyze(&timings, 5.0, 0).unwrap();

        assert!(!result.link_may_dominate());
    }

    #[test]
    fn a_library_only_rebuild_has_no_link_to_blame() {
        let timings = timings_of(
            r#"{"i":0,"name":"dep","version":"0.2.0","mode":"todo","target":"","features":[],"start":0.0,"duration":2.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}"#,
        );

        let result = analyze(&timings, 2.0, 0).unwrap();

        assert!(!result.link_may_dominate());
    }
}
