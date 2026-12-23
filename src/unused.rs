//! Features that look removable: the ones whose removal still builds and saves something.
//!
//! This only narrows an [`Ablation`]; building is `ablate`'s job. A successful build is not
//! proof that a feature is unused (`cfg(feature)` can change behaviour, tests can fail), so
//! the result is a list of candidates.

use std::collections::BTreeSet;

use crate::ablate::{Ablation, Delta, DepOrigin, Outcome};
use crate::unification::KeptOn;

/// Caveats that belong with every list of candidates, in text and JSON alike.
pub const NOTES: [&str; 2] = [
    "A build that still passes does not prove a feature is unused: `cfg(feature)` can change behaviour and tests can fail, so treat these as candidates.",
    "Times are wall-clock from a single measurement: treat them as a rough guide.",
];

/// A feature whose removal builds and saves size or drops crates.
#[derive(Debug, PartialEq)]
pub struct Candidate {
    /// A feature of the package, or `dep/feature` for one written on a dependency.
    pub feature: String,
    pub also_removed: Vec<String>,
    pub delta: Delta,
    pub dependency: Option<DepOrigin>,
}

#[derive(Debug, PartialEq)]
pub struct Unused {
    pub package: String,
    pub baseline_bytes: Option<u64>,
    /// Largest size saving first, then the largest time saving.
    pub candidates: Vec<Candidate>,
    /// Features that cannot be removed because the package no longer builds without them.
    pub required: usize,
    /// Features whose removal builds but changes neither the binary size nor the crates.
    pub no_effect: usize,
    /// Of the features that built without, those another workspace member also switches on:
    /// the numbers are for this package alone.
    pub kept_on: Vec<KeptOn>,
}

fn saves_something(delta: &Delta) -> bool {
    delta.bytes.is_some_and(|bytes| bytes > 0) || !delta.removed_crates.is_empty()
}

/// Picks the removal candidates out of an ablation.
///
/// Time is not a condition: a single wall-clock measurement is too noisy to decide on.
#[must_use]
pub fn find(ablation: Ablation) -> Unused {
    let mut candidates = Vec::new();
    let mut required: usize = 0;
    let mut no_effect: usize = 0;
    let built: BTreeSet<&str> = ablation
        .rows
        .iter()
        .filter(|row| matches!(row.outcome, Outcome::Built(_)))
        .map(|row| row.feature.as_str())
        .collect();
    let kept_on = ablation
        .kept_on
        .iter()
        .filter(|k| built.contains(k.feature.as_str()))
        .cloned()
        .collect();
    for row in ablation.rows {
        match row.outcome {
            Outcome::Failed(_) => required = required.saturating_add(1),
            Outcome::Built(delta) if saves_something(&delta) => candidates.push(Candidate {
                feature: row.feature,
                also_removed: row.also_removed,
                delta,
                dependency: row.dependency,
            }),
            Outcome::Built(_) => no_effect = no_effect.saturating_add(1),
        }
    }
    candidates.sort_by(|a, b| {
        b.delta
            .bytes
            .cmp(&a.delta.bytes)
            .then_with(|| b.delta.seconds.total_cmp(&a.delta.seconds))
    });
    Unused {
        package: ablation.package,
        baseline_bytes: ablation.baseline_bytes,
        candidates,
        required,
        no_effect,
        kept_on,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ablate::Row;

    fn built(feature: &str, bytes: Option<i64>, seconds: f64, removed: &[&str]) -> Row {
        Row {
            feature: feature.to_owned(),
            also_removed: Vec::new(),
            dependency: None,
            outcome: Outcome::Built(Delta {
                bytes,
                seconds,
                removed_crates: removed.iter().map(|c| (*c).to_owned()).collect(),
                crate_bytes: Vec::new(),
            }),
        }
    }

    fn failed(feature: &str) -> Row {
        Row {
            feature: feature.to_owned(),
            also_removed: Vec::new(),
            dependency: None,
            outcome: Outcome::Failed("error: nope".to_owned()),
        }
    }

    fn ablation(rows: Vec<Row>) -> Ablation {
        Ablation {
            package: "app v0.1.0".to_owned(),
            baseline_bytes: Some(1000),
            rows,
            kept_on: Vec::new(),
        }
    }

    fn names(unused: &Unused) -> Vec<&str> {
        unused
            .candidates
            .iter()
            .map(|c| c.feature.as_str())
            .collect()
    }

    #[test]
    fn kept_on_is_carried_over_for_features_that_built_but_not_for_failed_ones() {
        let kept = |feature: &str| KeptOn {
            feature: feature.to_owned(),
            by: vec!["other feature \"x\"".to_owned()],
        };
        let mut input = ablation(vec![
            built("saves", Some(10), 0.0, &[]),
            built("nothing", Some(0), 0.0, &[]),
            failed("needed"),
        ]);
        input.kept_on = vec![kept("saves"), kept("nothing"), kept("needed")];

        let unused = find(input);

        assert_eq!(unused.kept_on, vec![kept("saves"), kept("nothing")]);
    }

    #[test]
    fn a_size_saving_makes_a_candidate() {
        let unused = find(ablation(vec![built("tls", Some(10), 0.0, &[])]));

        assert_eq!(names(&unused), vec!["tls"]);
    }

    #[test]
    fn a_vanished_crate_makes_a_candidate_even_without_a_size_saving() {
        let unused = find(ablation(vec![built("lib", Some(0), 0.0, &["dep v1.0.0"])]));

        assert_eq!(names(&unused), ["lib"]);
    }

    #[test]
    fn without_a_binary_only_vanished_crates_count() {
        let unused = find(ablation(vec![
            built("gone", None, 0.0, &["dep v1.0.0"]),
            built("same", None, 5.0, &[]),
        ]));

        assert_eq!(names(&unused), ["gone"]);
        assert_eq!(unused.no_effect, 1);
    }

    #[test]
    fn time_alone_is_not_a_reason() {
        let unused = find(ablation(vec![built("slow", Some(0), 9.0, &[])]));

        assert_eq!(names(&unused), Vec::<&str>::new());
        assert_eq!(unused.no_effect, 1);
    }

    #[test]
    fn a_feature_that_grows_the_binary_when_removed_is_not_a_candidate() {
        let unused = find(ablation(vec![built("odd", Some(-5), 0.0, &[])]));

        assert_eq!(names(&unused), Vec::<&str>::new());
        assert_eq!(unused.no_effect, 1);
    }

    #[test]
    fn features_the_package_cannot_build_without_are_counted_not_listed() {
        let unused = find(ablation(vec![
            failed("std"),
            built("tls", Some(1), 0.0, &[]),
        ]));

        assert_eq!(names(&unused), vec!["tls"]);
        assert_eq!(unused.required, 1);
        assert_eq!(unused.no_effect, 0);
    }

    #[test]
    fn candidates_are_ordered_by_size_then_time() {
        let unused = find(ablation(vec![
            built("small", Some(5), 9.0, &[]),
            built("slow", Some(50), 3.0, &[]),
            built("fast", Some(50), 1.0, &[]),
        ]));

        assert_eq!(names(&unused), ["slow", "fast", "small"]);
    }

    #[test]
    fn what_was_removed_along_with_a_feature_is_kept() {
        let mut row = built("std", Some(3), 0.0, &[]);
        row.also_removed = vec!["default".to_owned()];

        let unused = find(ablation(vec![row]));

        assert_eq!(
            unused.candidates.first().map(|c| c.also_removed.clone()),
            Some(vec!["default".to_owned()])
        );
    }

    #[test]
    fn where_a_dependency_feature_was_written_is_kept() {
        use crate::ablate::DepOrigin;
        use crate::dep_features::Place;
        let mut row = built("ext/heavy", Some(3), 0.0, &["leaf v0.1.0"]);
        let origin = DepOrigin {
            package: "ext".to_owned(),
            key: "ext".to_owned(),
            feature: "heavy".to_owned(),
            places: vec![Place::WorkspaceRoot],
        };
        row.dependency = Some(origin.clone());

        let unused = find(ablation(vec![row]));

        assert_eq!(
            unused.candidates.first().map(|c| c.dependency.clone()),
            Some(Some(origin))
        );
    }
}
