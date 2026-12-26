//! Machine-readable (`--json`) renderings of the command results.
//!
//! These structs are the output schema; they are separate from the internal types so that
//! refactoring the latter does not change what scripts see.

use serde::Serialize;

use crate::ablate::{Ablation, DepOrigin, Outcome, Plan};
use crate::breakdown::Breakdown;
use crate::cost::Cost;
use crate::dep_features::Place;
use crate::detail::Detail;
use crate::diff::{self, Diff, Kind, Verdict};
use crate::duplicates::{self, Duplicates, Saving, Unify};
use crate::incremental::Incremental;
use crate::kinds::{self, ByKind, KindTotal, UnitKind};
use crate::parallelism::{Limit, Parallelism};
use crate::suggest::{self, Suggestions};
use crate::symbols;
use crate::timings::Timings;
use crate::tree::Chain;
use crate::unification;
use crate::unused::{self, Unused};
use crate::whatif::WhatIf;
use crate::why_live;
use crate::workspace::{Status, Workspace};

/// Millisecond precision: more digits only show float noise (`0.32000000000000006`).
fn rounded(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

fn to_string<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    Ok(text)
}

#[derive(Serialize)]
struct FeatureLink {
    id: String,
    requested: bool,
}

#[derive(Serialize)]
struct Features {
    /// From the queried feature (first) to the root cause (last).
    chain: Vec<FeatureLink>,
}

/// # Errors
/// Fails only if serialisation does.
pub fn features(chain: &Chain) -> Result<String, serde_json::Error> {
    to_string(&Features {
        chain: chain
            .nodes
            .iter()
            .map(|n| FeatureLink {
                id: n.id.to_string(),
                requested: n.requested,
            })
            .collect(),
    })
}

#[derive(Serialize)]
struct TimeUnit {
    name: String,
    version: String,
    target: String,
    features: Vec<String>,
    seconds: f64,
    critical: bool,
    /// Compiler phases; only present with `--sections`, and empty for units without any.
    #[serde(skip_serializing_if = "Option::is_none")]
    sections: Option<Vec<TimeSection>>,
}

#[derive(Serialize)]
struct TimeSection {
    name: String,
    seconds: f64,
}

#[derive(Serialize)]
struct Time {
    build_seconds: f64,
    critical_path: Vec<String>,
    /// The slowest units, slowest first.
    units: Vec<TimeUnit>,
}

/// # Errors
/// Fails only if serialisation does.
pub fn time(timings: &Timings, top: usize) -> Result<String, serde_json::Error> {
    render_time(timings, top, false)
}

#[derive(Serialize)]
struct WhatIfJson {
    /// The crate asked for: a name, or `name@version`.
    query: String,
    /// Units of that crate that were set to zero.
    units: usize,
    before_seconds: f64,
    after_seconds: f64,
    saved_seconds: f64,
    before_path: Vec<String>,
    after_path: Vec<String>,
}

#[derive(Serialize)]
struct LevelJson {
    running: usize,
    seconds: f64,
}

#[derive(Serialize)]
struct IdleJson {
    from: f64,
    to: f64,
    seconds: f64,
    units: Vec<String>,
}

#[derive(Serialize)]
struct ParallelismJson {
    threads: usize,
    average: f64,
    peak: usize,
    /// Fraction (0 to 1) of the threads kept busy on average.
    utilization: f64,
    /// `cpu` or `dependency_chain`.
    limit: &'static str,
    seconds_by_level: Vec<LevelJson>,
    /// Longest stretches with at most one unit running, longest first.
    idle: Vec<IdleJson>,
}

/// What `time --what-if` / `time --parallelism` print; separate from [`Time`] so that one
/// does not change the other.
#[derive(Serialize)]
struct TimeAnalysis {
    build_seconds: f64,
    /// Only with `--what-if`.
    #[serde(skip_serializing_if = "Option::is_none")]
    what_if: Option<WhatIfJson>,
    /// Only with `--parallelism`.
    #[serde(skip_serializing_if = "Option::is_none")]
    parallelism: Option<ParallelismJson>,
}

/// # Errors
/// Fails only if serialisation does.
pub fn time_analysis(
    timings: &Timings,
    what_if: Option<&WhatIf>,
    parallelism: Option<&Parallelism>,
) -> Result<String, serde_json::Error> {
    to_string(&TimeAnalysis {
        build_seconds: rounded(timings.total()),
        what_if: what_if.map(|w| WhatIfJson {
            query: w.query.clone(),
            units: w.matched.len(),
            before_seconds: rounded(w.before.seconds),
            after_seconds: rounded(w.after.seconds),
            saved_seconds: rounded(w.saved()),
            before_path: timings.labels(&w.before.path),
            after_path: timings.labels(&w.after.path),
        }),
        parallelism: parallelism.map(|p| ParallelismJson {
            threads: p.threads,
            average: rounded(p.average),
            peak: p.peak,
            utilization: rounded(p.utilization),
            limit: match p.limit {
                Limit::Cpu => "cpu",
                Limit::DependencyChain => "dependency_chain",
            },
            seconds_by_level: p
                .seconds_by_level()
                .into_iter()
                .map(|(running, seconds)| LevelJson {
                    running,
                    seconds: rounded(seconds),
                })
                .collect(),
            idle: p
                .idle
                .iter()
                .map(|i| IdleJson {
                    from: rounded(i.from),
                    to: rounded(i.to),
                    seconds: rounded(i.seconds()),
                    units: timings.labels(&i.units),
                })
                .collect(),
        }),
    })
}

#[derive(Serialize)]
struct RecompiledJson {
    name: String,
    version: String,
    /// What the unit builds, e.g. `app "bin"`; empty for a plain library.
    target: String,
    seconds: f64,
}

/// What `time --incremental` prints; separate from [`Time`] so that one does not change the other.
#[derive(Serialize)]
struct IncrementalJson {
    touched: String,
    total_seconds: f64,
    /// Units recompiled, whatever `top` lists.
    recompiled_units: usize,
    fresh_units: usize,
    chain_seconds: f64,
    /// Rebuild time the longest chain does not explain (an estimate; the link is inside a unit).
    link_and_other_seconds: f64,
    link_may_dominate: bool,
    /// The `top` slowest recompiled units, slowest first.
    recompiled: Vec<RecompiledJson>,
}

/// # Errors
/// Fails only if serialisation does.
pub fn time_incremental(
    result: &Incremental,
    touched: &str,
    top: usize,
) -> Result<String, serde_json::Error> {
    to_string(&IncrementalJson {
        touched: touched.to_owned(),
        total_seconds: rounded(result.total_seconds),
        recompiled_units: result.recompiled.len(),
        fresh_units: result.fresh,
        chain_seconds: rounded(result.chain_seconds),
        link_and_other_seconds: rounded(result.other_seconds()),
        link_may_dominate: result.link_may_dominate(),
        recompiled: result
            .recompiled
            .iter()
            .take(top)
            .map(|u| RecompiledJson {
                name: u.name.clone(),
                version: u.version.clone(),
                target: u.target.clone(),
                seconds: rounded(u.seconds),
            })
            .collect(),
    })
}

#[derive(Serialize)]
struct KindShare {
    kind: &'static str,
    units: usize,
    seconds: f64,
    /// Fraction (0 to 1) of the sum of all units' seconds in the same table.
    share: f64,
}

#[derive(Serialize)]
struct KindUnit {
    name: String,
    version: String,
    kind: &'static str,
    seconds: f64,
    critical: bool,
}

#[derive(Serialize)]
struct KindCriticalPath {
    /// Sum of the durations of the units on the path.
    seconds: f64,
    by_kind: Vec<KindShare>,
    units: Vec<KindUnit>,
}

#[derive(Serialize)]
struct TimeByKind {
    build_seconds: f64,
    kinds: Vec<KindShare>,
    slowest_build_scripts: Vec<KindUnit>,
    slowest_proc_macros: Vec<KindUnit>,
    critical_path: KindCriticalPath,
    /// Units that are neither build scripts nor listed by `cargo metadata`.
    unknown_units: usize,
    /// Packages whose library was built several times, typically for host and target.
    built_more_than_once: Vec<Rebuilt>,
    /// Libraries needed by host-side code and by normal code, counted as `compile`; only with
    /// `--host-deps`.
    shared_with_host: Vec<SharedHost>,
}

#[derive(Serialize)]
struct SharedHost {
    name: String,
    version: String,
    seconds: f64,
}

#[derive(Serialize)]
struct Rebuilt {
    name: String,
    version: String,
    units: usize,
    seconds: f64,
    extra_seconds: f64,
}

fn kind_shares(totals: &[KindTotal], whole: f64) -> Vec<KindShare> {
    totals
        .iter()
        .map(|t| KindShare {
            kind: t.kind.id(),
            units: t.units,
            seconds: rounded(t.seconds),
            share: rounded(kinds::share(t.seconds, whole)),
        })
        .collect()
}

/// The `time --by kind` result: seconds per kind of unit and what the critical path holds.
///
/// # Errors
/// Fails only if serialisation does.
pub fn time_by_kind(split: &ByKind<'_>) -> Result<String, serde_json::Error> {
    let critical_index: Vec<usize> = split.critical_units.iter().map(|(u, _)| u.index).collect();
    let unit = |u: &crate::timings::Unit, kind: UnitKind| KindUnit {
        name: u.name.clone(),
        version: u.version.clone(),
        kind: kind.id(),
        seconds: rounded(u.duration),
        critical: critical_index.contains(&u.index),
    };
    to_string(&TimeByKind {
        build_seconds: rounded(split.build_seconds),
        kinds: kind_shares(&split.totals, split.total_seconds()),
        slowest_build_scripts: split
            .slowest_build_scripts
            .iter()
            .map(|(u, k)| unit(u, *k))
            .collect(),
        slowest_proc_macros: split
            .slowest_proc_macros
            .iter()
            .map(|u| unit(u, UnitKind::ProcMacro))
            .collect(),
        critical_path: KindCriticalPath {
            seconds: rounded(split.critical_seconds()),
            by_kind: kind_shares(&split.critical_totals, split.critical_seconds()),
            units: split
                .critical_units
                .iter()
                .map(|(u, k)| unit(u, *k))
                .collect(),
        },
        unknown_units: split
            .totals
            .iter()
            .filter(|t| t.kind == UnitKind::Unknown)
            .map(|t| t.units)
            .sum(),
        built_more_than_once: split
            .rebuilt
            .iter()
            .map(|r| Rebuilt {
                name: r.name.clone(),
                version: r.version.clone(),
                units: r.units,
                seconds: rounded(r.seconds),
                extra_seconds: rounded(r.extra_seconds),
            })
            .collect(),
        shared_with_host: split
            .shared_with_host
            .iter()
            .map(|s| SharedHost {
                name: s.name.clone(),
                version: s.version.clone(),
                seconds: rounded(s.seconds),
            })
            .collect(),
    })
}

/// Like [`time`], with each unit's compiler phases added as `sections`.
///
/// # Errors
/// Fails only if serialisation does.
pub fn time_with_sections(timings: &Timings, top: usize) -> Result<String, serde_json::Error> {
    render_time(timings, top, true)
}

fn render_time(timings: &Timings, top: usize, sections: bool) -> Result<String, serde_json::Error> {
    let critical = timings.critical_units();
    to_string(&Time {
        build_seconds: rounded(timings.total()),
        critical_path: critical.iter().map(ToString::to_string).collect(),
        units: timings
            .slowest(top)
            .into_iter()
            .map(|u| TimeUnit {
                name: u.name.clone(),
                version: u.version.clone(),
                target: u.target.clone(),
                features: u.features.clone(),
                seconds: rounded(u.duration),
                critical: critical.iter().any(|c| c.index == u.index),
                sections: sections.then(|| {
                    u.sections
                        .iter()
                        .map(|s| TimeSection {
                            name: s.name.clone(),
                            seconds: rounded(s.seconds),
                        })
                        .collect()
                }),
            })
            .collect(),
    })
}

#[derive(Serialize)]
struct Link {
    symbol: String,
    #[serde(rename = "crate")]
    krate: Option<String>,
}

#[derive(Serialize)]
struct Why {
    /// From the queried symbol (first) to a root (last); empty when the linker gave none.
    chain: Vec<Link>,
    root_reason: Option<String>,
    other_paths: usize,
}

/// # Errors
/// Fails only if serialisation does.
pub fn why(chains: &[why_live::Chain]) -> Result<String, serde_json::Error> {
    let Some((shortest, other_paths)) = why_live::shortest(chains) else {
        return to_string(&Why {
            chain: Vec::new(),
            root_reason: None,
            other_paths: 0,
        });
    };
    to_string(&Why {
        chain: shortest
            .symbols
            .iter()
            .map(|s| {
                let (symbol, krate) = symbols::name_and_crate(s);
                Link { symbol, krate }
            })
            .collect(),
        root_reason: shortest.reason.clone(),
        other_paths,
    })
}

#[derive(Serialize)]
struct Amount {
    seconds: f64,
    /// `null` when no binary was built to size.
    bytes: Option<u64>,
    /// Only with `--kinds`: the part of `seconds` spent on build scripts.
    #[serde(skip_serializing_if = "Option::is_none")]
    build_script_seconds: Option<f64>,
    /// Only with `--kinds`: the part of `seconds` spent on proc-macros.
    #[serde(skip_serializing_if = "Option::is_none")]
    proc_macro_seconds: Option<f64>,
}

impl Amount {
    fn of(cost: Cost, sized: bool, kinds: bool) -> Self {
        Self {
            seconds: rounded(cost.seconds),
            bytes: sized.then_some(cost.bytes),
            build_script_seconds: kinds.then(|| rounded(cost.build_script_seconds)),
            proc_macro_seconds: kinds.then(|| rounded(cost.proc_macro_seconds)),
        }
    }
}

#[derive(Serialize)]
struct Dependency {
    name: String,
    version: String,
    features: Vec<String>,
    exclusive: Amount,
    inclusive: Amount,
    exclusive_crates: usize,
}

#[derive(Serialize)]
struct Report {
    package: String,
    own: Amount,
    sized: bool,
    /// Binary bytes no package claims (std/core/alloc, generics, C code); `null` unsized.
    unattributed_bytes: Option<u64>,
    /// Crates in several versions: their bytes are not split between versions.
    ambiguous_crates: Vec<String>,
    /// Costliest first, by exclusive time.
    dependencies: Vec<Dependency>,
    /// Only present with `--by module`.
    #[serde(skip_serializing_if = "Option::is_none")]
    modules: Option<Modules>,
    /// Only present with `--duplicates`.
    #[serde(skip_serializing_if = "Option::is_none")]
    duplicates: Option<Vec<DuplicateRow>>,
    /// Only present with `--by file`.
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Files>,
    /// Only present with `--by section`.
    #[serde(skip_serializing_if = "Option::is_none")]
    sections: Option<Sections>,
}

#[derive(Serialize)]
struct Sections {
    /// The size of the file; `rows`, `debug_bytes` and `other_bytes` sum to it.
    total_bytes: u64,
    /// Largest first; sections with the same name are summed.
    rows: Vec<SectionRow>,
    /// All debug sections together.
    debug_bytes: u64,
    /// Headers, padding and, on macOS, the symbol and string tables (ELF lists them as sections).
    other_bytes: u64,
    /// Profile settings worth reviewing; a pointer, not a verdict.
    hints: Vec<&'static str>,
}

#[derive(Serialize)]
struct SectionRow {
    name: String,
    bytes: u64,
}

#[derive(Serialize)]
struct Files {
    /// Set when paths deeper than this many components are folded into their directory.
    depth: Option<usize>,
    /// Largest first.
    rows: Vec<FileRow>,
    /// What `rows` leaves out because of `--top`.
    omitted: OmittedFiles,
    /// Symbols without line information; `rows`, `omitted` and this sum to the symbol bytes.
    no_line_info_bytes: u64,
}

#[derive(Serialize)]
struct FileRow {
    path: String,
    bytes: u64,
}

#[derive(Serialize)]
struct OmittedFiles {
    files: usize,
    bytes: u64,
}

#[derive(Serialize)]
struct Modules {
    depth: usize,
    /// Largest first; `core`, `alloc` and `compiler_builtins` appear as buckets of their own.
    rows: Vec<ModuleRow>,
}

#[derive(Serialize)]
struct ModuleRow {
    module: String,
    bytes: u64,
}

#[derive(Serialize)]
struct DuplicateRow {
    /// The function without its generic arguments.
    function: String,
    instances: usize,
    /// Sum over all instances.
    bytes: u64,
}

/// # Errors
/// Fails only if serialisation does.
pub fn report(breakdown: &Breakdown, top: usize) -> Result<String, serde_json::Error> {
    report_with(breakdown, top, &Detail::default())
}

/// [`report`] plus the module and duplicate views that were asked for.
///
/// # Errors
/// Fails only if serialisation does.
pub fn report_with(
    breakdown: &Breakdown,
    top: usize,
    detail: &Detail,
) -> Result<String, serde_json::Error> {
    to_string(&report_of(breakdown, top, detail))
}

/// `report --workspace`: the report of each member, in the schema `report` has for one package.
///
/// # Errors
/// Fails only if serialisation does.
pub fn report_workspace(
    workspace: &Workspace<(Breakdown, Detail)>,
    top: usize,
) -> Result<String, serde_json::Error> {
    to_string(&workspace_report(workspace, |(breakdown, detail)| {
        report_of(breakdown, top, detail)
    }))
}

fn report_of(breakdown: &Breakdown, top: usize, detail: &Detail) -> Report {
    let sized = breakdown.sized;
    Report {
        package: breakdown.root.to_string(),
        own: Amount::of(breakdown.root_cost, sized, breakdown.kinds),
        sized,
        unattributed_bytes: sized.then_some(breakdown.unattributed_bytes),
        ambiguous_crates: breakdown.ambiguous_crates.clone(),
        dependencies: breakdown
            .costliest(top)
            .into_iter()
            .map(|row| Dependency {
                name: row.cost.package.name.clone(),
                version: row.cost.package.version.clone(),
                features: row.features.clone(),
                exclusive: Amount::of(row.cost.exclusive, sized, breakdown.kinds),
                inclusive: Amount::of(row.cost.inclusive, sized, breakdown.kinds),
                exclusive_crates: row.cost.exclusive_crates,
            })
            .collect(),
        modules: detail.modules.as_ref().map(|m| Modules {
            depth: m.depth,
            rows: m
                .rows
                .iter()
                .take(top)
                .map(|(module, bytes)| ModuleRow {
                    module: module.clone(),
                    bytes: *bytes,
                })
                .collect(),
        }),
        files: detail.files.as_ref().map(|files| {
            let (shown, omitted_files, omitted_bytes) = files.split_top(top);
            Files {
                depth: files.depth,
                rows: shown
                    .iter()
                    .map(|(path, bytes)| FileRow {
                        path: path.clone(),
                        bytes: *bytes,
                    })
                    .collect(),
                omitted: OmittedFiles {
                    files: omitted_files,
                    bytes: omitted_bytes,
                },
                no_line_info_bytes: files.no_line_info,
            }
        }),
        sections: detail.sections.as_ref().map(|sections| Sections {
            total_bytes: sections.total,
            rows: sections
                .rows
                .iter()
                .map(|(name, bytes)| SectionRow {
                    name: name.clone(),
                    bytes: *bytes,
                })
                .collect(),
            debug_bytes: sections.debug,
            other_bytes: sections.other,
            hints: sections
                .hints()
                .into_iter()
                .map(symbols::SectionHint::text)
                .collect(),
        }),
        duplicates: detail.duplicates.as_ref().map(|found| {
            found
                .iter()
                .take(top)
                .map(|d| DuplicateRow {
                    function: d.function.clone(),
                    instances: d.instances,
                    bytes: d.bytes,
                })
                .collect()
        }),
    }
}

#[derive(Serialize)]
struct PlanBuild {
    /// `null` for the baseline build.
    feature: Option<String>,
    also_removed: Vec<String>,
    command: String,
    /// Only present (true) when the build removes a feature written on a dependency.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    dependency: bool,
}

/// One member of a `--workspace` run: its report, or why it was left out.
#[derive(Serialize)]
struct MemberReport<T> {
    package: String,
    /// `null` when the member was skipped.
    result: Option<T>,
    /// Why the member was skipped; `null` when it ran.
    skipped: Option<String>,
}

#[derive(Serialize)]
struct WorkspaceReport<T> {
    members: Vec<MemberReport<T>>,
}

fn workspace_report<T, U>(
    workspace: &Workspace<T>,
    report: impl Fn(&T) -> U,
) -> WorkspaceReport<U> {
    WorkspaceReport {
        members: workspace
            .members
            .iter()
            .map(|member| match &member.status {
                Status::Done(value) => MemberReport {
                    package: member.package.clone(),
                    result: Some(report(value)),
                    skipped: None,
                },
                Status::Skipped(reason) => MemberReport {
                    package: member.package.clone(),
                    result: None,
                    skipped: Some(reason.clone()),
                },
            })
            .collect(),
    }
}

/// `ablate --plan --workspace`: the plan of each member.
///
/// # Errors
/// Fails only if serialisation does.
pub fn ablate_plan_workspace(workspace: &Workspace<Plan>) -> Result<String, serde_json::Error> {
    to_string(&workspace_report(workspace, ablate_plan_report))
}

/// `ablate --workspace`: the ablation of each member.
///
/// # Errors
/// Fails only if serialisation does.
pub fn ablate_workspace(workspace: &Workspace<Ablation>) -> Result<String, serde_json::Error> {
    to_string(&workspace_report(workspace, ablate_report))
}

/// `unused --workspace`: the candidates of each member.
///
/// # Errors
/// Fails only if serialisation does.
pub fn unused_workspace(workspace: &Workspace<Unused>) -> Result<String, serde_json::Error> {
    to_string(&workspace_report(workspace, unused_report))
}

/// `suggest --workspace`: the proposals of each member.
///
/// # Errors
/// Fails only if serialisation does.
pub fn suggest_workspace(workspace: &Workspace<Suggestions>) -> Result<String, serde_json::Error> {
    to_string(&workspace_report(workspace, suggest_report))
}

#[derive(Serialize)]
struct AblatePlan {
    package: String,
    builds: Vec<PlanBuild>,
    /// Only present (true) when every build runs in a throw-away copy of the project.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    in_copy: bool,
}

/// A feature written on a dependency's declaration, and where it was found.
#[derive(Serialize)]
struct DependencyOrigin {
    package: String,
    /// What the manifest calls the dependency.
    key: String,
    feature: String,
    /// `member` (its own declaration) and/or `workspace_root` (`[workspace.dependencies]`,
    /// shared with every member that inherits it).
    places: Vec<&'static str>,
}

fn dependency_origin(origin: &DepOrigin) -> DependencyOrigin {
    DependencyOrigin {
        package: origin.package.clone(),
        key: origin.key.clone(),
        feature: origin.feature.clone(),
        places: origin
            .places
            .iter()
            .map(|place| match place {
                Place::Member => "member",
                Place::WorkspaceRoot => "workspace_root",
            })
            .collect(),
    }
}

fn ablate_plan_report(plan: &Plan) -> AblatePlan {
    AblatePlan {
        package: plan.package.clone(),
        builds: plan
            .builds
            .iter()
            .map(|b| PlanBuild {
                feature: b.feature.clone(),
                also_removed: b.also_removed.clone(),
                command: b.command.clone(),
                dependency: b.dependency,
            })
            .collect(),
        in_copy: plan.in_copy,
    }
}

/// The builds `ablate --plan` would run.
///
/// # Errors
/// Fails only if serialisation does.
pub fn ablate_plan(plan: &Plan) -> Result<String, serde_json::Error> {
    to_string(&ablate_plan_report(plan))
}

/// A feature that another workspace member also switches on, so a build of the whole
/// workspace keeps it however this package is edited.
#[derive(Serialize)]
struct KeptOn {
    feature: String,
    /// What enables it from another package, e.g. `consumer feature "fast"`.
    by: Vec<String>,
}

fn kept_on_list(kept_on: &[unification::KeptOn]) -> Vec<KeptOn> {
    kept_on
        .iter()
        .map(|k| KeptOn {
            feature: k.feature.clone(),
            by: k.by.clone(),
        })
        .collect()
}

#[derive(Serialize)]
struct CrateBytes {
    #[serde(rename = "crate")]
    krate: String,
    bytes: i64,
}

/// What removing a feature changed; the measurements are `null` when the build failed.
#[derive(Serialize)]
struct AblateRow {
    feature: String,
    also_removed: Vec<String>,
    /// The compiler's first error line when the build without the feature failed.
    build_failed: Option<String>,
    /// Binary size saved; `null` without a binary.
    size_saved_bytes: Option<i64>,
    /// Wall-clock seconds saved, to the millisecond: one measurement, not a benchmark.
    time_saved_seconds: Option<f64>,
    removed_crates: Option<Vec<String>>,
    crate_size_saved: Option<Vec<CrateBytes>>,
    /// Only present for a feature written on a dependency (`feature` is `dependency/feature`).
    #[serde(skip_serializing_if = "Option::is_none")]
    dependency: Option<DependencyOrigin>,
}

#[derive(Serialize)]
struct Ablate {
    package: String,
    baseline_bytes: Option<u64>,
    rows: Vec<AblateRow>,
    /// Features other workspace members also switch on: a whole-workspace build saves less
    /// than the rows say for these.
    kept_on: Vec<KeptOn>,
}

fn ablate_report(result: &Ablation) -> Ablate {
    Ablate {
        package: result.package.clone(),
        baseline_bytes: result.baseline_bytes,
        rows: result
            .rows
            .iter()
            .map(|row| {
                let mut out = AblateRow {
                    feature: row.feature.clone(),
                    also_removed: row.also_removed.clone(),
                    build_failed: None,
                    size_saved_bytes: None,
                    time_saved_seconds: None,
                    removed_crates: None,
                    crate_size_saved: None,
                    dependency: row.dependency.as_ref().map(dependency_origin),
                };
                match &row.outcome {
                    Outcome::Built(delta) => {
                        out.size_saved_bytes = delta.bytes;
                        out.time_saved_seconds = Some(rounded(delta.seconds));
                        out.removed_crates = Some(delta.removed_crates.clone());
                        out.crate_size_saved = Some(
                            delta
                                .crate_bytes
                                .iter()
                                .map(|(krate, bytes)| CrateBytes {
                                    krate: krate.clone(),
                                    bytes: *bytes,
                                })
                                .collect(),
                        );
                    }
                    Outcome::Failed(error) => out.build_failed = Some(error.clone()),
                }
                out
            })
            .collect(),
        kept_on: kept_on_list(&result.kept_on),
    }
}

/// # Errors
/// Fails only if serialisation does.
pub fn ablate(result: &Ablation) -> Result<String, serde_json::Error> {
    to_string(&ablate_report(result))
}

#[derive(Serialize)]
struct UnusedCandidate {
    feature: String,
    also_removed: Vec<String>,
    /// Binary size saved; `null` without a binary.
    size_saved_bytes: Option<i64>,
    /// Wall-clock seconds saved, to the millisecond: one measurement, not a benchmark.
    time_saved_seconds: f64,
    removed_crates: Vec<String>,
    crate_size_saved: Vec<CrateBytes>,
    /// Only present for a feature written on a dependency (`feature` is `dependency/feature`).
    #[serde(skip_serializing_if = "Option::is_none")]
    dependency: Option<DependencyOrigin>,
}

#[derive(Serialize)]
struct Skipped {
    /// Features the package does not build without.
    required: usize,
    /// Features whose removal changes neither size nor crates.
    no_effect: usize,
}

#[derive(Serialize)]
struct UnusedReport {
    package: String,
    baseline_bytes: Option<u64>,
    candidates: Vec<UnusedCandidate>,
    skipped: Skipped,
    /// Features that built without and that other workspace members also switch on.
    kept_on: Vec<KeptOn>,
    note: String,
}

fn unused_report(result: &Unused) -> UnusedReport {
    UnusedReport {
        package: result.package.clone(),
        baseline_bytes: result.baseline_bytes,
        candidates: result
            .candidates
            .iter()
            .map(|candidate| UnusedCandidate {
                feature: candidate.feature.clone(),
                also_removed: candidate.also_removed.clone(),
                size_saved_bytes: candidate.delta.bytes,
                time_saved_seconds: rounded(candidate.delta.seconds),
                removed_crates: candidate.delta.removed_crates.clone(),
                crate_size_saved: candidate
                    .delta
                    .crate_bytes
                    .iter()
                    .map(|(krate, bytes)| CrateBytes {
                        krate: krate.clone(),
                        bytes: *bytes,
                    })
                    .collect(),
                dependency: candidate.dependency.as_ref().map(dependency_origin),
            })
            .collect(),
        skipped: Skipped {
            required: result.required,
            no_effect: result.no_effect,
        },
        kept_on: kept_on_list(&result.kept_on),
        note: unused::NOTES.join(" "),
    }
}

/// # Errors
/// Fails only if serialisation does.
pub fn unused(result: &Unused) -> Result<String, serde_json::Error> {
    to_string(&unused_report(result))
}

#[derive(Serialize)]
struct DuplicateVersion {
    version: String,
    /// The package as `cargo tree` prints it (source included).
    package: String,
    /// Direct dependents.
    parents: Vec<String>,
    /// A shortest chain from a queried package down to this version.
    path: Vec<String>,
    /// `target` (the highest version), `compatible` or `needs_bump`.
    unify: &'static str,
    /// Only with `--time`: compile time of this version alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    time_seconds: Option<f64>,
    /// Only with `--time`, and not for the target: what dropping this version saves.
    #[serde(skip_serializing_if = "Option::is_none")]
    saving: Option<DuplicateSaving>,
    /// Only with `--time --kinds`: the part of `time_seconds` spent on build scripts.
    #[serde(skip_serializing_if = "Option::is_none")]
    build_script_seconds: Option<f64>,
    /// Only with `--time --kinds`: the part of `time_seconds` spent on proc-macros.
    #[serde(skip_serializing_if = "Option::is_none")]
    proc_macro_seconds: Option<f64>,
}

#[derive(Serialize)]
struct DuplicateSaving {
    seconds: f64,
    crates: usize,
}

impl From<Saving> for DuplicateSaving {
    fn from(saving: Saving) -> Self {
        Self {
            seconds: rounded(saving.seconds),
            crates: saving.crates,
        }
    }
}

#[derive(Serialize)]
struct DuplicateCrate {
    name: String,
    /// Lowest version first.
    versions: Vec<DuplicateVersion>,
    /// Packages that disappear if every version moves onto the highest one.
    extra_versions: usize,
    /// Only with `--time`: what unifying this crate saves.
    #[serde(skip_serializing_if = "Option::is_none")]
    saving: Option<DuplicateSaving>,
}

#[derive(Serialize)]
struct DuplicatesOutput {
    duplicate_crates: usize,
    extra_versions: usize,
    crates: Vec<DuplicateCrate>,
    /// Only with `--time`: what unifying every crate saves.
    #[serde(skip_serializing_if = "Option::is_none")]
    saving: Option<DuplicateSaving>,
    omitted_crates: usize,
    notes: Vec<&'static str>,
}

fn notes(result: &Duplicates) -> Vec<&'static str> {
    let mut notes = vec![duplicates::SIZE_NOTE];
    if result.saving.is_some() {
        notes.push(duplicates::TIME_NOTE);
    }
    notes
}

/// Several versions of one crate, who pulls each in, and how far they can be unified.
///
/// # Errors
/// Fails when serialization does.
pub fn duplicate_versions(result: &Duplicates, top: usize) -> Result<String, serde_json::Error> {
    to_string(&DuplicatesOutput {
        duplicate_crates: result.crates.len(),
        extra_versions: result.extra_versions(),
        crates: result
            .crates
            .iter()
            .take(top)
            .map(|c| DuplicateCrate {
                name: c.name.clone(),
                versions: c
                    .versions
                    .iter()
                    .map(|v| DuplicateVersion {
                        version: v.package.version.clone(),
                        package: v.package.to_string(),
                        parents: v.parents.iter().map(ToString::to_string).collect(),
                        path: v.path.iter().map(ToString::to_string).collect(),
                        unify: match v.unify {
                            Unify::Target => "target",
                            Unify::Compatible => "compatible",
                            Unify::NeedsBump => "needs_bump",
                        },
                        time_seconds: v.time.map(|t| rounded(t.seconds)),
                        saving: v.time.and_then(|t| t.saving).map(Into::into),
                        build_script_seconds: v
                            .time
                            .and_then(|t| t.kinds)
                            .map(|k| rounded(k.build_script)),
                        proc_macro_seconds: v
                            .time
                            .and_then(|t| t.kinds)
                            .map(|k| rounded(k.proc_macro)),
                    })
                    .collect(),
                extra_versions: c.extra_versions(),
                saving: c.saving.map(Into::into),
            })
            .collect(),
        saving: result.saving.map(Into::into),
        omitted_crates: result.crates.len().saturating_sub(top),
        notes: notes(result),
    })
}

/// One edit. `kind` says which of the other fields are set.
#[derive(Serialize)]
struct SuggestedChange {
    /// `remove_from_feature`, `remove_dependency_feature`, `drop_from_features_flag` or
    /// `no_default_features`.
    kind: &'static str,
    /// `remove_from_feature`: the `[features]` entry to edit, and what its list becomes.
    owner: Option<String>,
    entry: Option<String>,
    remaining: Option<Vec<String>>,
    /// `drop_from_features_flag`: the feature to stop passing. `remove_dependency_feature`:
    /// the feature to take out of the dependency's `features`.
    feature: Option<String>,
    /// `remove_dependency_feature`: the dependency's key and where the feature is written
    /// (`member` and/or `workspace_root`, which affects every member that inherits it).
    #[serde(skip_serializing_if = "Option::is_none")]
    dependency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    places: Option<Vec<&'static str>>,
}

#[derive(Serialize)]
struct Proposal {
    feature: String,
    changes: Vec<SuggestedChange>,
    size_saved_bytes: Option<i64>,
    time_saved_seconds: f64,
    removed_crates: Vec<String>,
}

#[derive(Serialize)]
struct NotProposed {
    /// Switched on by another package, so this manifest cannot turn them off.
    other_package: usize,
    /// Their enabler was not found in the manifest or in `cargo tree`.
    untraced: usize,
}

#[derive(Serialize)]
struct SuggestReport {
    package: String,
    baseline_bytes: Option<u64>,
    proposals: Vec<Proposal>,
    /// Candidates that other workspace members also switch on: a whole-workspace build keeps
    /// them even after the edit.
    kept_on: Vec<KeptOn>,
    not_proposed: NotProposed,
    note: String,
}

fn suggested_change(change: &suggest::Change) -> SuggestedChange {
    let empty = |kind| SuggestedChange {
        kind,
        owner: None,
        entry: None,
        remaining: None,
        feature: None,
        dependency: None,
        places: None,
    };
    match change {
        suggest::Change::RemoveFromFeature {
            owner,
            entry,
            remaining,
        } => SuggestedChange {
            owner: Some(owner.clone()),
            entry: Some(entry.clone()),
            remaining: Some(remaining.clone()),
            ..empty("remove_from_feature")
        },
        suggest::Change::DropFromFeaturesFlag { feature } => SuggestedChange {
            feature: Some(feature.clone()),
            ..empty("drop_from_features_flag")
        },
        suggest::Change::RemoveDependencyFeature {
            key,
            feature,
            in_member,
            in_workspace_root,
        } => SuggestedChange {
            feature: Some(feature.clone()),
            dependency: Some(key.clone()),
            places: Some(
                [
                    (*in_member, "member"),
                    (*in_workspace_root, "workspace_root"),
                ]
                .into_iter()
                .filter_map(|(on, name)| on.then_some(name))
                .collect(),
            ),
            ..empty("remove_dependency_feature")
        },
        suggest::Change::NoDefaultFeatures => empty("no_default_features"),
    }
}

fn suggest_report(result: &Suggestions) -> SuggestReport {
    SuggestReport {
        package: result.package.clone(),
        baseline_bytes: result.baseline_bytes,
        proposals: result
            .proposals
            .iter()
            .map(|p| Proposal {
                feature: p.feature.clone(),
                changes: p.changes.iter().map(suggested_change).collect(),
                size_saved_bytes: p.delta.bytes,
                time_saved_seconds: rounded(p.delta.seconds),
                removed_crates: p.delta.removed_crates.clone(),
            })
            .collect(),
        kept_on: kept_on_list(&result.kept_on),
        not_proposed: NotProposed {
            other_package: result.other_package,
            untraced: result.untraced,
        },
        note: suggest::NOTES.join(" "),
    }
}

/// # Errors
/// Fails only if serialisation does.
pub fn suggest(result: &Suggestions) -> Result<String, serde_json::Error> {
    to_string(&suggest_report(result))
}

#[derive(Serialize)]
struct Measured {
    seconds: f64,
    bytes: Option<u64>,
}

#[derive(Serialize)]
struct Change {
    seconds: f64,
    /// `null` when either report has no sizes.
    bytes: Option<i64>,
}

impl From<diff::Delta> for Change {
    fn from(delta: diff::Delta) -> Self {
        Self {
            seconds: rounded(delta.seconds),
            bytes: delta.bytes,
        }
    }
}

#[derive(Serialize)]
struct Compared {
    base: Measured,
    head: Measured,
    delta: Change,
}

impl From<&diff::Compared> for Compared {
    fn from(c: &diff::Compared) -> Self {
        let measured = |a: diff::Amount| Measured {
            seconds: rounded(a.seconds),
            bytes: a.bytes,
        };
        Self {
            base: measured(c.base),
            head: measured(c.head),
            delta: c.delta.into(),
        }
    }
}

#[derive(Serialize)]
struct DiffDependency {
    name: String,
    /// `added`, `removed` or `changed`.
    change: &'static str,
    base_version: Option<String>,
    head_version: Option<String>,
    exclusive: Change,
    exclusive_crates: i64,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum DiffViolation {
    Size {
        increase_bytes: i64,
        allowed_bytes: u64,
    },
    Time {
        increase_seconds: f64,
        allowed_seconds: f64,
    },
}

#[derive(Serialize)]
struct DiffGate {
    passed: bool,
    max_increase_bytes: u64,
    max_increase_seconds: f64,
    violations: Vec<DiffViolation>,
}

#[derive(Serialize)]
struct DiffOutput {
    base_package: String,
    head_package: String,
    sizes_comparable: bool,
    /// The package plus the exclusive cost of every dependency.
    total: Compared,
    package: Compared,
    unattributed_bytes_delta: Option<i64>,
    /// Largest time change first.
    dependencies: Vec<DiffDependency>,
    omitted_dependencies: usize,
    unchanged_dependencies: usize,
    /// Only present with `--fail-on-increase`.
    #[serde(skip_serializing_if = "Option::is_none")]
    gate: Option<DiffGate>,
}

/// # Errors
/// Fails only if serialisation does.
pub fn diff(
    result: &Diff,
    verdict: Option<&Verdict>,
    top: usize,
) -> Result<String, serde_json::Error> {
    to_string(&DiffOutput {
        base_package: result.base_package.clone(),
        head_package: result.head_package.clone(),
        sizes_comparable: result.sizes_comparable,
        total: (&result.total).into(),
        package: (&result.own).into(),
        unattributed_bytes_delta: result.unattributed_bytes,
        dependencies: result
            .changes
            .iter()
            .take(top)
            .map(|c| DiffDependency {
                name: c.name.clone(),
                change: match c.kind {
                    Kind::Added => "added",
                    Kind::Removed => "removed",
                    Kind::Changed => "changed",
                },
                base_version: c.base_version.clone(),
                head_version: c.head_version.clone(),
                exclusive: c.exclusive.into(),
                exclusive_crates: c.crates,
            })
            .collect(),
        omitted_dependencies: result.changes.len().saturating_sub(top),
        unchanged_dependencies: result.unchanged,
        gate: verdict.map(|v| DiffGate {
            passed: v.passed(),
            max_increase_bytes: v.gate.max_bytes,
            max_increase_seconds: v.gate.max_seconds,
            violations: v
                .violations
                .iter()
                .map(|violation| match *violation {
                    diff::Violation::Size { increase, allowed } => DiffViolation::Size {
                        increase_bytes: increase,
                        allowed_bytes: allowed,
                    },
                    diff::Violation::Time { increase, allowed } => DiffViolation::Time {
                        increase_seconds: rounded(increase),
                        allowed_seconds: allowed,
                    },
                })
                .collect(),
        }),
    })
}

#[derive(Serialize)]
struct TunePlanBuild {
    /// `null` for the baseline build.
    setting: Option<String>,
    command: String,
}

#[derive(Serialize)]
struct TunePlan {
    profile: String,
    builds: Vec<TunePlanBuild>,
}

/// The builds `tune --plan` would run.
///
/// # Errors
/// Fails only if serialisation does.
pub fn tune_plan(plan: &crate::tune::Plan) -> Result<String, serde_json::Error> {
    to_string(&tune_plan_report(plan))
}

fn tune_plan_report(plan: &crate::tune::Plan) -> TunePlan {
    TunePlan {
        profile: plan.profile.clone(),
        builds: plan
            .builds
            .iter()
            .map(|b| TunePlanBuild {
                setting: b.setting.clone(),
                command: b.command.clone(),
            })
            .collect(),
    }
}

/// What one setting changed; the changes are `null` when the build failed.
#[derive(Serialize)]
struct TuneRow {
    setting: String,
    /// The compiler's first error line when the build with the setting failed.
    build_failed: Option<String>,
    /// Binary size change against the baseline (negative: smaller); `null` without a binary.
    size_change_bytes: Option<i64>,
    /// Wall-clock change in seconds, to the millisecond: one measurement, not a benchmark.
    time_change_seconds: Option<f64>,
}

#[derive(Serialize)]
struct Tune {
    profile: String,
    baseline_bytes: Option<u64>,
    baseline_seconds: f64,
    rows: Vec<TuneRow>,
}

/// # Errors
/// Fails only if serialisation does.
pub fn tune(result: &crate::tune::Tuning) -> Result<String, serde_json::Error> {
    to_string(&tune_report(result))
}

fn tune_report(result: &crate::tune::Tuning) -> Tune {
    Tune {
        profile: result.profile.clone(),
        baseline_bytes: result.baseline.bytes,
        baseline_seconds: rounded(result.baseline.seconds),
        rows: result
            .rows
            .iter()
            .map(|row| {
                let setting = row.setting.clone();
                match &row.outcome {
                    crate::tune::Outcome::Built(delta) => TuneRow {
                        setting,
                        build_failed: None,
                        size_change_bytes: delta.bytes,
                        time_change_seconds: Some(rounded(delta.seconds)),
                    },
                    crate::tune::Outcome::Failed(error) => TuneRow {
                        setting,
                        build_failed: Some(error.clone()),
                        size_change_bytes: None,
                        time_change_seconds: None,
                    },
                }
            })
            .collect(),
    }
}

/// `tune --plan --workspace`: the plan of each member.
///
/// # Errors
/// Fails only if serialisation does.
pub fn tune_plan_workspace(
    workspace: &Workspace<crate::tune::Plan>,
) -> Result<String, serde_json::Error> {
    to_string(&workspace_report(workspace, tune_plan_report))
}

/// `tune --workspace`: the tuning of each member.
///
/// # Errors
/// Fails only if serialisation does.
pub fn tune_workspace(
    workspace: &Workspace<crate::tune::Tuning>,
) -> Result<String, serde_json::Error> {
    to_string(&workspace_report(workspace, tune_report))
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: Value indexing is the idiomatic way to assert on JSON"
)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use super::*;
    use crate::breakdown::breakdown;
    use crate::dep_graph::parse;
    use crate::test_support::{self, timings_of};

    fn sample_suggestions() -> crate::suggest::Suggestions {
        use crate::ablate::Delta;
        use crate::suggest::{Change, Proposal, Suggestions};
        Suggestions {
            package: "app v0.1.0".to_owned(),
            baseline_bytes: Some(4096),
            proposals: vec![
                Proposal {
                    feature: "tls".to_owned(),
                    changes: vec![Change::RemoveFromFeature {
                        owner: "default".to_owned(),
                        entry: "tls".to_owned(),
                        remaining: vec!["std".to_owned()],
                    }],
                    delta: Delta {
                        bytes: Some(2048),
                        seconds: 1.5,
                        removed_crates: vec!["rustls v0.23.0".to_owned()],
                        crate_bytes: Vec::new(),
                    },
                },
                Proposal {
                    feature: "extra".to_owned(),
                    changes: vec![
                        Change::DropFromFeaturesFlag {
                            feature: "extra".to_owned(),
                        },
                        Change::NoDefaultFeatures,
                    ],
                    delta: Delta {
                        bytes: Some(64),
                        seconds: 0.0,
                        removed_crates: Vec::new(),
                        crate_bytes: Vec::new(),
                    },
                },
            ],
            kept_on: Vec::new(),
            other_package: 2,
            untraced: 1,
            required: 0,
            no_effect: 0,
        }
    }

    fn two_members(done: Unused) -> Workspace<Unused> {
        use crate::workspace::Member;
        Workspace {
            members: vec![
                Member {
                    package: "app".to_owned(),
                    status: Status::Done(done),
                },
                Member {
                    package: "empty".to_owned(),
                    status: Status::Skipped("no enabled feature to remove".to_owned()),
                },
            ],
        }
    }

    #[test]
    fn a_workspace_report_names_each_member_and_keeps_the_single_package_report_inside() {
        let single: Value = serde_json::from_str(&unused(&sample_unused()).unwrap()).unwrap();

        let value: Value =
            serde_json::from_str(&unused_workspace(&two_members(sample_unused())).unwrap())
                .unwrap();

        let members = value["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(members[0]["package"], "app");
        assert_eq!(members[0]["result"], single);
        assert_eq!(members[0]["skipped"], Value::Null);
        assert_eq!(members[1]["package"], "empty");
        assert_eq!(members[1]["result"], Value::Null);
        assert_eq!(members[1]["skipped"], "no enabled feature to remove");
    }

    #[test]
    fn a_tune_workspace_report_keeps_the_single_package_result_inside() {
        use crate::workspace::Member;
        let tuning = crate::tune::Tuning {
            profile: "release".to_owned(),
            baseline: crate::tune::Measurement {
                bytes: Some(100),
                seconds: 1.0,
            },
            rows: Vec::new(),
        };
        let single: Value = serde_json::from_str(&tune(&tuning).unwrap()).unwrap();
        let workspace = Workspace {
            members: vec![
                Member {
                    package: "app".to_owned(),
                    status: Status::Done(tuning),
                },
                Member {
                    package: "lib".to_owned(),
                    status: Status::Skipped("builds no binary".to_owned()),
                },
            ],
        };

        let value: Value = serde_json::from_str(&tune_workspace(&workspace).unwrap()).unwrap();

        let members = value["members"].as_array().unwrap();
        assert_eq!(members[0]["package"], "app");
        assert_eq!(members[0]["result"], single);
        assert_eq!(members[1]["result"], Value::Null);
        assert_eq!(members[1]["skipped"], "builds no binary");
    }

    #[test]
    fn suggestions_list_what_keeps_a_feature_on_in_the_workspace() {
        let mut result = sample_suggestions();
        result.kept_on = vec![crate::unification::KeptOn {
            feature: "tls".to_owned(),
            by: vec!["consumer feature \"fast\"".to_owned()],
        }];

        let value: Value = serde_json::from_str(&suggest(&result).unwrap()).unwrap();

        assert_eq!(
            value["kept_on"],
            json!([{"feature": "tls", "by": ["consumer feature \"fast\""]}])
        );
    }

    #[test]
    fn ablate_and_unused_list_what_keeps_a_feature_on_in_the_workspace() {
        let kept = vec![unification::KeptOn {
            feature: "tls".to_owned(),
            by: vec!["consumer feature \"fast\"".to_owned()],
        }];
        let expected = json!([{"feature": "tls", "by": ["consumer feature \"fast\""]}]);
        let mut used = sample_unused();
        assert_eq!(
            serde_json::from_str::<Value>(&unused(&used).unwrap()).unwrap()["kept_on"],
            json!([])
        );
        used.kept_on = kept.clone();
        let ablation = Ablation {
            package: "app".to_owned(),
            baseline_bytes: None,
            rows: Vec::new(),
            kept_on: kept,
        };

        let from_unused: Value = serde_json::from_str(&unused(&used).unwrap()).unwrap();
        let from_ablate: Value = serde_json::from_str(&ablate(&ablation).unwrap()).unwrap();

        assert_eq!(from_unused["kept_on"], expected);
        assert_eq!(from_ablate["kept_on"], expected);
    }

    fn sample_unused() -> crate::unused::Unused {
        use crate::ablate::Delta;
        use crate::unused::{Candidate, Unused};
        Unused {
            package: "app v0.1.0".to_owned(),
            baseline_bytes: Some(4096),
            candidates: vec![
                Candidate {
                    feature: "tls".to_owned(),
                    also_removed: Vec::new(),
                    dependency: None,
                    delta: Delta {
                        bytes: Some(2048),
                        seconds: 1.5,
                        removed_crates: vec![
                            "rustls v0.23.0".to_owned(),
                            "ring v0.17.0".to_owned(),
                        ],
                        crate_bytes: vec![("rustls".to_owned(), 1536), ("app".to_owned(), 512)],
                    },
                },
                Candidate {
                    feature: "std".to_owned(),
                    also_removed: vec!["default".to_owned()],
                    dependency: None,
                    delta: Delta {
                        bytes: Some(64),
                        seconds: 0.0,
                        removed_crates: Vec::new(),
                        crate_bytes: Vec::new(),
                    },
                },
            ],
            required: 2,
            no_effect: 1,
            kept_on: Vec::new(),
        }
    }

    fn parsed(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn two_units() -> Timings {
        timings_of(
            r#"
        {"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":3.0,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"dep","version":"2.0.0","mode":"todo","target":"","features":["x"],"start":0.0,"duration":3.0,"unblocked_units":[0],"unblocked_rmeta_units":[],"sections":null}
    "#,
        )
    }

    #[test]
    fn time_lists_the_slowest_units_and_marks_the_critical_path() {
        let timings = two_units();

        let value = parsed(&time(&timings, 1).unwrap());

        let units = value["units"].as_array().unwrap();
        assert_eq!(units.len(), 1);
        assert_eq!(units[0]["name"], "dep");
        assert_eq!(units[0]["features"], json!(["x"]));
        assert_eq!(units[0]["critical"], true);
        assert!(value["build_seconds"].as_f64().unwrap() > 3.9);
        assert_eq!(value["critical_path"], json!(["dep v2.0.0", "app v1.0.0"]));
    }

    #[test]
    fn time_json_adds_sections_in_milliseconds_only_when_asked() {
        let timings = timings_of(
            r#"{"i":0,"name":"solo","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":0.3,"unblocked_units":[],"sections":[["frontend",{"start":0.0,"end":0.1}],["codegen",{"start":0.1,"end":0.3}]]},
               {"i":1,"name":"libc","version":"0.2.0","mode":"todo","target":"","features":[],"start":0.0,"duration":0.1,"unblocked_units":[],"sections":null}"#,
        );

        let without = parsed(&time(&timings, 10).unwrap());
        let with = parsed(&time_with_sections(&timings, 10).unwrap());

        assert!(without["units"][0].get("sections").is_none());
        assert_eq!(
            with["units"][0]["sections"],
            json!([{"name": "frontend", "seconds": 0.1}, {"name": "codegen", "seconds": 0.2}])
        );
        assert_eq!(with["units"][1]["sections"], json!([]));
    }

    #[test]
    fn report_gives_null_sizes_without_a_binary_and_numbers_with_one() {
        let graph = parse("0app v1.0.0\n1dep v2.0.0\n").unwrap();
        let timings = two_units();
        let by_crate = BTreeMap::from([("dep".to_owned(), 4096)]);

        let without_binary =
            parsed(&report(&breakdown(&graph, &timings, None).unwrap(), 5).unwrap());
        let with_binary =
            parsed(&report(&breakdown(&graph, &timings, Some(&by_crate)).unwrap(), 5).unwrap());

        assert_eq!(without_binary["sized"], false);
        assert_eq!(
            without_binary["dependencies"][0]["exclusive"]["bytes"],
            Value::Null
        );
        assert_eq!(with_binary["package"], "app v1.0.0");
        assert_eq!(with_binary["dependencies"][0]["name"], "dep");
        assert_eq!(with_binary["dependencies"][0]["exclusive"]["bytes"], 4096);
        assert_eq!(with_binary["dependencies"][0]["exclusive_crates"], 1);
    }

    #[test]
    fn time_json_is_pinned() {
        let value = parsed(&time(&two_units(), 10).unwrap());

        assert_eq!(
            value,
            json!({
                "build_seconds": 4.0,
                "critical_path": ["dep v2.0.0", "app v1.0.0"],
                "units": [
                    {"name": "dep", "version": "2.0.0", "target": "", "features": ["x"], "seconds": 3.0, "critical": true},
                    {"name": "app", "version": "1.0.0", "target": "", "features": [], "seconds": 1.0, "critical": true}
                ]
            })
        );
    }

    #[test]
    fn time_by_kind_json_is_pinned() {
        let timings = timings_of(
            r#"
        {"i":0,"name":"bs","version":"1.0.0","mode":"run-custom-build","target":" build-script (run)","features":[],"start":0.0,"duration":1.0,"unblocked_units":[1],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"derive","version":"1.0.0","mode":"todo","target":"","features":[],"start":1.0,"duration":2.0,"unblocked_units":[2],"unblocked_rmeta_units":[],"sections":null},
        {"i":2,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":3.0,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        );
        let flags = [("derive", true), ("app", false)]
            .into_iter()
            .map(|(n, p)| ((n.to_owned(), "1.0.0".to_owned()), p))
            .collect();

        let value = parsed(&time_by_kind(&kinds::by_kind(&timings, &flags, 5)).unwrap());

        let share = |kind: &str, units: u64, seconds: f64, share: f64| json!({"kind": kind, "units": units, "seconds": seconds, "share": share});
        let unit = |name: &str, kind: &str, seconds: f64| json!({"name": name, "version": "1.0.0", "kind": kind, "seconds": seconds, "critical": true});
        let by_kind = json!([
            share("compile", 1, 1.0, 0.25),
            share("build_script_compile", 0, 0.0, 0.0),
            share("build_script_run", 1, 1.0, 0.25),
            share("proc_macro", 1, 2.0, 0.5)
        ]);
        assert_eq!(
            value,
            json!({
                "build_seconds": 4.0,
                "kinds": by_kind,
                "slowest_build_scripts": [unit("bs", "build_script_run", 1.0)],
                "slowest_proc_macros": [unit("derive", "proc_macro", 2.0)],
                "critical_path": {
                    "seconds": 4.0,
                    "by_kind": by_kind,
                    "units": [
                        unit("bs", "build_script_run", 1.0),
                        unit("derive", "proc_macro", 2.0),
                        unit("app", "compile", 1.0)
                    ]
                },
                "unknown_units": 0,
                "built_more_than_once": [],
                "shared_with_host": []
            })
        );
    }

    #[test]
    fn time_by_kind_json_lists_packages_built_more_than_once_in_milliseconds() {
        let timings = timings_of(
            r#"
        {"i":0,"name":"p2","version":"1.0.0","mode":"todo","target":"","features":["proc-macro"],"start":0.0,"duration":0.5,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"p2","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":0.25,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        );
        let flags = [(("p2".to_owned(), "1.0.0".to_owned()), false)]
            .into_iter()
            .collect();

        let value = parsed(&time_by_kind(&kinds::by_kind(&timings, &flags, 5)).unwrap());

        assert_eq!(
            value["built_more_than_once"],
            json!([{"name": "p2", "version": "1.0.0", "units": 2, "seconds": 0.75, "extra_seconds": 0.25}])
        );
    }

    #[test]
    fn time_by_kind_json_has_a_host_dependency_row_and_the_shared_list_with_host_sides() {
        use crate::kinds::Side;
        let timings = timings_of(
            r#"
        {"i":0,"name":"syn","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":2.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"both","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        );
        let flags = [("syn", false), ("both", false)]
            .into_iter()
            .map(|(n, p)| ((n.to_owned(), "1.0.0".to_owned()), p))
            .collect();
        let sides = [("syn", Side::HostOnly), ("both", Side::Shared)]
            .into_iter()
            .map(|(n, s)| ((n.to_owned(), "1.0.0".to_owned()), s))
            .collect();

        let value =
            parsed(&time_by_kind(&kinds::by_kind_with_sides(&timings, &flags, &sides, 5)).unwrap());

        let kinds_seen: Vec<&str> = value["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k["kind"].as_str().unwrap())
            .collect();
        assert!(kinds_seen.contains(&"host_dependency"), "{kinds_seen:?}");
        assert_eq!(
            value["shared_with_host"],
            json!([{"name": "both", "version": "1.0.0", "seconds": 1.0}])
        );
    }

    #[test]
    fn report_json_adds_kind_seconds_only_with_kinds() {
        let graph = parse("0app v1.0.0\n1dep v2.0.0\n").unwrap();
        let timings = timings_of(
            r#"
        {"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"dep","version":"2.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":2.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null},
        {"i":2,"name":"dep","version":"2.0.0","mode":"run-custom-build","target":" build-script (run)","features":[],"start":0.0,"duration":1.5,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        );
        let flags: crate::kinds::ProcMacroFlags = [("app", "1.0.0"), ("dep", "2.0.0")]
            .into_iter()
            .map(|(n, v)| ((n.to_owned(), v.to_owned()), false))
            .collect();
        let build = |with: bool| {
            crate::breakdown::breakdown_with_kinds(
                &graph,
                &timings,
                None,
                &BTreeMap::new(),
                with.then_some(&flags),
            )
            .unwrap()
        };

        let plain = parsed(&report(&build(false), 5).unwrap());
        let split = parsed(&report(&build(true), 5).unwrap());

        assert!(
            plain["dependencies"][0]["exclusive"]
                .get("build_script_seconds")
                .is_none()
        );
        assert_eq!(
            split["dependencies"][0]["exclusive"]["build_script_seconds"],
            1.5
        );
        assert_eq!(
            split["dependencies"][0]["exclusive"]["proc_macro_seconds"],
            0.0
        );
        assert_eq!(split["own"]["build_script_seconds"], 0.0);
    }

    #[test]
    fn versions_json_adds_kind_seconds_only_after_add_kinds() {
        let graph = parse("0app v1.0.0\n1x v1.0.0\n1x v2.0.0\n").unwrap();
        let mut found = duplicates::find(&graph);
        found.add_times(&graph, |_| 1.0);
        let plain = parsed(&duplicate_versions(&found, 5).unwrap());
        found.add_kinds(|_| crate::kinds::KindSeconds {
            build_script: 0.4,
            proc_macro: 0.1,
        });

        let split = parsed(&duplicate_versions(&found, 5).unwrap());

        let version = &split["crates"][0]["versions"][0];
        assert_eq!(version["build_script_seconds"], 0.4);
        assert_eq!(version["proc_macro_seconds"], 0.1);
        assert!(
            plain["crates"][0]["versions"][0]
                .get("build_script_seconds")
                .is_none()
        );
    }

    #[test]
    fn report_json_is_pinned() {
        let graph = parse("0app v1.0.0\n1dep v2.0.0\n").unwrap();
        let by_crate = BTreeMap::from([("dep".to_owned(), 4096)]);
        let result = breakdown(&graph, &two_units(), Some(&by_crate)).unwrap();

        let value = parsed(&report(&result, 5).unwrap());

        assert_eq!(
            value,
            json!({
                "package": "app v1.0.0",
                "own": {"seconds": 1.0, "bytes": 0},
                "sized": true,
                "unattributed_bytes": 0,
                "ambiguous_crates": [],
                "dependencies": [
                    {
                        "name": "dep",
                        "version": "2.0.0",
                        "features": ["x"],
                        "exclusive": {"seconds": 3.0, "bytes": 4096},
                        "inclusive": {"seconds": 3.0, "bytes": 4096},
                        "exclusive_crates": 1
                    }
                ]
            })
        );
    }

    #[test]
    fn why_reports_the_shortest_chain_with_crates_and_the_other_path_count() {
        let chains = [
            why_live::Chain {
                symbols: vec!["a::long".into(), "b".into(), "_main".into()],
                reason: None,
            },
            why_live::Chain {
                symbols: vec!["dep::f".into(), "rust_eh_personality".into()],
                reason: Some("dont-dead-strip".into()),
            },
        ];

        let value = parsed(&why(&chains).unwrap());

        assert_eq!(
            value["chain"][0],
            json!({"symbol": "dep::f", "crate": "dep"})
        );
        assert_eq!(value["chain"][1]["crate"], Value::Null);
        assert_eq!(value["root_reason"], "dont-dead-strip");
        assert_eq!(value["other_paths"], 1);
    }

    #[test]
    fn why_without_chains_is_an_empty_chain() {
        let value = parsed(&why(&[]).unwrap());

        assert_eq!(value["chain"], json!([]));
        assert_eq!(value["other_paths"], 0);
    }

    #[test]
    fn a_workspace_report_wraps_the_unchanged_single_package_report() {
        use crate::workspace::Member;
        let graph = parse("0app v1.0.0\n1dep v2.0.0\n").unwrap();
        let result = breakdown(&graph, &two_units(), Some(&BTreeMap::new())).unwrap();
        let single = parsed(&report(&result, 5).unwrap());
        let workspace = Workspace {
            members: vec![
                Member {
                    package: "app".to_owned(),
                    status: Status::Done((result, Detail::default())),
                },
                Member {
                    package: "lib".to_owned(),
                    status: Status::Skipped("builds no binary".to_owned()),
                },
            ],
        };

        let value = parsed(&report_workspace(&workspace, 5).unwrap());

        assert_eq!(value["members"][0]["package"], "app");
        assert_eq!(value["members"][0]["result"], single);
        assert_eq!(value["members"][0]["skipped"], Value::Null);
        assert_eq!(value["members"][1]["result"], Value::Null);
        assert_eq!(value["members"][1]["skipped"], "builds no binary");
    }

    #[test]
    fn report_json_gains_module_and_duplicate_keys_only_when_asked() {
        use crate::detail::ModuleSizes;
        use crate::symbols::Duplicate;

        let graph = parse("0app v1.0.0\n1dep v2.0.0\n").unwrap();
        let result = breakdown(&graph, &two_units(), Some(&BTreeMap::new())).unwrap();
        let detail = Detail {
            modules: Some(ModuleSizes {
                depth: 2,
                rows: vec![("core::fmt".to_owned(), 900), ("app::run".to_owned(), 10)],
            }),
            duplicates: Some(vec![Duplicate {
                function: "core::ptr::drop_glue".to_owned(),
                instances: 3,
                bytes: 300,
            }]),
            files: None,
            sections: None,
        };

        let plain = parsed(&report(&result, 5).unwrap());
        let detailed = parsed(&report_with(&result, 1, &detail).unwrap());

        assert!(plain.get("modules").is_none() && plain.get("duplicates").is_none());
        assert_eq!(
            detailed["modules"],
            json!({"depth": 2, "rows": [{"module": "core::fmt", "bytes": 900}]})
        );
        assert_eq!(
            detailed["duplicates"],
            json!([{"function": "core::ptr::drop_glue", "instances": 3, "bytes": 300}])
        );
    }

    #[test]
    fn report_json_has_sections_only_when_asked_and_they_add_up_to_the_file() {
        use crate::symbols::SectionSizes;

        let graph = parse("0app v1.0.0\n1dep v2.0.0\n").unwrap();
        let result = breakdown(&graph, &two_units(), Some(&BTreeMap::new())).unwrap();
        let detail = Detail {
            sections: Some(SectionSizes {
                rows: vec![(".text".to_owned(), 600), (".eh_frame".to_owned(), 200)],
                debug: 150,
                other: 50,
                total: 1000,
            }),
            ..Detail::default()
        };

        let plain = parsed(&report(&result, 5).unwrap());
        let detailed = parsed(&report_with(&result, 1, &detail).unwrap());

        assert!(plain.get("sections").is_none());
        let sections = &detailed["sections"];
        assert_eq!(sections["total_bytes"], 1000);
        assert_eq!(
            sections["rows"],
            json!([{"name": ".text", "bytes": 600}, {"name": ".eh_frame", "bytes": 200}]),
            "`--top` does not cut sections"
        );
        assert_eq!(sections["debug_bytes"], 150);
        assert_eq!(sections["other_bytes"], 50);
        assert_eq!(sections["hints"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn report_json_has_files_only_when_asked_and_accounts_for_every_byte() {
        use crate::lines::FileSizes;

        let graph = parse("0app v1.0.0\n1dep v2.0.0\n").unwrap();
        let result = breakdown(&graph, &two_units(), Some(&BTreeMap::new())).unwrap();
        let detail = Detail {
            files: Some(FileSizes {
                depth: Some(2),
                rows: vec![
                    ("src/big.rs".to_owned(), 900),
                    ("src/a/".to_owned(), 60),
                    ("lib.rs".to_owned(), 40),
                ],
                no_line_info: 7,
            }),
            ..Detail::default()
        };

        let plain = parsed(&report(&result, 5).unwrap());
        let detailed = parsed(&report_with(&result, 1, &detail).unwrap());

        assert!(plain.get("files").is_none());
        assert_eq!(
            detailed["files"],
            json!({
                "depth": 2,
                "rows": [{"path": "src/big.rs", "bytes": 900}],
                "omitted": {"files": 2, "bytes": 100},
                "no_line_info_bytes": 7
            })
        );
    }

    #[test]
    fn diff_schema_is_pinned() {
        let diff = crate::test_support::sample_diff();
        let verdict = crate::diff::check(
            &diff,
            crate::diff::Gate {
                max_bytes: 1024,
                max_seconds: 0.5,
            },
        );

        let value = parsed(&super::diff(&diff, Some(&verdict), 1).unwrap());

        assert_eq!(
            value,
            json!({
                "base_package": "app v1.0.0",
                "head_package": "app v1.0.0",
                "sizes_comparable": true,
                "total": {
                    "base": {"seconds": 2.0, "bytes": 2000},
                    "head": {"seconds": 2.75, "bytes": 5072},
                    "delta": {"seconds": 0.75, "bytes": 3072}
                },
                "package": {
                    "base": {"seconds": 1.0, "bytes": 1000},
                    "head": {"seconds": 1.0, "bytes": 1000},
                    "delta": {"seconds": 0.0, "bytes": 0}
                },
                "unattributed_bytes_delta": 0,
                "dependencies": [{
                    "name": "a",
                    "change": "changed",
                    "base_version": "1.0.0",
                    "head_version": "1.0.0",
                    "exclusive": {"seconds": 0.5, "bytes": 1024},
                    "exclusive_crates": 0
                }],
                "omitted_dependencies": 1,
                "unchanged_dependencies": 0,
                "gate": {
                    "passed": false,
                    "max_increase_bytes": 1024,
                    "max_increase_seconds": 0.5,
                    "violations": [
                        {"kind": "size", "increase_bytes": 3072, "allowed_bytes": 1024},
                        {"kind": "time", "increase_seconds": 0.75, "allowed_seconds": 0.5}
                    ]
                }
            })
        );
    }

    #[test]
    fn diff_json_has_no_gate_without_the_flag() {
        let value = parsed(&super::diff(&crate::test_support::sample_diff(), None, 5).unwrap());

        assert!(value.get("gate").is_none());
    }

    #[test]
    fn duplicate_versions_schema_is_pinned() {
        let graph = crate::dep_graph::parse(
            "0app v0.1.0\n1a v1.0.0\n2x v1.0.0\n1b v1.0.0\n2x v1.0.5\n1c v1.0.0\n2x v2.0.0\n1y v1.0.0\n1z v1.0.0\n2y v2.0.0\n",
        )
        .unwrap();

        let value = parsed(&duplicate_versions(&crate::duplicates::find(&graph), 1).unwrap());

        assert_eq!(
            value,
            json!({
                "duplicate_crates": 2,
                "extra_versions": 3,
                "crates": [{
                    "name": "x",
                    "extra_versions": 2,
                    "versions": [
                        {"version": "1.0.0", "package": "x v1.0.0", "parents": ["a v1.0.0"],
                         "path": ["app v0.1.0", "a v1.0.0", "x v1.0.0"], "unify": "needs_bump"},
                        {"version": "1.0.5", "package": "x v1.0.5", "parents": ["b v1.0.0"],
                         "path": ["app v0.1.0", "b v1.0.0", "x v1.0.5"], "unify": "needs_bump"},
                        {"version": "2.0.0", "package": "x v2.0.0", "parents": ["c v1.0.0"],
                         "path": ["app v0.1.0", "c v1.0.0", "x v2.0.0"], "unify": "target"}
                    ]
                }],
                "omitted_crates": 1,
                "notes": [crate::duplicates::SIZE_NOTE]
            })
        );
    }

    #[test]
    fn duplicate_versions_with_time_adds_seconds_and_savings_only_then() {
        let graph =
            crate::dep_graph::parse("0app v0.1.0\n1a v1.0.0\n2x v1.0.0\n1b v1.0.0\n2x v2.0.0\n")
                .unwrap();
        let mut found = crate::duplicates::find(&graph);
        found.add_times(&graph, |p| if p.name == "x" { 0.12349 } else { 1.0 });

        let value = parsed(&duplicate_versions(&found, 5).unwrap());

        let x = &value["crates"][0];
        assert_eq!(x["saving"], json!({"seconds": 0.123, "crates": 1}));
        assert_eq!(x["versions"][0]["time_seconds"], 0.123);
        assert_eq!(
            x["versions"][0]["saving"],
            json!({"seconds": 0.123, "crates": 1})
        );
        assert!(x["versions"][1].get("saving").is_none());
        assert_eq!(value["saving"], json!({"seconds": 0.123, "crates": 1}));
        assert_eq!(
            value["notes"],
            json!([crate::duplicates::SIZE_NOTE, crate::duplicates::TIME_NOTE])
        );
    }

    #[test]
    fn duplicate_versions_marks_semver_compatible_versions() {
        let graph = crate::dep_graph::parse("0app v0.1.0\n1x v1.0.5\n1x v1.0.9\n").unwrap();

        let value = parsed(&duplicate_versions(&crate::duplicates::find(&graph), 5).unwrap());

        assert_eq!(value["crates"][0]["versions"][0]["unify"], "compatible");
        assert_eq!(value["omitted_crates"], 0);
    }

    #[test]
    fn duplicate_versions_without_repeats_is_empty() {
        let graph = crate::dep_graph::parse("0app v0.1.0\n1x v1.0.0\n").unwrap();

        let value = parsed(&duplicate_versions(&crate::duplicates::find(&graph), 5).unwrap());

        assert_eq!(value["duplicate_crates"], 0);
        assert_eq!(value["crates"], json!([]));
    }

    #[test]
    fn unused_json_has_the_pinned_schema() {
        let value = parsed(&unused(&sample_unused()).unwrap());

        assert_eq!(value["package"], "app v0.1.0");
        assert_eq!(value["skipped"], json!({"required": 2, "no_effect": 1}));
        assert!(value["note"].as_str().unwrap().contains("candidates"));
        let tls = &value["candidates"][0];
        assert_eq!(tls["feature"], "tls");
        assert_eq!(tls["also_removed"], json!([]));
        assert_eq!(tls["size_saved_bytes"], 2048);
        assert_eq!(tls["time_saved_seconds"], 1.5);
        assert_eq!(
            tls["removed_crates"],
            json!(["rustls v0.23.0", "ring v0.17.0"])
        );
        assert_eq!(
            tls["crate_size_saved"],
            json!([{"crate": "rustls", "bytes": 1536}, {"crate": "app", "bytes": 512}])
        );
        assert_eq!(value["candidates"][1]["also_removed"], json!(["default"]));
    }

    #[test]
    fn suggest_json_has_the_pinned_schema() {
        let value = parsed(&suggest(&sample_suggestions()).unwrap());

        assert_eq!(value["package"], "app v0.1.0");
        assert_eq!(
            value["not_proposed"],
            json!({"other_package": 2, "untraced": 1})
        );
        assert!(
            value["note"]
                .as_str()
                .unwrap()
                .contains("Nothing was changed")
        );
        let tls = &value["proposals"][0];
        assert_eq!(tls["feature"], "tls");
        assert_eq!(tls["size_saved_bytes"], 2048);
        assert_eq!(tls["time_saved_seconds"], 1.5);
        assert_eq!(tls["removed_crates"], json!(["rustls v0.23.0"]));
        assert_eq!(
            tls["changes"],
            json!([{"kind": "remove_from_feature", "owner": "default", "entry": "tls",
                    "remaining": ["std"], "feature": null}])
        );
        let kinds: Vec<&str> = value["proposals"][1]["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["drop_from_features_flag", "no_default_features"]);
    }

    #[test]
    fn an_ablate_row_names_the_dependency_only_when_it_is_one() {
        use crate::ablate::{DepOrigin, Row};
        let outcome = || Outcome::Failed("error".to_owned());
        let result = Ablation {
            package: "app v0.1.0".to_owned(),
            baseline_bytes: None,
            rows: vec![
                Row {
                    feature: "own".to_owned(),
                    also_removed: Vec::new(),
                    outcome: outcome(),
                    dependency: None,
                },
                Row {
                    feature: "ext/heavy".to_owned(),
                    also_removed: Vec::new(),
                    outcome: outcome(),
                    dependency: Some(DepOrigin {
                        package: "ext".to_owned(),
                        key: "ext".to_owned(),
                        feature: "heavy".to_owned(),
                        places: vec![Place::Member, Place::WorkspaceRoot],
                    }),
                },
            ],
            kept_on: Vec::new(),
        };

        let value = parsed(&ablate(&result).unwrap());

        assert_eq!(value["rows"][0].get("dependency"), None);
        assert_eq!(
            value["rows"][1]["dependency"],
            json!({"package": "ext", "key": "ext", "feature": "heavy",
                   "places": ["member", "workspace_root"]})
        );
    }

    #[test]
    fn time_analysis_json_is_pinned() {
        let timings = test_support::analysis_sample();
        let what_if = crate::whatif::what_if(&timings, "slow").unwrap();
        let measured = crate::parallelism::measure(&timings, 4, 1).unwrap();

        let value = parsed(&time_analysis(&timings, Some(&what_if), Some(&measured)).unwrap());

        assert_eq!(
            value,
            json!({
                "build_seconds": 6.0,
                "what_if": {
                    "query": "slow",
                    "units": 1,
                    "before_seconds": 6.0,
                    "after_seconds": 4.0,
                    "saved_seconds": 2.0,
                    "before_path": ["root v1.0.0", "slow v1.0.0", "app v1.0.0"],
                    "after_path": ["root v1.0.0", "quick v1.0.0", "app v1.0.0"]
                },
                "parallelism": {
                    "threads": 4,
                    "average": 1.333,
                    "peak": 2,
                    "utilization": 0.333,
                    "limit": "dependency_chain",
                    "seconds_by_level": [
                        {"running": 1, "seconds": 4.0},
                        {"running": 2, "seconds": 2.0}
                    ],
                    "idle": [
                        {"from": 3.0, "to": 6.0, "seconds": 3.0, "units": ["slow v1.0.0", "app v1.0.0"]}
                    ]
                }
            })
        );
    }

    #[test]
    fn time_analysis_json_has_only_the_parts_asked_for() {
        let timings = test_support::analysis_sample();
        let what_if = crate::whatif::what_if(&timings, "slow").unwrap();

        let value = parsed(&time_analysis(&timings, Some(&what_if), None).unwrap());

        assert!(value.get("what_if").is_some());
        assert!(value.get("parallelism").is_none());
    }

    #[test]
    fn plain_time_json_keeps_its_keys_whatever_the_analyses_add() {
        let value = parsed(&time(&test_support::analysis_sample(), 10).unwrap());

        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["build_seconds", "critical_path", "units"]);
    }

    #[test]
    fn time_incremental_json_is_pinned() {
        let timings = test_support::analysis_sample();
        let result = crate::incremental::analyze(&timings, 6.5, 2).unwrap();

        let value = parsed(&time_incremental(&result, "src/main.rs", 1).unwrap());

        assert_eq!(
            value,
            json!({
                "touched": "src/main.rs",
                "total_seconds": 6.5,
                "recompiled_units": 4,
                "fresh_units": 2,
                "chain_seconds": 6.0,
                "link_and_other_seconds": 0.5,
                "link_may_dominate": false,
                "recompiled": [
                    {"name": "slow", "version": "1.0.0", "target": "", "seconds": 4.0}
                ]
            })
        );
    }
}
