//! "What if this crate compiled instantly?": the longest dependency chain recomputed with
//! some units' durations set to zero.
//!
//! The chain is computed from the dependency edges alone (as if there were unlimited
//! threads), for the original durations and for the changed ones, so the two are comparable.
//! [`Timings::critical_path`] is left alone: it follows what actually happened, and this does
//! not.

use std::collections::HashSet;

use crate::timings::{Release, Timings};
use crate::tree::version_has_prefix;

/// A longest dependency chain.
#[derive(Debug, Clone, PartialEq)]
pub struct Chain {
    /// Sum of the durations along the chain, as the dependency edges alone allow.
    pub seconds: f64,
    /// Unit indexes, first to last.
    pub path: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WhatIf {
    /// What was asked for: a crate name, or `name@version`.
    pub query: String,
    /// Indexes of the units that were set to zero: every unit of the crate that matched.
    pub matched: Vec<usize>,
    pub before: Chain,
    pub after: Chain,
}

impl WhatIf {
    /// How much shorter the longest chain gets; 0 when the crate is not on it.
    #[must_use]
    pub fn saved(&self) -> f64 {
        (self.before.seconds - self.after.seconds).max(0.0)
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("no unit of `{0}` in the build")]
    NotFound(String),
}

/// Recomputes the longest chain with every unit of `spec` (a crate name, or `name@version`
/// where the version may be partial, as in cargo) taking no time.
///
/// # Errors
/// Fails when no unit of the build matches `spec`.
pub fn what_if(timings: &Timings, spec: &str) -> Result<WhatIf, Error> {
    let (name, version) = spec
        .split_once('@')
        .map_or((spec, None), |(n, v)| (n, Some(v)));
    let matched: Vec<usize> = timings
        .units
        .iter()
        .filter(|u| u.name == name)
        .filter(|u| version.is_none_or(|v| version_has_prefix(&u.version, v)))
        .map(|u| u.index)
        .collect();
    if matched.is_empty() {
        return Err(Error::NotFound(spec.to_owned()));
    }
    let zeroed: HashSet<usize> = matched.iter().copied().collect();
    Ok(WhatIf {
        query: spec.to_owned(),
        before: longest_chain(timings, &HashSet::new()),
        after: longest_chain(timings, &zeroed),
        matched,
    })
}

/// Each unit starts when everything it waited for has released it; units nobody waited for
/// start at 0. Ties go to the earlier unit, so the result is stable.
fn longest_chain(timings: &Timings, zeroed: &HashSet<usize>) -> Chain {
    let units = &timings.units;
    // Seconds from the unit's start until it releases what waits on it in this way.
    let cost = |pos: usize, release: Release| {
        units.get(pos).map_or(0.0, |u| {
            if zeroed.contains(&u.index) {
                return 0.0;
            }
            match release {
                Release::Done => u.duration,
                Release::Metadata => u.metadata_len(),
            }
        })
    };
    // (position of the unit that releases it, how)
    let waits_for: Vec<Vec<(usize, Release)>> = units
        .iter()
        .map(|waiting| {
            units
                .iter()
                .enumerate()
                .filter_map(|(pos, p)| p.release_of(waiting.index).map(|r| (pos, r)))
                .collect()
        })
        .collect();

    let mut start: Vec<Option<f64>> = vec![None; units.len()];
    let mut via: Vec<Option<usize>> = vec![None; units.len()];
    // Units are resolved once everything they wait for is; each pass resolves at least one,
    // or stops (a cycle, which a real report does not contain).
    loop {
        let mut progressed = false;
        for (pos, waits) in waits_for.iter().enumerate() {
            if start.get(pos).is_some_and(Option::is_some) {
                continue;
            }
            let Some(releases) = waits
                .iter()
                .map(|&(p, r)| {
                    let begin = start.get(p).copied().flatten()?;
                    Some((p, begin + cost(p, r)))
                })
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let mut best: Option<(usize, f64)> = None;
            for (p, t) in releases {
                if best.is_none_or(|(_, b)| t > b) {
                    best = Some((p, t));
                }
            }
            if let (Some(s), Some(v)) = (start.get_mut(pos), via.get_mut(pos)) {
                *s = Some(best.map_or(0.0, |(_, t)| t));
                *v = best.map(|(p, _)| p);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }

    let mut last: Option<(usize, f64)> = None;
    for (pos, begin) in start.iter().enumerate() {
        let Some(begin) = begin else { continue };
        let end = begin + cost(pos, Release::Done);
        if last.is_none_or(|(_, b)| end > b) {
            last = Some((pos, end));
        }
    }
    let Some((mut pos, seconds)) = last else {
        return Chain {
            seconds: 0.0,
            path: Vec::new(),
        };
    };
    let mut path = vec![pos];
    while let Some(prev) = via.get(pos).copied().flatten() {
        path.push(prev);
        pos = prev;
    }
    path.reverse();
    Chain {
        seconds,
        path: path
            .into_iter()
            .filter_map(|p| units.get(p).map(|u| u.index))
            .collect(),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_support::timings_of;

    fn unit(i: usize, name: &str, version: &str, duration: f64, unblocks: &[usize]) -> String {
        format!(
            r#"{{"i":{i},"name":"{name}","version":"{version}","mode":"todo","target":"","features":[],
                "start":0.0,"duration":{duration},
                "unblocked_units":{unblocks:?},"unblocked_rmeta_units":[],"sections":null}}"#
        )
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// 0 (1s) -> 1 (4s) -> 3 (1s) is the long side; 0 -> 2 (2s) -> 3 is the short side.
    fn diamond() -> Timings {
        timings_of(
            &[
                unit(0, "root", "1.0.0", 1.0, &[1, 2]),
                unit(1, "slow", "1.0.0", 4.0, &[3]),
                unit(2, "quick", "1.0.0", 2.0, &[3]),
                unit(3, "app", "1.0.0", 1.0, &[]),
            ]
            .join(","),
        )
    }

    #[test]
    fn zeroing_a_crate_on_the_longest_chain_shortens_it_to_the_next_best_chain() {
        let result = what_if(&diamond(), "slow").unwrap();

        assert!(near(result.before.seconds, 6.0));
        assert_eq!(result.before.path, [0, 1, 3]);
        // The short side now decides: 1 + 2 + 1.
        assert!(near(result.after.seconds, 4.0));
        assert_eq!(result.after.path, [0, 2, 3]);
        assert!(near(result.saved(), 2.0));
    }

    #[test]
    fn zeroing_a_crate_off_the_longest_chain_changes_nothing() {
        let result = what_if(&diamond(), "quick").unwrap();

        assert!(near(result.saved(), 0.0));
        assert_eq!(result.after.path, [0, 1, 3]);
    }

    #[test]
    fn zeroing_the_only_chain_removes_its_time() {
        let result = what_if(&diamond(), "app").unwrap();

        assert!(near(result.after.seconds, 5.0));
        assert!(near(result.saved(), 1.0));
    }

    #[test]
    fn every_unit_of_a_crate_is_zeroed_and_counted() {
        let timings = timings_of(
            &[
                unit(0, "syn", "1.0.0", 2.0, &[2]),
                unit(1, "syn", "2.0.0", 3.0, &[2]),
                unit(2, "app", "1.0.0", 1.0, &[]),
            ]
            .join(","),
        );

        let result = what_if(&timings, "syn").unwrap();

        assert_eq!(result.matched, [0, 1]);
        assert!(near(result.after.seconds, 1.0));
    }

    #[test]
    fn a_version_selects_among_units_of_one_name_on_a_component_boundary() {
        let timings = timings_of(
            &[
                unit(0, "syn", "1.0.5", 2.0, &[]),
                unit(1, "syn", "1.0.50", 3.0, &[]),
                unit(2, "syn", "2.0.0", 4.0, &[]),
            ]
            .join(","),
        );

        assert_eq!(what_if(&timings, "syn@1.0.5").unwrap().matched, [0]);
        assert_eq!(what_if(&timings, "syn@1").unwrap().matched, [0, 1]);
        assert_eq!(what_if(&timings, "syn@2.0.0").unwrap().matched, [2]);
    }

    #[test]
    fn an_unknown_crate_or_version_is_an_error() {
        let timings = diamond();

        assert_eq!(
            what_if(&timings, "nope").unwrap_err(),
            Error::NotFound("nope".to_owned())
        );
        assert_eq!(
            what_if(&timings, "slow@9").unwrap_err(),
            Error::NotFound("slow@9".to_owned())
        );
    }

    #[test]
    fn metadata_releases_count_from_the_end_of_the_front_end() {
        // 1 waits only for 0's metadata (front end 0.5s of 2s), so zeroing 0 frees it at once.
        let timings = timings_of(
            r#"{"i":0,"name":"a","version":"1.0.0","mode":"todo","target":"","features":[],
                "start":0.0,"duration":2.0,"unblocked_units":[],"unblocked_rmeta_units":[1],
                "sections":[["frontend",{"start":0.0,"end":0.5}]]},
               {"i":1,"name":"b","version":"1.0.0","mode":"todo","target":"","features":[],
                "start":0.5,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}"#,
        );

        let result = what_if(&timings, "a").unwrap();

        assert!(near(result.before.seconds, 2.0));
        assert_eq!(result.before.path, [0]);
        // The zeroed unit stays on the chain, with no time of its own.
        assert!(near(result.after.seconds, 1.0));
        assert_eq!(result.after.path, [0, 1]);
    }

    #[test]
    fn what_if_does_not_change_the_recorded_critical_path() {
        let timings = diamond();
        let before = timings.critical_path();

        what_if(&timings, "slow").unwrap();

        assert_eq!(timings.critical_path(), before);
    }

    #[test]
    fn equal_chains_resolve_to_the_earlier_unit() {
        let timings = timings_of(
            &[
                unit(0, "a", "1.0.0", 1.0, &[2]),
                unit(1, "b", "1.0.0", 1.0, &[2]),
                unit(2, "c", "1.0.0", 1.0, &[]),
            ]
            .join(","),
        );

        let result = what_if(&timings, "c").unwrap();

        assert_eq!(result.before.path, [0, 2]);
    }
}
