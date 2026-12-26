//! The marginal cost of each feature: build once as asked, then once per feature with that
//! feature removed, and compare.
//!
//! Cargo cannot subtract a feature, so a build without one is assembled from the other side:
//! the package's enabled features are worked out from its `[features]` table, and the build
//! is `--no-default-features --features <what remains>`. Features of *other* packages are
//! left to cargo's own resolver.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::cargo_args::{BuildSelection, CargoError, cargo};
use crate::cargo_build::{self, BuildError, ReportBuild, TimeOptions};
use crate::cargo_messages::BuiltUnit;
use crate::cargo_metadata::{self, FeatureMap, OwnFeatures};
use crate::dep_features::{DepFeature, Place};
use crate::dep_session::{self, Session};
use crate::symbols;
use crate::timings::{self, Timings};
use crate::unification::{self, KeptOn};
use crate::workspace::{Member, Status, Workspace};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("`ablate` examines one package; pass a single -p (got {0})")]
    SeveralPackages(usize),
    #[error("`{0}` is not a feature of this package")]
    UnknownFeature(String),
    #[error("feature `{0}` is not enabled in the baseline build, so there is nothing to remove")]
    NotEnabled(String),
    #[error("the package has no enabled feature to remove")]
    NothingToRemove,
    #[error("the baseline build failed: {0}")]
    Baseline(#[source] BuildError),
    #[error(transparent)]
    Metadata(#[from] cargo_metadata::Error),
    #[error("failed to create a target directory: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Timings(#[from] timings::ParseError),
    #[error(transparent)]
    Symbols(#[from] symbols::Error),
    #[error(transparent)]
    Unification(#[from] unification::Error),
    #[error(transparent)]
    Session(#[from] dep_session::Error),
    #[error("a size difference does not fit in 64 bits")]
    Overflow,
}

#[derive(Debug, Clone, clap::Args)]
pub struct AblateOptions {
    #[command(flatten)]
    pub options: TimeOptions,
    /// Feature to remove, once per feature; default: every enabled feature of the package
    #[arg(long = "feature", value_name = "FEATURE")]
    pub feature: Vec<String>,
    /// Binary to size when the package builds several
    #[arg(long)]
    pub bin: Option<String>,
    /// List the builds that would run, without running them
    #[arg(long)]
    pub plan: bool,
    /// Examine every member of the workspace, one after the other, instead of one package
    #[arg(long, conflicts_with_all = ["package", "feature", "bin"])]
    pub workspace: bool,
    /// Also remove each feature written out on a dependency (`tokio = { features = ["full"] }`),
    /// as `dep/feature`. Every build then runs in a throw-away copy of the project: your
    /// Cargo.toml is never changed
    #[arg(long)]
    pub dep_features: bool,
}

/// The features a build with these flags asks for by name: the requested ones and
/// `default`, or all of them.
#[must_use]
pub fn requested_features(map: &FeatureMap, selection: &BuildSelection) -> BTreeSet<String> {
    if selection.all_features {
        return map.keys().cloned().collect();
    }
    let mut roots: BTreeSet<String> = selection
        .features
        .iter()
        .flat_map(|list| list.split([',', ' ']))
        .map(str::trim)
        .filter(|f| map.contains_key(*f))
        .map(str::to_owned)
        .collect();
    if !selection.no_default_features && map.contains_key("default") {
        roots.insert("default".to_owned());
    }
    roots
}

/// `roots` and every feature of the same package they switch on, transitively.
///
/// `dep:x` and `dep/feat` entries enable things elsewhere and are not followed.
#[must_use]
pub fn expand(map: &FeatureMap, roots: &BTreeSet<String>) -> BTreeSet<String> {
    let mut pending: Vec<&String> = roots.iter().collect();
    let mut enabled = BTreeSet::new();
    while let Some(next) = pending.pop() {
        if let Some(enables) = map.get(next) {
            if enabled.insert(next.clone()) {
                pending.extend(
                    enables
                        .iter()
                        .filter(|e| !e.starts_with("dep:") && !e.contains('/'))
                        .filter(|e| map.contains_key(*e)),
                );
            }
        }
    }
    enabled
}

/// One build without a feature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub feature: String,
    /// Enabled features that switch `feature` on, so they cannot stay.
    pub also_removed: Vec<String>,
    /// What the build is given with `--no-default-features --features`.
    pub features: Vec<String>,
}

/// The builds that remove each of `targets` (every enabled feature when empty).
///
/// What a build keeps is what the `roots` that survive switch on, not the whole enabled set:
/// a feature enabled only by a removed one (an optional dependency, say) goes with it.
///
/// # Errors
/// Fails when a target is not a feature of the package, or is not enabled.
pub fn variants(
    map: &FeatureMap,
    roots: &BTreeSet<String>,
    targets: &[String],
) -> Result<Vec<Variant>, Error> {
    let enabled = expand(map, roots);
    let targets: Vec<&String> = if targets.is_empty() {
        enabled.iter().collect()
    } else {
        targets.iter().collect()
    };
    if targets.is_empty() {
        return Err(Error::NothingToRemove);
    }
    targets
        .into_iter()
        .map(|feature| {
            if !map.contains_key(feature) {
                return Err(Error::UnknownFeature(feature.clone()));
            }
            if !enabled.contains(feature) {
                return Err(Error::NotEnabled(feature.clone()));
            }
            let mut removed: BTreeSet<&String> = BTreeSet::from([feature]);
            loop {
                let more: Vec<&String> = enabled
                    .iter()
                    .filter(|g| !removed.contains(g))
                    .filter(|g| {
                        map.get(*g)
                            .is_some_and(|enables| enables.iter().any(|e| removed.contains(e)))
                    })
                    .collect();
                if more.is_empty() {
                    break;
                }
                removed.extend(more);
            }
            Ok(Variant {
                feature: feature.clone(),
                also_removed: removed
                    .iter()
                    .filter(|f| **f != feature)
                    .map(|f| (*f).clone())
                    .collect(),
                features: expand(
                    map,
                    &roots
                        .iter()
                        .filter(|r| !removed.contains(r))
                        .cloned()
                        .collect(),
                )
                .into_iter()
                .collect(),
            })
        })
        .collect()
}

impl Variant {
    /// The selection that builds without this feature.
    #[must_use]
    pub fn selection(&self, base: &BuildSelection) -> BuildSelection {
        BuildSelection {
            features: (!self.features.is_empty()).then(|| self.features.join(",")),
            no_default_features: true,
            all_features: false,
            ..base.clone()
        }
    }
}

/// The cargo command line of a build, for `--plan`.
fn command_line(selection: &BuildSelection, options: &TimeOptions, bin: Option<&str>) -> String {
    let mut cmd = cargo();
    cmd.args(["build", "--timings"]);
    if let Some(bin) = bin {
        cmd.args(["--bin", bin]);
    }
    if options.release {
        cmd.arg("--release");
    }
    selection.apply(&mut cmd);
    std::iter::once(cmd.get_program())
        .chain(cmd.get_args())
        .map(|a| a.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, PartialEq, Eq)]
pub struct PlannedBuild {
    /// `None` for the baseline.
    pub feature: Option<String>,
    pub also_removed: Vec<String>,
    pub command: String,
    /// The build removes a feature written on a dependency (`feature` is `dep/feature`).
    pub dependency: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub package: String,
    pub builds: Vec<PlannedBuild>,
    /// Every build runs in a throw-away copy of the project.
    pub in_copy: bool,
}

struct Prepared {
    own: OwnFeatures,
    baseline: BuildSelection,
    variants: Vec<Variant>,
    /// The dependency features to remove, when `--dep-features` asked for them.
    deps: Vec<DepFeature>,
}

/// The dependency features to measure: all of them, or the `dep/feature` names among
/// `requested` when features were named.
fn dependency_targets(options: &AblateOptions, package: &str) -> Result<Vec<DepFeature>, Error> {
    if !options.dep_features {
        return Ok(Vec::new());
    }
    let all = cargo_metadata::dependency_features(&options.options.build, package)?;
    if options.feature.is_empty() {
        return Ok(all);
    }
    for name in options.feature.iter().filter(|f| f.contains('/')) {
        if !all.iter().any(|d| d.label() == *name) {
            return Err(Error::UnknownFeature(name.clone()));
        }
    }
    Ok(all
        .into_iter()
        .filter(|d| options.feature.contains(&d.label()))
        .collect())
}

fn prepare(options: &AblateOptions) -> Result<Prepared, Error> {
    let build = &options.options.build;
    if build.package.len() > 1 {
        return Err(Error::SeveralPackages(build.package.len()));
    }
    let own = cargo_metadata::own_features(build)?;
    let roots = requested_features(&own.features, build);
    let deps = dependency_targets(options, &own.package)?;
    // `dep/feature` names are not features of this package; with them alone, only those run.
    let own_targets: Vec<String> = options
        .feature
        .iter()
        .filter(|f| !(options.dep_features && f.contains('/')))
        .cloned()
        .collect();
    let dependencies_only =
        options.dep_features && !options.feature.is_empty() && own_targets.is_empty();
    let variants = if dependencies_only {
        Vec::new()
    } else {
        match variants(&own.features, &roots, &own_targets) {
            Err(Error::NothingToRemove) if !deps.is_empty() => Vec::new(),
            other => other?,
        }
    };
    Ok(Prepared {
        baseline: build.clone(),
        variants,
        deps,
        own,
    })
}

/// The builds `run` would perform, without performing them.
///
/// # Errors
/// Fails when the package or its features cannot be worked out.
pub fn plan(options: &AblateOptions) -> Result<Plan, Error> {
    let prepared = prepare(options)?;
    let line = |selection: &BuildSelection| {
        command_line(selection, &options.options, options.bin.as_deref())
    };
    let mut builds = vec![PlannedBuild {
        feature: None,
        also_removed: Vec::new(),
        command: line(&prepared.baseline),
        dependency: false,
    }];
    builds.extend(prepared.variants.iter().map(|v| PlannedBuild {
        feature: Some(v.feature.clone()),
        also_removed: v.also_removed.clone(),
        command: line(&v.selection(&prepared.baseline)),
        dependency: false,
    }));
    builds.extend(prepared.deps.iter().map(|d| PlannedBuild {
        feature: Some(d.label()),
        also_removed: Vec::new(),
        command: line(&prepared.baseline),
        dependency: true,
    }));
    Ok(Plan {
        package: prepared.own.package,
        builds,
        in_copy: !prepared.deps.is_empty(),
    })
}

/// What one build produced, ready to be compared.
#[derive(Debug)]
pub struct Measurement {
    /// Size of the linked binary; `None` when the package builds none.
    pub binary_bytes: Option<u64>,
    pub crate_sizes: Option<BTreeMap<String, u64>>,
    pub timings: Timings,
    pub units: Vec<BuiltUnit>,
}

fn measure(built: &ReportBuild) -> Result<Measurement, Error> {
    Ok(Measurement {
        binary_bytes: built
            .binary
            .as_deref()
            .map(|bytes| u64::try_from(bytes.len()).map_err(|_| Error::Overflow))
            .transpose()?,
        crate_sizes: built
            .binary
            .as_deref()
            .map(symbols::sizes_by_crate)
            .transpose()?,
        timings: timings::parse(&built.timings_html)?,
        units: built.units.clone(),
    })
}

/// What removing a feature changed.
#[derive(Debug, PartialEq)]
pub struct Delta {
    /// Binary size saved; `None` when there is no binary.
    pub bytes: Option<i64>,
    /// Wall-clock seconds saved: the units that disappeared, plus the package's own
    /// recompile difference. An estimate from one measurement.
    pub seconds: f64,
    /// Packages that are in the baseline build but not in this one.
    pub removed_crates: Vec<String>,
    /// Per-crate size saved, largest first; crates whose size did not change are left out.
    pub crate_bytes: Vec<(String, i64)>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Built(Delta),
    /// The first line of the compiler's error.
    Failed(String),
}

#[derive(Debug, PartialEq)]
pub struct Row {
    /// A feature of the package, or `dep/feature` for one written on a dependency.
    pub feature: String,
    pub also_removed: Vec<String>,
    pub outcome: Outcome,
    /// Set for a feature written on a dependency declaration.
    pub dependency: Option<DepOrigin>,
}

/// Where a dependency feature was written, so that a fix can name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepOrigin {
    /// The dependency's package name.
    pub package: String,
    /// What the manifest calls it.
    pub key: String,
    pub feature: String,
    /// Empty when the feature was not found in the manifest (the row is then a failure).
    pub places: Vec<Place>,
}

#[derive(Debug, PartialEq)]
pub struct Ablation {
    pub package: String,
    /// Binary size of the baseline build; `None` when there is no binary.
    pub baseline_bytes: Option<u64>,
    /// Rows by size saved, largest first; failed builds last.
    pub rows: Vec<Row>,
    /// Features another workspace member also switches on. Each row is measured with only
    /// this package built, so for these a whole-workspace build saves less than the row says.
    pub kept_on: Vec<KeptOn>,
}

type UnitKey<'a> = (&'a str, &'a str, &'a [String]);

fn unit_seconds(timings: &Timings) -> BTreeMap<(&str, &str, Vec<String>), f64> {
    let mut seconds = BTreeMap::new();
    for unit in &timings.units {
        let mut features = unit.features.clone();
        features.sort();
        features.dedup();
        *seconds
            .entry((unit.name.as_str(), unit.version.as_str(), features))
            .or_insert(0.0) += unit.duration;
    }
    seconds
}

fn signed_diff(base: u64, without: u64) -> Result<i64, Error> {
    let to_signed = |n: u64| i64::try_from(n).map_err(|_| Error::Overflow);
    to_signed(base)?
        .checked_sub(to_signed(without)?)
        .ok_or(Error::Overflow)
}

/// Compares the baseline with a build that has a feature removed.
///
/// # Errors
/// Fails when a size difference overflows.
pub fn compare(root: &str, base: &Measurement, without: &Measurement) -> Result<Delta, Error> {
    let in_base: BTreeSet<UnitKey<'_>> = base
        .units
        .iter()
        .map(|u| (u.name.as_str(), u.version.as_str(), u.features.as_slice()))
        .collect();
    let in_without: BTreeSet<UnitKey<'_>> = without
        .units
        .iter()
        .map(|u| (u.name.as_str(), u.version.as_str(), u.features.as_slice()))
        .collect();
    let base_seconds = unit_seconds(&base.timings);
    let without_seconds = unit_seconds(&without.timings);
    let seconds_of = |all: &BTreeMap<(&str, &str, Vec<String>), f64>,
                      (name, version, features): UnitKey<'_>| {
        all.get(&(name, version, features.to_vec()))
            .copied()
            .unwrap_or(0.0)
    };

    // Units that vanished save their baseline time; units that appeared (a dependency
    // recompiled with other features) cost what they took in this build.
    let vanished: f64 = in_base
        .difference(&in_without)
        .filter(|(name, ..)| *name != root)
        .map(|key| seconds_of(&base_seconds, *key))
        .sum();
    let appeared: f64 = in_without
        .difference(&in_base)
        .filter(|(name, ..)| *name != root)
        .map(|key| seconds_of(&without_seconds, *key))
        .sum();
    let own = |all: &BTreeMap<(&str, &str, Vec<String>), f64>| -> f64 {
        all.iter()
            .filter(|((name, ..), _)| *name == root)
            .map(|(_, s)| *s)
            .sum()
    };
    let seconds = vanished - appeared + (own(&base_seconds) - own(&without_seconds));

    let packages = |units: &BTreeSet<UnitKey<'_>>| -> BTreeSet<(String, String)> {
        units
            .iter()
            .filter(|(name, ..)| *name != root)
            .map(|(name, version, _)| ((*name).to_owned(), (*version).to_owned()))
            .collect()
    };
    let kept = packages(&in_without);
    let removed_crates = packages(&in_base)
        .difference(&kept)
        .map(|(name, version)| format!("{name} v{version}"))
        .collect();

    let bytes = match (base.binary_bytes, without.binary_bytes) {
        (Some(before), Some(after)) => Some(signed_diff(before, after)?),
        _ => None,
    };
    let mut crate_bytes = Vec::new();
    if let (Some(before), Some(after)) = (&base.crate_sizes, &without.crate_sizes) {
        let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
        for name in names {
            let diff = signed_diff(
                before.get(name).copied().unwrap_or(0),
                after.get(name).copied().unwrap_or(0),
            )?;
            if diff != 0 {
                crate_bytes.push((name.clone(), diff));
            }
        }
        crate_bytes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }
    Ok(Delta {
        bytes,
        seconds,
        removed_crates,
        crate_bytes,
    })
}

fn sort_rows(rows: &mut [Row]) {
    let key = |row: &Row| match &row.outcome {
        Outcome::Built(delta) => Some((delta.bytes, delta.seconds)),
        Outcome::Failed(_) => None,
    };
    rows.sort_by(|a, b| match (key(a), key(b)) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some((bytes_a, secs_a)), Some((bytes_b, secs_b))) => bytes_b
            .cmp(&bytes_a)
            .then_with(|| secs_b.total_cmp(&secs_a)),
    });
}

pub(crate) fn first_line(error: &BuildError) -> String {
    let text = match error {
        BuildError::Cargo(CargoError::Failed { detail, .. }) => detail.clone(),
        other => other.to_string(),
    };
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("unknown error")
        .to_owned()
}

/// Builds the baseline and every variant, one after the other, into one shared target
/// directory, and compares them. `progress` is told what is about to be built.
///
/// A variant that does not compile becomes a failed row; the baseline failing is an error.
///
/// # Errors
/// Fails when the baseline cannot be built or measured, or the features cannot be worked out.
pub fn run(options: &AblateOptions, progress: &mut dyn FnMut(&str)) -> Result<Ablation, Error> {
    let prepared = prepare(options)?;
    let package = prepared.own.package.clone();
    // Before the builds: a failure here should not cost a full ablation.
    let kept_on = unification::find(
        &package,
        &prepared.baseline,
        prepared.variants.iter().map(|v| v.feature.as_str()),
    )?;
    let session = if prepared.deps.is_empty() {
        None
    } else {
        Some(open_session(&prepared.own, progress)?)
    };
    // Every build, the baseline too, runs from the same place: a copy lives at another path,
    // and paths reach crate hashes and the build cache.
    let mut baseline_selection = prepared.baseline.clone();
    if let Some(session) = &session {
        baseline_selection.manifest_path = Some(session.manifest_path().to_path_buf());
    }
    let target_dir = tempfile::tempdir()?;
    let bin = options.bin.as_deref();
    let build_in = |dir: &Path, selection: &BuildSelection| {
        let with = TimeOptions {
            build: selection.clone(),
            release: options.options.release,
            jobs: options.options.jobs,
        };
        cargo_build::run_for_report_in(dir, &with, bin)
    };
    let total = prepared
        .variants
        .len()
        .saturating_add(prepared.deps.len())
        .saturating_add(1);

    progress(&format!("baseline (1/{total})"));
    let baseline =
        measure(&build_in(target_dir.path(), &baseline_selection).map_err(Error::Baseline)?)?;

    let mut rows = Vec::new();
    let mut seen: BTreeMap<Vec<String>, Result<Measurement, String>> = BTreeMap::new();
    for (i, variant) in prepared.variants.iter().enumerate() {
        progress(&format!(
            "without `{}` ({}/{total})",
            variant.feature,
            i.saturating_add(2),
        ));
        // Two features can leave the same remainder (`std` and the `default` that enables it).
        // The second build would be all cache hits and measure nothing, so reuse the first.
        let result = match seen.entry(variant.features.clone()) {
            Entry::Occupied(done) => done.into_mut(),
            Entry::Vacant(slot) => slot.insert(
                match build_in(target_dir.path(), &variant.selection(&baseline_selection)) {
                    Ok(built) => Ok(measure(&built)?),
                    Err(error) => Err(first_line(&error)),
                },
            ),
        };
        let outcome = match result {
            Ok(without) => Outcome::Built(compare(&package, &baseline, without)?),
            Err(error) => Outcome::Failed(error.clone()),
        };
        rows.push(Row {
            feature: variant.feature.clone(),
            also_removed: variant.also_removed.clone(),
            outcome,
            dependency: None,
        });
    }
    if let Some(session) = &session {
        for (i, dep) in prepared.deps.iter().enumerate() {
            progress(&format!(
                "without `{}` written on the dependency ({}/{total})",
                dep.label(),
                i.saturating_add(prepared.variants.len()).saturating_add(2),
            ));
            let (outcome, places) =
                measure_without_dependency_feature(session, dep, &package, &baseline, || {
                    build_in(target_dir.path(), &baseline_selection)
                })?;
            rows.push(Row {
                feature: dep.label(),
                also_removed: Vec::new(),
                outcome,
                dependency: Some(DepOrigin {
                    package: dep.package.clone(),
                    key: dep.key.clone(),
                    feature: dep.feature.clone(),
                    places,
                }),
            });
        }
    }
    sort_rows(&mut rows);
    Ok(Ablation {
        package,
        baseline_bytes: baseline.binary_bytes,
        rows,
        kept_on,
    })
}

/// Copies the project for the builds that edit a manifest, and says so: a big copy is slow
/// to make and every build runs from it.
fn open_session(own: &OwnFeatures, progress: &mut dyn FnMut(&str)) -> Result<Session, Error> {
    let session = Session::open(own)?;
    let copy = session.copy();
    let mib = copy.bytes.checked_div(1_048_576).unwrap_or(0);
    let large = if copy.bytes > crate::project_copy::LARGE_COPY_BYTES {
        "; that is large, so check for files that do not belong in the build"
    } else {
        ""
    };
    progress(&format!(
        "a throw-away copy of the project ({} files, {mib} MiB){large}",
        copy.files
    ));
    Ok(session)
}

/// Builds with `dep` taken out of the copy's manifest, then puts the manifest back whatever
/// came of the build. A feature that is not in the manifest, or a build that fails, is a
/// failed row, not an error.
fn measure_without_dependency_feature(
    session: &Session,
    dep: &DepFeature,
    package: &str,
    baseline: &Measurement,
    run_build: impl FnOnce() -> Result<ReportBuild, BuildError>,
) -> Result<(Outcome, Vec<Place>), Error> {
    let places = match session.remove(dep) {
        Ok(places) => places,
        Err(dep_session::Error::Edit(not_found)) => {
            session.restore()?;
            return Ok((Outcome::Failed(not_found.to_string()), Vec::new()));
        }
        Err(other) => {
            // Best effort: the error being returned is the one that matters.
            session.restore().ok();
            return Err(other.into());
        }
    };
    let result = run_build();
    session.restore()?;
    let outcome = match result {
        Ok(done) => Outcome::Built(compare(package, baseline, &measure(&done)?)?),
        Err(error) => Outcome::Failed(first_line(&error)),
    };
    Ok((outcome, places))
}

/// A member with no enabled feature has nothing to measure: it is left out rather than
/// failing the whole workspace.
fn entry_of<T>(result: Result<T, Error>) -> Result<Status<T>, Error> {
    match result {
        Ok(value) => Ok(Status::Done(value)),
        Err(Error::NothingToRemove) => {
            Ok(Status::Skipped("no enabled feature to remove".to_owned()))
        }
        Err(other) => Err(other),
    }
}

/// Runs `f` for each workspace member as if `-p <member>` had been given.
fn per_member<T>(
    options: &AblateOptions,
    mut f: impl FnMut(&AblateOptions) -> Result<T, Error>,
) -> Result<Workspace<T>, Error> {
    let mut members = Vec::new();
    for package in cargo_metadata::members(&options.options.build)? {
        let mut one = options.clone();
        one.options.build.package = vec![package.clone()];
        members.push(Member {
            package,
            status: entry_of(f(&one))?,
        });
    }
    Ok(Workspace { members })
}

/// [`run`] for every member of the workspace. `progress` is told which member each step is for.
///
/// # Errors
/// Fails when any member's `run` does, except for members with nothing to remove.
pub fn run_workspace(
    options: &AblateOptions,
    progress: &mut dyn FnMut(&str),
) -> Result<Workspace<Ablation>, Error> {
    per_member(options, |one| {
        let member = one.options.build.package.join(",");
        run(one, &mut |step| progress(&format!("{member}: {step}")))
    })
}

/// [`plan`] for every member of the workspace.
///
/// # Errors
/// Fails when any member's `plan` does, except for members with nothing to remove.
pub fn plan_workspace(options: &AblateOptions) -> Result<Workspace<Plan>, Error> {
    per_member(options, plan)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_support::timings_of;

    fn map(entries: &[(&str, &[&str])]) -> FeatureMap {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.iter().map(|s| (*s).to_owned()).collect()))
            .collect()
    }

    fn selection(features: Option<&str>, no_default: bool, all: bool) -> BuildSelection {
        BuildSelection {
            manifest_path: None,
            package: Vec::new(),
            features: features.map(str::to_owned),
            no_default_features: no_default,
            all_features: all,
            target: None,
            resolution: crate::cargo_args::ResolutionFlags {
                locked: false,
                offline: false,
            },
        }
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    fn enabled(map: &FeatureMap, selection: &BuildSelection) -> BTreeSet<String> {
        expand(map, &requested_features(map, selection))
    }

    fn sample() -> FeatureMap {
        map(&[
            ("default", &["std"]),
            ("std", &["alloc"]),
            ("alloc", &[]),
            ("net", &["dep:tokio", "tokio/net"]),
            ("full", &["net", "std"]),
            ("tokio", &["dep:tokio"]),
        ])
    }

    #[test]
    fn a_member_with_nothing_to_remove_is_skipped_but_other_errors_stop_the_run() {
        assert_eq!(
            entry_of::<u8>(Err(Error::NothingToRemove)).unwrap(),
            Status::Skipped("no enabled feature to remove".to_owned())
        );
        assert_eq!(entry_of(Ok(3)).unwrap(), Status::Done(3));
        assert!(matches!(
            entry_of::<u8>(Err(Error::UnknownFeature("x".to_owned()))),
            Err(Error::UnknownFeature(_))
        ));
    }

    #[test]
    fn default_features_are_expanded_transitively() {
        let enabled = enabled(&sample(), &selection(None, false, false));

        assert_eq!(enabled, set(&["default", "std", "alloc"]));
    }

    #[test]
    fn requested_features_add_to_the_defaults_and_unknown_ones_are_ignored() {
        let enabled = enabled(
            &sample(),
            &selection(Some("full, bogus other/x"), false, false),
        );

        assert_eq!(enabled, set(&["default", "std", "alloc", "full", "net"]));
    }

    #[test]
    fn no_default_features_drops_the_defaults() {
        let enabled = enabled(&sample(), &selection(Some("alloc"), true, false));

        assert_eq!(enabled, set(&["alloc"]));
    }

    #[test]
    fn all_features_enables_every_own_feature() {
        let enabled = enabled(&sample(), &selection(None, false, true));

        assert_eq!(enabled.len(), 6);
    }

    #[test]
    fn dependency_entries_are_not_followed() {
        // `net` points at `dep:tokio` and `tokio/net`; neither enables the own feature `tokio`.
        let enabled = enabled(&sample(), &selection(Some("net"), true, false));

        assert_eq!(enabled, set(&["net"]));
    }

    #[test]
    fn removing_a_feature_also_removes_those_that_enable_it() {
        let map = sample();
        let roots = set(&["default"]);

        let built = variants(&map, &roots, &["std".to_owned()]).unwrap();

        assert_eq!(
            built,
            [Variant {
                feature: "std".to_owned(),
                also_removed: vec!["default".to_owned()],
                // `alloc` was on only because `std` enabled it.
                features: Vec::new(),
            }]
        );
    }

    #[test]
    fn removal_follows_chains_of_enabling_features() {
        let map = sample();
        let roots = set(&["default"]);

        let built = variants(&map, &roots, &["alloc".to_owned()]).unwrap();

        let only = built.first().unwrap();
        assert_eq!(only.also_removed, ["default", "std"]);
        assert_eq!(only.features, Vec::<String>::new());
    }

    #[test]
    fn without_targets_every_enabled_feature_is_removed_once() {
        let map = sample();
        let roots = set(&["default"]);

        let built = variants(&map, &roots, &[]).unwrap();

        let names: Vec<&str> = built.iter().map(|v| v.feature.as_str()).collect();
        assert_eq!(names, ["alloc", "default", "std"]);
    }

    #[test]
    fn a_leaf_feature_removal_leaves_the_rest_in_place() {
        let map = sample();
        let roots = set(&["default", "net"]);

        let built = variants(&map, &roots, &["net".to_owned()]).unwrap();

        let only = built.first().unwrap();
        assert_eq!(only.also_removed, Vec::<String>::new());
        assert_eq!(only.features, ["alloc", "default", "std"]);
    }

    #[test]
    fn a_feature_enabled_only_by_the_removed_one_goes_with_it() {
        // `extra` switches on the implicit optional-dependency feature `dep`.
        let map = map(&[
            ("default", &["std"]),
            ("std", &[]),
            ("extra", &["dep"]),
            ("dep", &["dep:dep"]),
        ]);
        let roots = set(&["default", "extra"]);

        let built = variants(&map, &roots, &["extra".to_owned()]).unwrap();

        let only = built.first().unwrap();
        assert_eq!(only.features, ["default", "std"]);
    }

    #[test]
    fn a_feature_another_root_also_enables_stays() {
        let map = map(&[("a", &["shared"]), ("b", &["shared"]), ("shared", &[])]);
        let roots = set(&["a", "b"]);

        let built = variants(&map, &roots, &["a".to_owned()]).unwrap();

        assert_eq!(built.first().unwrap().features, ["b", "shared"]);
    }

    #[test]
    fn unknown_and_disabled_targets_are_rejected() {
        let map = sample();
        let roots = set(&["default"]);

        assert!(matches!(
            variants(&map, &roots, &["nope".to_owned()]).unwrap_err(),
            Error::UnknownFeature(f) if f == "nope"
        ));
        assert!(matches!(
            variants(&map, &roots, &["net".to_owned()]).unwrap_err(),
            Error::NotEnabled(f) if f == "net"
        ));
        assert!(matches!(
            variants(&map, &BTreeSet::new(), &[]).unwrap_err(),
            Error::NothingToRemove
        ));
    }

    #[test]
    fn a_variant_selection_replaces_the_feature_flags() {
        let base = selection(Some("full"), false, true);
        let variant = Variant {
            feature: "net".to_owned(),
            also_removed: Vec::new(),
            features: vec!["a".to_owned(), "b".to_owned()],
        };

        let chosen = variant.selection(&base);

        assert_eq!(chosen.features.as_deref(), Some("a,b"));
        assert!(chosen.no_default_features);
        assert!(!chosen.all_features);
    }

    #[test]
    fn an_empty_variant_passes_no_features_flag_at_all() {
        let variant = Variant {
            feature: "x".to_owned(),
            also_removed: Vec::new(),
            features: Vec::new(),
        };

        let chosen = variant.selection(&selection(Some("x"), false, false));

        assert_eq!(chosen.features, None);
        assert!(chosen.no_default_features);
    }

    fn unit_json(i: usize, name: &str, features: &str, duration: f64) -> String {
        format!(
            r#"{{"i":{i},"name":"{name}","version":"1.0.0","mode":"todo","target":"","features":[{features}],"start":0.0,"duration":{duration},"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}}"#
        )
    }

    fn built(name: &str, features: &[&str]) -> BuiltUnit {
        BuiltUnit {
            name: name.to_owned(),
            version: "1.0.0".to_owned(),
            features: features.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn sizes(entries: &[(&str, u64)]) -> BTreeMap<String, u64> {
        entries.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    }

    #[test]
    fn a_vanished_crate_saves_its_time_and_the_root_its_recompile_difference() {
        let base = Measurement {
            binary_bytes: Some(1000),
            crate_sizes: Some(sizes(&[("app", 100), ("dep", 40)])),
            timings: timings_of(&format!(
                "{},{}",
                unit_json(0, "app", r#""x""#, 1.0),
                unit_json(1, "dep", "", 3.0)
            )),
            units: vec![built("app", &["x"]), built("dep", &[])],
        };
        let without = Measurement {
            binary_bytes: Some(950),
            crate_sizes: Some(sizes(&[("app", 90)])),
            timings: timings_of(&unit_json(0, "app", "", 0.75)),
            units: vec![built("app", &[])],
        };

        let delta = compare("app", &base, &without).unwrap();

        assert_eq!(delta.bytes, Some(50));
        assert!((delta.seconds - 3.25).abs() < 1e-9, "{}", delta.seconds);
        assert_eq!(delta.removed_crates, ["dep v1.0.0"]);
        assert_eq!(
            delta.crate_bytes,
            [("dep".to_owned(), 40), ("app".to_owned(), 10)]
        );
    }

    #[test]
    fn a_fresh_dependency_is_not_a_removed_one() {
        // `dep` is cached in the second build: absent from its timings, present in its units.
        let base = Measurement {
            binary_bytes: None,
            crate_sizes: None,
            timings: timings_of(&format!(
                "{},{}",
                unit_json(0, "app", "", 1.0),
                unit_json(1, "dep", "", 3.0)
            )),
            units: vec![built("app", &[]), built("dep", &[])],
        };
        let without = Measurement {
            binary_bytes: None,
            crate_sizes: None,
            timings: timings_of(&unit_json(0, "app", "", 1.0)),
            units: vec![built("app", &[]), built("dep", &[])],
        };

        let delta = compare("app", &base, &without).unwrap();

        assert_eq!(delta.removed_crates, Vec::<String>::new());
        assert!(delta.seconds.abs() < 1e-9, "{}", delta.seconds);
        assert_eq!(delta.bytes, None);
    }

    #[test]
    fn a_dependency_rebuilt_with_fewer_features_saves_only_the_difference() {
        let base = Measurement {
            binary_bytes: None,
            crate_sizes: None,
            timings: timings_of(&format!(
                "{},{}",
                unit_json(0, "app", "", 1.0),
                unit_json(1, "dep", r#""big""#, 5.0)
            )),
            units: vec![built("app", &[]), built("dep", &["big"])],
        };
        let without = Measurement {
            binary_bytes: None,
            crate_sizes: None,
            timings: timings_of(&format!(
                "{},{}",
                unit_json(0, "app", "", 1.0),
                unit_json(1, "dep", "", 2.0)
            )),
            units: vec![built("app", &[]), built("dep", &[])],
        };

        let delta = compare("app", &base, &without).unwrap();

        assert!((delta.seconds - 3.0).abs() < 1e-9, "{}", delta.seconds);
        assert!(delta.removed_crates.is_empty(), "the crate itself remains");
    }

    fn row(feature: &str, bytes: Option<i64>, seconds: f64) -> Row {
        Row {
            feature: feature.to_owned(),
            also_removed: Vec::new(),
            dependency: None,
            outcome: Outcome::Built(Delta {
                bytes,
                seconds,
                removed_crates: Vec::new(),
                crate_bytes: Vec::new(),
            }),
        }
    }

    #[test]
    fn rows_are_ordered_by_size_saved_with_failures_last() {
        let mut rows = vec![
            Row {
                feature: "broken".to_owned(),
                also_removed: Vec::new(),
                dependency: None,
                outcome: Outcome::Failed("error".to_owned()),
            },
            row("small", Some(10), 9.0),
            row("big", Some(500), 1.0),
            row("tie-slow", Some(10), 12.0),
        ];

        sort_rows(&mut rows);

        let order: Vec<&str> = rows.iter().map(|r| r.feature.as_str()).collect();
        assert_eq!(order, ["big", "tie-slow", "small", "broken"]);
    }

    #[test]
    fn rows_without_sizes_are_ordered_by_time() {
        let mut rows = vec![row("fast", None, 1.0), row("slow", None, 4.0)];

        sort_rows(&mut rows);

        assert_eq!(rows.first().map(|r| r.feature.as_str()), Some("slow"));
    }

    #[test]
    fn a_failure_is_summarised_by_the_first_line_of_the_error() {
        let error = BuildError::Cargo(CargoError::Failed {
            what: "cargo build",
            detail: "\nerror[E0425]: cannot find value `x`\n  --> src/lib.rs:1:1".to_owned(),
        });

        assert_eq!(first_line(&error), "error[E0425]: cannot find value `x`");
    }
}
