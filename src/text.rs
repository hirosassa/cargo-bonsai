//! Human-readable rendering of command results.

use crate::ablate::{Ablation, Outcome, Plan};
use crate::breakdown::{Breakdown, Row};
use crate::cost::Cost;
use crate::detail::Detail;
use crate::diff::{Compared, DependencyChange, Diff, Kind, Verdict, Violation};
use crate::duplicates::{self, DuplicateCrate, Duplicates, Saving, Unify, VersionUse};
use crate::incremental::Incremental;
use crate::kinds::{self, ByKind, KindTotal, Rebuilt, SharedWithHost, UnitKind};
use crate::lines::FileSizes;
use crate::parallelism::{Limit, Parallelism};
use crate::suggest::{self, Change, Suggestions};
use crate::symbols::{self, SectionSizes};
use crate::timings::{Timings, Unit};
use crate::tree::Chain;
use crate::unification::KeptOn;
use crate::unused::{self, Unused};
use crate::whatif::{Chain as Longest, WhatIf};
use crate::why_live;
use crate::workspace::{Status, Workspace};

/// Renders a chain: the queried feature first, then each enabler down to the root cause.
#[must_use]
pub fn features(chain: &Chain) -> String {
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

fn render_unit(unit: &Unit, critical: &[&Unit], sections: bool) -> String {
    let marker = if critical.iter().any(|c| c.index == unit.index) {
        '*'
    } else {
        ' '
    };
    let features = if unit.features.is_empty() {
        String::new()
    } else {
        format!("  [{}]", unit.features.join(","))
    };
    let breakdown = if sections && !unit.sections.is_empty() {
        let parts: Vec<String> = unit
            .sections
            .iter()
            .map(|s| format!("{} {:.2}s", s.name, s.seconds))
            .collect();
        format!("        {}\n", parts.join("  "))
    } else {
        String::new()
    };
    format!(
        "{marker} {:>6.2}s  {unit}{features}\n{breakdown}",
        unit.duration
    )
}

/// Renders the slowest units of a build, marking those on the critical path with `*`,
/// followed by the critical path itself.
#[must_use]
pub fn time(timings: &Timings, top: usize) -> String {
    render_time(timings, top, false)
}

/// Like [`time`], with each unit's compiler phases (frontend, codegen, ...) listed under it.
#[must_use]
pub fn time_with_sections(timings: &Timings, top: usize) -> String {
    render_time(timings, top, true)
}

fn render_time(timings: &Timings, top: usize, sections: bool) -> String {
    let critical = timings.critical_units();
    let rows: Vec<String> = timings
        .slowest(top)
        .into_iter()
        .map(|u| render_unit(u, &critical, sections))
        .collect();
    let path: Vec<String> = critical.iter().map(ToString::to_string).collect();
    format!(
        "{}\nbuild took {:.2}s; durations are wall-clock and overlap; * = on the critical path\ncritical path: {}\n",
        rows.concat(),
        timings.total(),
        path.join(" -> ")
    )
}

const ANALYSIS_NOTE: &str =
    "estimates from wall-clock timings of one build, not a promise of what a rebuild would do\n";

/// How many units an idle stretch names before saying `+N more`.
const IDLE_UNITS_SHOWN: usize = 3;

fn chain_labels(timings: &Timings, chain: &Longest) -> String {
    timings.labels(&chain.path).join(" -> ")
}

fn what_if_section(timings: &Timings, what_if: &WhatIf) -> String {
    let units = what_if.matched.len();
    let plural = if units == 1 { "unit" } else { "units" };
    format!(
        "what if `{}` took no time ({units} {plural} set to zero)?\n  longest dependency chain: {:.2}s -> {:.2}s (saves {:.2}s)\n  before: {}\n  after:  {}\n",
        what_if.query,
        what_if.before.seconds,
        what_if.after.seconds,
        what_if.saved(),
        chain_labels(timings, &what_if.before),
        chain_labels(timings, &what_if.after),
    )
}

fn parallelism_section(timings: &Timings, p: &Parallelism) -> String {
    let levels: Vec<String> = p
        .seconds_by_level()
        .iter()
        .map(|(running, seconds)| format!("{running}: {seconds:.2}s"))
        .collect();
    let idle: Vec<String> = p
        .idle
        .iter()
        .map(|i| {
            let names: Vec<String> = i
                .units
                .iter()
                .filter_map(|n| timings.unit(*n))
                .map(|u| format!("{} v{}", u.name, u.version))
                .collect();
            let more = names.len().saturating_sub(IDLE_UNITS_SHOWN);
            let mut shown = names;
            shown.truncate(IDLE_UNITS_SHOWN);
            if more > 0 {
                shown.push(format!("+{more} more"));
            }
            let what = if shown.is_empty() {
                "nothing running".to_owned()
            } else {
                shown.join(", ")
            };
            format!(
                "    {:>6.2}s  {:.2}s - {:.2}s  {what}\n",
                i.seconds(),
                i.from,
                i.to
            )
        })
        .collect();
    let verdict = match p.limit {
        Limit::Cpu => "CPU-bound: most threads were busy most of the time",
        Limit::DependencyChain => {
            "limited by the dependency chain: threads sat idle waiting for dependencies"
        }
    };
    format!(
        "parallelism over {:.2}s on {} threads:\n  average {:.2} units at once ({:.0}% of the threads), peak {}\n  seconds by number of units running: {}\n  longest stretches with at most 1 unit running:\n{}  verdict: {verdict}\n",
        p.build_seconds,
        p.threads,
        p.average,
        p.utilization * 100.0,
        p.peak,
        levels.join("  "),
        idle.concat(),
    )
}

/// Renders the `time --what-if` and `time --parallelism` analyses, whichever were asked for.
#[must_use]
pub fn time_analysis(
    timings: &Timings,
    what_if: Option<&WhatIf>,
    parallelism: Option<&Parallelism>,
) -> String {
    let sections: Vec<String> = what_if
        .map(|w| what_if_section(timings, w))
        .into_iter()
        .chain(parallelism.map(|p| parallelism_section(timings, p)))
        .collect();
    format!("{}\n{ANALYSIS_NOTE}", sections.join("\n"))
}

const INCREMENTAL_NOTE: &str = "measured once, so a rough guide: small rebuilds are noisy\nthe linker runs inside the last unit, so a link is counted in that unit's seconds; \"link and other\" is only what the longest chain leaves over (cargo's own work, mostly)\n";

const LINK_HINT: &str = "the slowest unit ends in a link; if linking is what takes the time, a faster linker (lld, mold) or a lighter `debug` / `split-debuginfo` setting may help. Your current settings were not read, so check what you have first\n";

/// Renders `time --incremental`: what a rebuild after touching `touched` recompiled, the
/// `top` slowest of it, and what is left of the rebuild's time once the longest chain is
/// taken out.
#[must_use]
pub fn time_incremental(result: &Incremental, touched: &str, top: usize) -> String {
    let rows: Vec<String> = result
        .recompiled
        .iter()
        .take(top)
        .map(|u| format!("  {:>6.2}s  {}\n", u.seconds, u.label))
        .collect();
    let hidden = result.recompiled.len().saturating_sub(top);
    let more = if hidden > 0 {
        format!("  ... and {hidden} more\n")
    } else {
        String::new()
    };
    let hint = if result.link_may_dominate() {
        LINK_HINT
    } else {
        ""
    };
    format!(
        "rebuild after touching {touched}: {:.2}s\nrecompiled {} units, {} were up to date:\n{}{more}longest chain of recompiled units: {:.2}s\nlink and other (estimated): {:.2}s\n{hint}{INCREMENTAL_NOTE}",
        result.total_seconds,
        result.recompiled.len(),
        result.fresh,
        rows.concat(),
        result.chain_seconds,
        result.other_seconds(),
    )
}

fn kind_rows(totals: &[KindTotal], whole: f64) -> String {
    let rows: Vec<String> = totals
        .iter()
        .map(|t| {
            format!(
                "{:<22}{:>6}  {:>8.2}s  {:>5.1}%\n",
                t.kind.label(),
                t.units,
                t.seconds,
                kinds::share(t.seconds, whole) * 100.0
            )
        })
        .collect();
    rows.concat()
}

fn unit_rows(units: &[(&Unit, UnitKind)]) -> String {
    let rows: Vec<String> = units
        .iter()
        .map(|(u, _)| format!("  {:>6.2}s  {u}\n", u.duration))
        .collect();
    rows.concat()
}

fn slowest_rows(title: &str, units: &[(&Unit, UnitKind)]) -> String {
    if units.is_empty() {
        return String::new();
    }
    format!("\n{title}:\n{}", unit_rows(units))
}

fn rebuilt_rows(rebuilt: &[Rebuilt]) -> String {
    if rebuilt.is_empty() {
        return String::new();
    }
    let rows: Vec<String> = rebuilt
        .iter()
        .map(|r| {
            format!(
                "  {:>6.2}s  {} v{}  built {} times, {:.2}s of it repeated\n",
                r.seconds, r.name, r.version, r.units, r.extra_seconds
            )
        })
        .collect();
    format!(
        "\nbuilt more than once (typically for both host and target with --target; the report does not say which):\n{}",
        rows.concat()
    )
}

fn shared_with_host_rows(shared: &[SharedWithHost]) -> String {
    if shared.is_empty() {
        return String::new();
    }
    let rows: Vec<String> = shared
        .iter()
        .map(|s| format!("  {:>6.2}s  {} v{}\n", s.seconds, s.name, s.version))
        .collect();
    format!(
        "\nshared with the host side (needed by proc-macros / build scripts and by normal code; counted as compile, not split):\n{}",
        rows.concat()
    )
}

/// Renders the build time split by what each unit is (compile, build script, proc-macro),
/// the slowest build scripts and proc-macros, and how much of the critical path each kind holds.
#[must_use]
pub fn time_by_kind(split: &ByKind<'_>) -> String {
    let total = split.total_seconds();
    let critical = split.critical_seconds();
    let macros: Vec<(&Unit, UnitKind)> = split
        .slowest_proc_macros
        .iter()
        .map(|u| (*u, UnitKind::ProcMacro))
        .collect();
    let special: Vec<(&Unit, UnitKind)> = split
        .critical_units
        .iter()
        .copied()
        .filter(|(_, k)| {
            matches!(
                k,
                UnitKind::BuildScriptCompile | UnitKind::BuildScriptRun | UnitKind::ProcMacro
            )
        })
        .collect();
    let on_path = unit_rows(&special);
    let on_path = if on_path.is_empty() {
        String::new()
    } else {
        format!("build scripts and proc-macros on the critical path:\n{on_path}")
    };
    format!(
        "{:<22}{:>6}  {:>9}  {:>6}\n{}{:<22}{:>6}  {:>8.2}s\n{}{}\ncritical path ({critical:.2}s of unit time; share of that):\n{}{on_path}{}{}\nbuild took {:.2}s; unit times are wall-clock sums and overlap, so they exceed it\n",
        "kind",
        "units",
        "seconds",
        "share",
        kind_rows(&split.totals, total),
        "total",
        split.totals.iter().map(|t| t.units).sum::<usize>(),
        total,
        slowest_rows("slowest build scripts", &split.slowest_build_scripts),
        slowest_rows("slowest proc-macros", &macros),
        kind_rows(&split.critical_totals, critical),
        rebuilt_rows(&split.rebuilt),
        shared_with_host_rows(&split.shared_with_host),
        split.build_seconds,
    )
}

fn render_chain_symbols(chain: &why_live::Chain) -> String {
    let rows: Vec<String> = chain
        .symbols
        .iter()
        .enumerate()
        .map(|(i, symbol)| {
            let prefix = if i == 0 { "" } else { "  <- " };
            let (name, krate) = symbols::name_and_crate(symbol);
            let krate = krate.map_or_else(String::new, |c| format!("  [{c}]"));
            format!("{prefix}{name}{krate}\n")
        })
        .collect();
    let reason = chain
        .reason
        .as_ref()
        .map_or_else(String::new, |r| format!("root: {r}\n"));
    format!("{}{reason}", rows.concat())
}

/// Renders the shortest reference chain that keeps a symbol alive, with each link's crate,
/// and how many other chains there are.
#[must_use]
pub fn why(chains: &[why_live::Chain]) -> String {
    let Some((shortest, others)) = why_live::shortest(chains) else {
        return String::new();
    };
    let more = match others {
        0 => String::new(),
        1 => "(1 other reference path not shown)\n".to_owned(),
        n => format!("({n} other reference paths not shown)\n"),
    };
    format!("{}{more}", render_chain_symbols(shortest))
}

const KIB: u64 = 1024;

/// `1.5 KiB`-style size with one decimal (integer math, rounded down).
fn format_bytes(bytes: u64) -> String {
    let units = [(KIB.saturating_mul(KIB), "MiB"), (KIB, "KiB")];
    for (unit, label) in units {
        if bytes >= unit {
            let whole = bytes.checked_div(unit).unwrap_or(0);
            let tenths = bytes
                .checked_rem(unit)
                .and_then(|rest| rest.checked_mul(10))
                .and_then(|rest| rest.checked_div(unit))
                .unwrap_or(0);
            return format!("{whole}.{tenths} {label}");
        }
    }
    format!("{bytes} B")
}

fn signed_bytes(bytes: i64) -> String {
    let sign = if bytes < 0 { "-" } else { "" };
    format!("{sign}{}", format_bytes(bytes.unsigned_abs()))
}

/// Seconds with two decimals; a difference too small to show is `0.00`, never `-0.00`.
fn signed_seconds(seconds: f64) -> String {
    let text = format!("{seconds:.2}");
    if text == "-0.00" {
        "0.00".to_owned()
    } else {
        text
    }
}

/// Renders the builds `ablate --plan` would run.
#[must_use]
pub fn ablate_plan(plan: &Plan) -> String {
    let lines: Vec<String> = plan
        .builds
        .iter()
        .enumerate()
        .map(|(i, build)| {
            let what = match &build.feature {
                None => "baseline".to_owned(),
                Some(feature) if build.dependency => {
                    format!("without `{feature}` written on the dependency")
                }
                Some(feature) if build.also_removed.is_empty() => format!("without `{feature}`"),
                Some(feature) => format!(
                    "without `{feature}` (also removes {})",
                    build.also_removed.join(", ")
                ),
            };
            format!(
                "{:>3}. {what}\n       {}\n",
                i.saturating_add(1),
                build.command
            )
        })
        .collect();
    let copy = if plan.in_copy {
        "Every build runs in a throw-away copy of the project, with the feature removed from the copy's Cargo.toml (yours is not touched).\n"
    } else {
        ""
    };
    format!(
        "{} builds for {}, one after the other (nothing was built):\n{copy}{}",
        plan.builds.len(),
        plan.package,
        lines.concat()
    )
}

/// Each member under its own heading; members that were left out say why.
fn per_member<T>(workspace: &Workspace<T>, render: impl Fn(&T) -> String) -> String {
    workspace
        .members
        .iter()
        .map(|member| {
            let body = match &member.status {
                Status::Done(value) => render(value),
                Status::Skipped(reason) => format!("skipped: {reason}\n"),
            };
            format!("== {} ==\n{body}", member.package)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Renders the builds `ablate --plan --workspace` would run, member by member.
#[must_use]
pub fn ablate_plan_workspace(workspace: &Workspace<Plan>) -> String {
    let (builds, members) =
        workspace
            .members
            .iter()
            .fold((0_usize, 0_usize), |(builds, members), m| match &m.status {
                Status::Done(plan) => (
                    builds.saturating_add(plan.builds.len()),
                    members.saturating_add(1),
                ),
                Status::Skipped(_) => (builds, members),
            });
    format!(
        "{}\n{builds} builds across {members} members (nothing was built).\n",
        per_member(workspace, ablate_plan)
    )
}

/// Renders `ablate` for every member of the workspace.
#[must_use]
pub fn ablate_workspace(workspace: &Workspace<Ablation>) -> String {
    per_member(workspace, ablate)
}

/// Renders `unused` for every member of the workspace.
#[must_use]
pub fn unused_workspace(workspace: &Workspace<Unused>) -> String {
    per_member(workspace, unused)
}

/// Renders `report` for every member of the workspace.
#[must_use]
pub fn report_workspace(workspace: &Workspace<(Breakdown, Detail)>, top: usize) -> String {
    per_member(workspace, |(breakdown, detail)| {
        report_with(breakdown, top, detail)
    })
}

/// Renders `suggest` for every member of the workspace.
#[must_use]
pub fn suggest_workspace(workspace: &Workspace<Suggestions>) -> String {
    per_member(workspace, suggest)
}

/// The features other workspace members also switch on, or nothing when there are none.
/// A build of one package (`-p`) never sees those members, so its numbers do not include them.
fn kept_on_section(kept_on: &[KeptOn]) -> String {
    if kept_on.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "Also switched on by other workspace members, so a build of the whole workspace keeps these on (the numbers above are for this package alone):\n",
    );
    for kept in kept_on {
        out.push_str("  ");
        out.push_str(&kept.feature);
        out.push_str(": ");
        out.push_str(&kept.by.join(", "));
        out.push('\n');
    }
    out
}

/// Renders the crates built in several versions, the ones with the most versions first.
#[must_use]
pub fn duplicate_versions(result: &Duplicates, top: usize) -> String {
    if result.crates.is_empty() {
        return "No crate is built in more than one version.\n".to_owned();
    }
    let mut out = format!(
        "{} crates are built in several versions; unifying them would drop {} packages{}.\n",
        result.crates.len(),
        result.extra_versions(),
        result
            .saving
            .map_or_else(String::new, |s| format!(" (about {})", saving_text(s))),
    );
    for krate in result.crates.iter().take(top) {
        out.push('\n');
        out.push_str(&duplicate_crate(krate));
    }
    let omitted = result.crates.len().saturating_sub(top);
    if omitted > 0 {
        out.push_str("\n... and ");
        out.push_str(&omitted.to_string());
        out.push_str(" more (see --top)\n");
    }
    out.push('\n');
    out.push_str(duplicates::SIZE_NOTE);
    out.push('\n');
    if result.saving.is_some() {
        out.push_str(duplicates::TIME_NOTE);
        out.push('\n');
    }
    out
}

/// `1.23s, 2 packages`.
fn saving_text(saving: Saving) -> String {
    format!("{:.2}s, {} packages", saving.seconds, saving.crates)
}

fn duplicate_crate(krate: &DuplicateCrate) -> String {
    let mut out = format!("{}: {} versions", krate.name, krate.versions.len());
    if let Some(saving) = krate.saving {
        let part = format!(", unifying saves about {}", saving_text(saving));
        out.push_str(&part);
    }
    out.push('\n');
    let target = krate
        .target()
        .map(|p| p.version.as_str())
        .unwrap_or_default();
    for version in &krate.versions {
        out.push_str(&duplicate_version(&krate.name, target, version));
    }
    out
}

fn duplicate_version(name: &str, target: &str, version: &VersionUse) -> String {
    let package = &version.package;
    let verdict = match version.unify {
        Unify::Target => "highest: the others would move to it".to_owned(),
        Unify::Compatible => format!(
            "compatible: cargo update -p {name}@{} --precise {target}",
            package.version
        ),
        Unify::NeedsBump => {
            format!("not compatible with {target}: its dependents need a newer requirement")
        }
    };
    let parents = if version.parents.is_empty() {
        "(queried package)".to_owned()
    } else {
        version
            .parents
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let path = version
        .path
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" -> ");
    let mut out =
        format!("  {package}  [{verdict}]\n    pulled in by: {parents}\n    path: {path}\n");
    if let Some(time) = version.time {
        let mut line = format!("    compile time: {:.2}s", time.seconds);
        if let Some(kinds) = time.kinds {
            let part = format!(
                " (build script {:.2}s, proc-macro {:.2}s)",
                kinds.build_script, kinds.proc_macro
            );
            line.push_str(&part);
        }
        if let Some(saving) = time.saving {
            let part = format!("; dropping it saves about {}", saving_text(saving));
            line.push_str(&part);
        }
        line.push('\n');
        out.push_str(&line);
    }
    out
}

/// Renders what each feature costs, the one that saves the most size first.
#[must_use]
pub fn ablate(result: &Ablation) -> String {
    let header = [
        "feature",
        "removed with",
        "size saved",
        "time saved",
        "crates gone",
    ];
    let cells: Vec<[String; 5]> = result
        .rows
        .iter()
        .map(|row| {
            let removed_with = if row.also_removed.is_empty() {
                "-".to_owned()
            } else {
                row.also_removed.join(", ")
            };
            match &row.outcome {
                Outcome::Built(delta) => [
                    row.feature.clone(),
                    removed_with,
                    delta.bytes.map_or_else(|| "-".to_owned(), signed_bytes),
                    format!("{}s", signed_seconds(delta.seconds)),
                    delta.removed_crates.len().to_string(),
                ],
                Outcome::Failed(error) => [
                    row.feature.clone(),
                    removed_with,
                    format!("build failed ({error})"),
                    String::new(),
                    String::new(),
                ],
            }
        })
        .collect();
    let widths: Vec<usize> = (0..header.len())
        .map(|column| {
            cells
                .iter()
                .filter_map(|row| row.get(column))
                // A failure message runs on past its column instead of widening it.
                .filter(|cell| !cell.starts_with("build failed"))
                .map(|cell| cell.chars().count())
                .chain(header.get(column).map(|h| h.chars().count()))
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |columns: &[&str]| {
        let padded: Vec<String> = columns
            .iter()
            .zip(&widths)
            .enumerate()
            .map(|(i, (cell, w))| {
                // The failure message in `size saved` runs on instead of being padded.
                if i < 2 {
                    format!("{cell:<w$}")
                } else {
                    format!("{cell:>w$}")
                }
            })
            .collect();
        format!("{}\n", padded.join("  ").trim_end())
    };
    let mut out = line(&header);
    for row in &cells {
        let columns: Vec<&str> = row.iter().map(String::as_str).collect();
        out.push_str(&line(&columns));
    }
    let baseline = result.baseline_bytes.map_or_else(String::new, |b| {
        format!(" (baseline binary: {})", format_bytes(b))
    });
    out.push_str("Each row removes one feature of ");
    out.push_str(&result.package);
    out.push_str(" and rebuilds");
    out.push_str(&baseline);
    out.push_str("; `removed with` lists the features that had to go as well.\n");
    out.push_str("Times are wall-clock from a single measurement: treat them as a rough guide.\n");
    if result.rows.iter().any(|row| row.dependency.is_some()) {
        out.push_str(DEPENDENCY_NOTE);
    }
    out.push_str(&kept_on_section(&result.kept_on));
    out
}

/// What a `dep/feature` row is, shown whenever one is.
const DEPENDENCY_NOTE: &str = "Rows named `dependency/feature` remove a feature written on that dependency's declaration, in a throw-away copy of the project: your Cargo.toml is not changed.\n";

/// Renders the features whose removal still builds and saves something.
#[must_use]
pub fn unused(result: &Unused) -> String {
    let mut out = if result.candidates.is_empty() {
        format!("No removal candidates in {}.\n", result.package)
    } else {
        let header = [
            "feature",
            "removed with",
            "size saved",
            "time saved",
            "crates gone",
        ];
        let cells: Vec<[String; 5]> = result
            .candidates
            .iter()
            .map(|candidate| {
                let removed_with = if candidate.also_removed.is_empty() {
                    "-".to_owned()
                } else {
                    candidate.also_removed.join(", ")
                };
                [
                    candidate.feature.clone(),
                    removed_with,
                    candidate
                        .delta
                        .bytes
                        .map_or_else(|| "-".to_owned(), signed_bytes),
                    format!("{}s", signed_seconds(candidate.delta.seconds)),
                    candidate.delta.removed_crates.len().to_string(),
                ]
            })
            .collect();
        let widths: Vec<usize> = (0..header.len())
            .map(|column| {
                cells
                    .iter()
                    .filter_map(|row| row.get(column))
                    .map(|cell| cell.chars().count())
                    .chain(header.get(column).map(|h| h.chars().count()))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        let line = |columns: &[&str]| {
            let padded: Vec<String> = columns
                .iter()
                .zip(&widths)
                .enumerate()
                .map(|(i, (cell, w))| {
                    if i < 2 {
                        format!("{cell:<w$}")
                    } else {
                        format!("{cell:>w$}")
                    }
                })
                .collect();
            format!("{}\n", padded.join("  ").trim_end())
        };
        let mut table = format!(
            "{} removal candidates in {}:\n",
            result.candidates.len(),
            result.package
        );
        table.push_str(&line(&header));
        for row in &cells {
            let columns: Vec<&str> = row.iter().map(String::as_str).collect();
            table.push_str(&line(&columns));
        }
        if result.candidates.iter().any(|c| c.dependency.is_some()) {
            table.push_str(DEPENDENCY_NOTE);
        }
        table
    };
    let mut skipped = Vec::new();
    if result.required > 0 {
        skipped.push(format!(
            "{} needed (the package does not build without them)",
            result.required
        ));
    }
    if result.no_effect > 0 {
        skipped.push(format!(
            "{} with no effect on size or crates",
            result.no_effect
        ));
    }
    if !skipped.is_empty() {
        out.push_str("Not listed: ");
        out.push_str(&skipped.join("; "));
        out.push_str(".\n");
    }
    out.push_str(&kept_on_section(&result.kept_on));
    for note in unused::NOTES {
        out.push_str(note);
        out.push('\n');
    }
    out
}

fn quoted_list(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|item| format!("\"{item}\"")).collect();
    format!("[{}]", quoted.join(", "))
}

fn change_line(change: &Change) -> String {
    match change {
        Change::RemoveFromFeature {
            owner,
            entry,
            remaining,
        } => format!(
            "  [features] remove \"{entry}\" from `{owner}`: {owner} = {}\n",
            quoted_list(remaining)
        ),
        Change::DropFromFeaturesFlag { feature } => {
            format!("  stop passing `{feature}` with --features\n")
        }
        Change::RemoveDependencyFeature {
            key,
            feature,
            in_member,
            in_workspace_root,
        } => {
            let member =
                format!("  [dependencies] remove \"{feature}\" from the features of `{key}`\n");
            let root = format!(
                "  [workspace.dependencies] in the workspace root: remove \"{feature}\" from the features of `{key}` (affects every member that inherits it)\n"
            );
            match (in_member, in_workspace_root) {
                (true, true) => member + &root,
                (true, false) => member,
                (false, true) => root,
                (false, false) => String::new(),
            }
        }
        Change::NoDefaultFeatures => {
            "  build with --no-default-features (dependents: `default-features = false`)\n"
                .to_owned()
        }
    }
}

/// Renders the edits that would switch off each unused feature, and what each saves.
#[must_use]
pub fn suggest(result: &Suggestions) -> String {
    let mut out = if result.proposals.is_empty() {
        format!("No edits to suggest for {}.\n", result.package)
    } else {
        format!(
            "{} edits to try for {} (nothing was changed):\n",
            result.proposals.len(),
            result.package
        )
    };
    for proposal in &result.proposals {
        let size = proposal
            .delta
            .bytes
            .map_or_else(String::new, |bytes| format!("{}, ", signed_bytes(bytes)));
        let heading = format!(
            "{}: saves {size}{}s, {} crates gone\n",
            proposal.feature,
            signed_seconds(proposal.delta.seconds),
            proposal.delta.removed_crates.len()
        );
        out.push_str(&heading);
        for change in &proposal.changes {
            out.push_str(&change_line(change));
        }
    }
    out.push_str(&kept_on_section(&result.kept_on));
    let mut skipped = Vec::new();
    if result.other_package > 0 {
        skipped.push(format!(
            "{} switched on by another package (not fixable in this manifest)",
            result.other_package
        ));
    }
    if result.untraced > 0 {
        skipped.push(format!("{} whose enabler was not found", result.untraced));
    }
    if !skipped.is_empty() {
        out.push_str("No edit for: ");
        out.push_str(&skipped.join("; "));
        out.push_str(".\n");
    }
    for note in suggest::NOTES {
        out.push_str(note);
        out.push('\n');
    }
    out
}

fn render_row(row: &Row, with_sizes: bool, with_kinds: bool) -> String {
    let Cost {
        seconds: excl,
        bytes: excl_bytes,
        build_script_seconds: excl_script,
        proc_macro_seconds: excl_macro,
    } = row.cost.exclusive;
    let Cost {
        seconds: incl,
        bytes: incl_bytes,
        ..
    } = row.cost.inclusive;
    let kind_cols = if with_kinds {
        format!("{excl_script:>10.2}s  {excl_macro:>9.2}s  ")
    } else {
        String::new()
    };
    let size_cols = if with_sizes {
        format!(
            "{:>10}  {:>10}  ",
            format_bytes(excl_bytes),
            format_bytes(incl_bytes)
        )
    } else {
        String::new()
    };
    let features = if row.features.is_empty() {
        String::new()
    } else {
        format!("  [{}]", row.features.join(","))
    };
    format!(
        "{excl:>8.2}s  {incl:>8.2}s  {kind_cols}{size_cols}{:>6}  {} v{}{features}\n",
        row.cost.exclusive_crates, row.cost.package.name, row.cost.package.version
    )
}

/// The parts of the report that differ between a sized (binary built) and an unsized run.
struct SizeText {
    header: String,
    own: String,
    unclaimed: String,
    caveat: &'static str,
}

fn size_text(breakdown: &Breakdown) -> SizeText {
    if !breakdown.sized {
        return SizeText {
            header: String::new(),
            own: String::new(),
            unclaimed: String::new(),
            caveat: "times are wall-clock sums, so treat them as a guide for where to look (no binary was built, so no sizes)",
        };
    }
    let versions = if breakdown.ambiguous_crates.is_empty() {
        String::new()
    } else {
        format!(
            "; several versions, so not split: {}",
            breakdown.ambiguous_crates.join(", ")
        )
    };
    SizeText {
        header: format!("{:>10}  {:>10}  ", "excl size", "incl size"),
        own: format!(", {}", format_bytes(breakdown.root_cost.bytes)),
        unclaimed: format!(
            "not attributed to any package: {} (std/core/alloc, generics they instantiate, C code{versions})\n",
            format_bytes(breakdown.unattributed_bytes)
        ),
        caveat: "times are wall-clock sums and sizes come from symbol names, so treat them as a guide for where to look",
    }
}

/// Renders one line per direct dependency, the costliest (by exclusive time) first.
///
/// *excl* is what removing the dependency would save; *incl* also counts crates shared
/// with other dependencies.
#[must_use]
pub fn report(breakdown: &Breakdown, top: usize) -> String {
    let SizeText {
        header,
        own,
        unclaimed,
        caveat,
    } = size_text(breakdown);
    let lines: Vec<String> = breakdown
        .costliest(top)
        .into_iter()
        .map(|r| render_row(r, breakdown.sized, breakdown.kinds))
        .collect();
    let (kind_header, own_kinds) = if breakdown.kinds {
        (
            format!("{:>11}  {:>10}  ", "excl script", "excl macro"),
            format!(
                " (build script {:.2}s, proc-macro {:.2}s)",
                breakdown.root_cost.build_script_seconds, breakdown.root_cost.proc_macro_seconds
            ),
        )
    } else {
        (String::new(), String::new())
    };
    format!(
        "{:>9}  {:>9}  {kind_header}{header}{:>6}  dependency of {}\n{}{} itself: {:.2}s{own_kinds}{own}\n{unclaimed}excl = only through that dependency (what removing it would save); incl = also counts crates shared with others\n{caveat}\n",
        "excl time",
        "incl time",
        "crates",
        breakdown.root,
        lines.concat(),
        breakdown.root.name,
        breakdown.root_cost.seconds,
    )
}

/// The per-file table: the `top` largest files, one line for the rest, and the symbols the
/// line tables do not cover, so that the rows add up to the binary's symbol bytes.
fn files_section(files: &FileSizes, top: usize) -> String {
    let (shown, omitted_files, omitted_bytes) = files.split_top(top);
    let mut lines: Vec<String> = shown
        .iter()
        .map(|(path, bytes)| format!("{:>10}  {path}\n", format_bytes(*bytes)))
        .collect();
    if omitted_files > 0 {
        let plural = if omitted_files == 1 { "file" } else { "files" };
        lines.push(format!(
            "{:>10}  ({omitted_files} more {plural})\n",
            format_bytes(omitted_bytes)
        ));
    }
    lines.push(format!(
        "{:>10}  (no line info)\n",
        format_bytes(files.no_line_info)
    ));
    let folded = files
        .depth
        .map(|depth| format!(", folded to {depth} path components"))
        .unwrap_or_default();
    format!(
        "size by source file (largest first{folded}; paths relative to the workspace)\n{}",
        lines.concat()
    )
}

/// The per-section table. Every row is shown (a binary has a few dozen sections at most) so
/// that the rows, the debug sections and `(other)` add up to the file size.
fn sections_section(sections: &SectionSizes) -> String {
    let mut rows: Vec<String> = sections
        .rows
        .iter()
        .map(|(name, bytes)| format!("{:>10}  {name}\n", format_bytes(*bytes)))
        .collect();
    rows.push(format!(
        "{:>10}  (debug info: every debug section together)\n",
        format_bytes(sections.debug)
    ));
    rows.push(format!(
        "{:>10}  (other: headers, padding, anything outside a section; on macOS the symbol tables)\n",
        format_bytes(sections.other)
    ));
    let hints = sections
        .hints()
        .into_iter()
        .map(|hint| format!("hint: {}\n", hint.text()))
        .collect::<Vec<_>>()
        .concat();
    format!(
        "size by section (largest first; same-named sections are summed and the rows add up to the file size, {})\n{}{hints}",
        format_bytes(sections.total),
        rows.concat()
    )
}

/// [`report`] followed by the module and duplicate views that were asked for.
#[must_use]
pub fn report_with(breakdown: &Breakdown, top: usize, detail: &Detail) -> String {
    let mut sections = vec![report(breakdown, top)];
    if let Some(modules) = &detail.modules {
        let rows = modules
            .rows
            .iter()
            .take(top)
            .map(|(module, bytes)| format!("{:>10}  {module}\n", format_bytes(*bytes)))
            .collect::<Vec<_>>()
            .concat();
        sections.push(format!(
            "size by module ({} path segments, largest first; core/alloc/compiler_builtins are listed on their own)\n{rows}",
            modules.depth
        ));
    }
    if let Some(files) = &detail.files {
        sections.push(files_section(files, top));
    }
    if let Some(by_section) = &detail.sections {
        sections.push(sections_section(by_section));
    }
    if let Some(found) = &detail.duplicates {
        let rows = if found.is_empty() {
            "none found\n".to_owned()
        } else {
            found
                .iter()
                .take(top)
                .map(|d| {
                    format!(
                        "{:>10}  {:>5}x  {}\n",
                        format_bytes(d.bytes),
                        d.instances,
                        d.function
                    )
                })
                .collect::<Vec<_>>()
                .concat()
        };
        sections.push(format!(
            "generic functions instantiated more than once (total size over all copies)\n{rows}"
        ));
    }
    sections.join("\n")
}

fn plus_bytes(bytes: i64) -> String {
    if bytes > 0 {
        format!("+{}", format_bytes(bytes.unsigned_abs()))
    } else {
        signed_bytes(bytes)
    }
}

fn plus_seconds(seconds: f64) -> String {
    let text = signed_seconds(seconds);
    if seconds > 0.0 && text != "0.00" {
        format!("+{text}s")
    } else {
        format!("{text}s")
    }
}

fn plus_count(count: i64) -> String {
    if count > 0 {
        format!("+{count}")
    } else {
        count.to_string()
    }
}

fn change_label(change: &DependencyChange) -> String {
    match (&change.base_version, &change.head_version) {
        (Some(base), Some(head)) if base != head => {
            format!("{} {base} -> {head}", change.name)
        }
        (_, Some(version)) | (Some(version), None) => format!("{} v{version}", change.name),
        (None, None) => change.name.clone(),
    }
}

fn violation_text(violation: &Violation) -> String {
    match violation {
        Violation::Size { increase, allowed } => format!(
            "total size grew by {}, more than the allowed {}",
            plus_bytes(*increase),
            format_bytes(*allowed)
        ),
        Violation::Time { increase, allowed } => format!(
            "total time grew by {}, more than the allowed {}",
            plus_seconds(*increase),
            plus_seconds(*allowed)
        ),
    }
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Added => "added",
        Kind::Removed => "removed",
        Kind::Changed => "changed",
    }
}

/// `base -> head (delta)` for the time of a compared total.
fn compared_time(compared: &Compared) -> String {
    format!(
        "{:.2}s -> {:.2}s ({})",
        compared.base.seconds,
        compared.head.seconds,
        plus_seconds(compared.delta.seconds)
    )
}

/// `base -> head (delta)` for the size of a compared total, `-` where a side has no size.
fn compared_size(compared: &Compared) -> String {
    let size = |bytes: Option<u64>| bytes.map_or_else(|| "-".to_owned(), format_bytes);
    format!(
        "{} -> {} ({})",
        size(compared.base.bytes),
        size(compared.head.bytes),
        compared
            .delta
            .bytes
            .map_or_else(|| "-".to_owned(), plus_bytes)
    )
}

/// Renders the `diff` of two reports; `verdict` is present with `--fail-on-increase`.
#[must_use]
pub fn diff(diff: &Diff, verdict: Option<&Verdict>, top: usize) -> String {
    let sized = diff.sizes_comparable;
    let summary = |label: &str, compared: &Compared| {
        let size = if sized {
            format!("  size {}", compared_size(compared))
        } else {
            String::new()
        };
        format!("{label:<8} time {}{size}", compared_time(compared))
    };
    let mut lines = vec![
        format!("{} -> {}", diff.base_package, diff.head_package),
        summary("total", &diff.total),
        summary("package", &diff.own),
    ];
    if let Some(bytes) = diff.unattributed_bytes {
        lines.push(format!(
            "not attributed to a package: {}",
            plus_bytes(bytes)
        ));
    }
    if !sized {
        lines.push("sizes are not compared: one of the reports has no binary to size".to_owned());
    }
    lines.push(String::new());
    if diff.changes.is_empty() {
        lines.push("no dependency changed".to_owned());
    } else {
        lines.push("dependencies (exclusive cost, largest time change first)".to_owned());
        for change in diff.changes.iter().take(top) {
            let kind = kind_label(change.kind);
            let size = if sized {
                change.exclusive.bytes.map_or_else(String::new, plus_bytes)
            } else {
                String::new()
            };
            lines.push(format!(
                "{kind:<7} {:>9} {size:>11} {:>4} crates  {}",
                plus_seconds(change.exclusive.seconds),
                plus_count(change.crates),
                change_label(change)
            ));
        }
        let hidden = diff.changes.len().saturating_sub(top);
        if hidden > 0 {
            lines.push(format!("({hidden} more changed dependencies)"));
        }
    }
    if diff.unchanged > 0 {
        lines.push(format!("{} dependencies unchanged", diff.unchanged));
    }
    if let Some(verdict) = verdict {
        lines.push(String::new());
        if verdict.passed() {
            lines
                .push("gate passed: the total did not grow beyond the allowed increase".to_owned());
        } else {
            lines.extend(
                verdict
                    .violations
                    .iter()
                    .map(|v| format!("gate FAILED: {}", violation_text(v))),
            );
        }
    }
    lines.push(String::new());
    lines.push(
        "Times are wall-clock sums that overlap in parallel builds: a rough guide, not a benchmark."
            .to_owned(),
    );
    format!("{}\n", lines.join("\n"))
}

/// Renders the builds `tune --plan` would run.
#[must_use]
pub fn tune_plan(plan: &crate::tune::Plan) -> String {
    let lines: Vec<String> = plan
        .builds
        .iter()
        .enumerate()
        .map(|(i, build)| {
            let what = build
                .setting
                .as_ref()
                .map_or_else(|| "baseline".to_owned(), |s| format!("with `{s}`"));
            format!(
                "{:>3}. {what}\n       {}\n",
                i.saturating_add(1),
                build.command
            )
        })
        .collect();
    format!(
        "{} builds of the `{}` profile, one after the other (nothing was built):\n{}",
        plan.builds.len(),
        plan.profile,
        lines.concat()
    )
}

/// A table whose first `left_columns` columns are left-aligned and the rest right-aligned.
/// A `build failed (...)` cell runs on past its column instead of widening it.
fn build_table<const N: usize>(
    header: [&str; N],
    cells: &[[String; N]],
    left_columns: usize,
) -> String {
    let widths: Vec<usize> = (0..N)
        .map(|column| {
            cells
                .iter()
                .filter_map(|row| row.get(column))
                .filter(|cell| !cell.starts_with("build failed"))
                .map(|cell| cell.chars().count())
                .chain(header.get(column).map(|h| h.chars().count()))
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |columns: &[&str]| {
        let padded: Vec<String> = columns
            .iter()
            .zip(&widths)
            .enumerate()
            .map(|(i, (cell, w))| {
                if i < left_columns {
                    format!("{cell:<w$}")
                } else {
                    format!("{cell:>w$}")
                }
            })
            .collect();
        format!("{}\n", padded.join("  ").trim_end())
    };
    let mut out = line(&header);
    for row in cells {
        let columns: Vec<&str> = row.iter().map(String::as_str).collect();
        out.push_str(&line(&columns));
    }
    out
}

/// Renders what each profile setting changed against the baseline build.
#[must_use]
pub fn tune(result: &crate::tune::Tuning) -> String {
    let header = ["setting", "size change", "time change"];
    let cells: Vec<[String; 3]> = result
        .rows
        .iter()
        .map(|row| match &row.outcome {
            crate::tune::Outcome::Built(delta) => [
                row.setting.clone(),
                delta.bytes.map_or_else(|| "-".to_owned(), signed_bytes),
                format!("{}s", signed_seconds(delta.seconds)),
            ],
            crate::tune::Outcome::Failed(error) => [
                row.setting.clone(),
                format!("build failed ({error})"),
                String::new(),
            ],
        })
        .collect();
    let mut out = build_table(header, &cells, 1);
    let baseline_size = result
        .baseline
        .bytes
        .map_or_else(String::new, |b| format!(", binary {}", format_bytes(b)));
    let summary = format!(
        "Each row sets one key of the `{}` profile on top of your Cargo.toml and rebuilds from scratch; changes are against the baseline build ({}s{baseline_size}).\n",
        result.profile,
        signed_seconds(result.baseline.seconds),
    );
    out.push_str(&summary);
    out.push_str("A row that sets what your profile already has changes nothing: the effective value is not known, so such rows read as noise.\n");
    out.push_str("Sizes are the executable's bytes; times are wall-clock from a single measurement: treat them as a rough guide.\n");
    out
}

/// Renders `tune` for every member of the workspace.
#[must_use]
pub fn tune_workspace(workspace: &Workspace<crate::tune::Tuning>) -> String {
    per_member(workspace, tune)
}

/// Renders the builds `tune --plan --workspace` would run, member by member.
#[must_use]
pub fn tune_plan_workspace(workspace: &Workspace<crate::tune::Plan>) -> String {
    let (builds, members) =
        workspace
            .members
            .iter()
            .fold((0_usize, 0_usize), |(builds, members), m| match &m.status {
                Status::Done(plan) => (
                    builds.saturating_add(plan.builds.len()),
                    members.saturating_add(1),
                ),
                Status::Skipped(_) => (builds, members),
            });
    format!(
        "{}\n{builds} builds across {members} members (nothing was built).\n",
        per_member(workspace, tune_plan)
    )
}

fn markdown_dependencies(lines: &mut Vec<String>, diff: &Diff, top: usize) {
    let sized = diff.sizes_comparable;
    if diff.changes.is_empty() {
        lines.push("No dependency changed.".to_owned());
    } else {
        lines.push(
            if sized {
                "| change | dependency | time | size | crates |\n|---|---|---:|---:|---:|"
            } else {
                "| change | dependency | time | crates |\n|---|---|---:|---:|"
            }
            .to_owned(),
        );
        for change in diff.changes.iter().take(top) {
            let kind = kind_label(change.kind);
            let time = plus_seconds(change.exclusive.seconds);
            let crates = plus_count(change.crates);
            let label = change_label(change);
            lines.push(if sized {
                let bytes = change
                    .exclusive
                    .bytes
                    .map_or_else(|| "-".to_owned(), plus_bytes);
                format!("| {kind} | {label} | {time} | {bytes} | {crates} |")
            } else {
                format!("| {kind} | {label} | {time} | {crates} |")
            });
        }
        let hidden = diff.changes.len().saturating_sub(top);
        if hidden > 0 {
            lines.push(String::new());
            lines.push(format!("({hidden} more changed dependencies)"));
        }
    }
    if diff.unchanged > 0 {
        lines.push(String::new());
        lines.push(format!("{} dependencies unchanged.", diff.unchanged));
    }
}

fn markdown_gate(lines: &mut Vec<String>, verdict: &Verdict) {
    lines.push(String::new());
    if verdict.passed() {
        lines.push(
            ":white_check_mark: **gate passed**: the total did not grow beyond the allowed increase"
                .to_owned(),
        );
    } else {
        lines.push(":x: **gate failed**".to_owned());
        lines.extend(
            verdict
                .violations
                .iter()
                .map(|v| format!("- {}", violation_text(v))),
        );
    }
}

/// Renders the `diff` as GitHub-flavoured Markdown for a pull request comment.
#[must_use]
pub fn diff_markdown(diff: &Diff, verdict: Option<&Verdict>, top: usize) -> String {
    let sized = diff.sizes_comparable;
    let mut lines = vec![
        format!(
            "### cargo-bonsai diff: {} -> {}",
            diff.base_package, diff.head_package
        ),
        String::new(),
        if sized {
            "| | time | size |\n|---|---:|---:|"
        } else {
            "| | time |\n|---|---:|"
        }
        .to_owned(),
    ];
    for (label, compared) in [("total", &diff.total), ("package", &diff.own)] {
        let time = compared_time(compared);
        lines.push(if sized {
            format!("| {label} | {time} | {} |", compared_size(compared))
        } else {
            format!("| {label} | {time} |")
        });
    }
    if let Some(bytes) = diff.unattributed_bytes {
        lines.push(String::new());
        lines.push(format!(
            "Not attributed to a package: {}",
            plus_bytes(bytes)
        ));
    }
    if !sized {
        lines.push(String::new());
        lines.push("Sizes are not compared: one of the reports has no binary to size.".to_owned());
    }
    lines.push(String::new());
    markdown_dependencies(&mut lines, diff, top);
    if let Some(verdict) = verdict {
        markdown_gate(&mut lines, verdict);
    }
    lines.push(String::new());
    lines.push(
        "_Times are wall-clock sums that overlap in parallel builds: a rough guide, not a benchmark._"
            .to_owned(),
    );
    format!("{}\n", lines.join("\n"))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_support::{self, timings_of};

    fn kind_sample() -> Timings {
        timings_of(
            r#"
        {"i":0,"name":"bs","version":"1.0.0","mode":"run-custom-build","target":" build-script (run)","features":[],"start":0.0,"duration":1.0,"unblocked_units":[1],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"derive","version":"1.0.0","mode":"todo","target":"","features":[],"start":1.0,"duration":2.0,"unblocked_units":[2],"unblocked_rmeta_units":[],"sections":null},
        {"i":2,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":3.0,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        )
    }

    fn kind_flags() -> crate::kinds::ProcMacroFlags {
        [("derive", true), ("app", false)]
            .into_iter()
            .map(|(n, p)| ((n.to_owned(), "1.0.0".to_owned()), p))
            .collect()
    }

    #[test]
    fn time_by_kind_is_pinned() {
        let timings = kind_sample();
        let split = kinds::by_kind(&timings, &kind_flags(), 5);

        assert_eq!(
            time_by_kind(&split),
            "\
kind                   units    seconds   share
compile                    1      1.00s   25.0%
build script compile       0      0.00s    0.0%
build script run           1      1.00s   25.0%
proc-macro                 1      2.00s   50.0%
total                      3      4.00s

slowest build scripts:
    1.00s  bs v1.0.0 @ build-script (run)

slowest proc-macros:
    2.00s  derive v1.0.0

critical path (4.00s of unit time; share of that):
compile                    1      1.00s   25.0%
build script compile       0      0.00s    0.0%
build script run           1      1.00s   25.0%
proc-macro                 1      2.00s   50.0%
build scripts and proc-macros on the critical path:
    1.00s  bs v1.0.0 @ build-script (run)
    2.00s  derive v1.0.0

build took 4.00s; unit times are wall-clock sums and overlap, so they exceed it
"
        );
    }

    #[test]
    fn time_by_kind_lists_packages_built_more_than_once_only_when_there_are_some() {
        let timings = timings_of(
            r#"
        {"i":0,"name":"p2","version":"1.0.0","mode":"todo","target":"","features":["proc-macro"],"start":0.0,"duration":0.5,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"p2","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":0.25,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        );
        let flags = [(("p2".to_owned(), "1.0.0".to_owned()), false)]
            .into_iter()
            .collect();

        let with = time_by_kind(&kinds::by_kind(&timings, &flags, 5));
        let without = time_by_kind(&kinds::by_kind(&kind_sample(), &kind_flags(), 5));

        assert!(
            with.contains("    0.75s  p2 v1.0.0  built 2 times, 0.25s of it repeated\n"),
            "{with}"
        );
        assert!(!without.contains("built more than once"), "{without}");
    }

    fn host_sample() -> (
        Timings,
        crate::kinds::ProcMacroFlags,
        crate::kinds::HostSides,
    ) {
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
        (timings, flags, sides)
    }

    #[test]
    fn time_by_kind_with_host_sides_adds_a_row_and_lists_shared_libraries() {
        let (timings, flags, sides) = host_sample();

        let with = time_by_kind(&kinds::by_kind_with_sides(&timings, &flags, &sides, 5));
        let without = time_by_kind(&kinds::by_kind(&timings, &flags, 5));

        assert!(
            with.contains("host dependency            1      2.00s   66.7%\n"),
            "{with}"
        );
        assert!(
            with.contains("compile                    1      1.00s   33.3%\n"),
            "{with}"
        );
        assert!(
            with.contains("(needed by proc-macros / build scripts and by normal code; counted as compile, not split):\n    1.00s  both v1.0.0\n"),
            "{with}"
        );
        assert!(!without.contains("host dependency"), "{without}");
        assert!(!without.contains("shared with the host side"), "{without}");
    }

    #[test]
    fn plain_time_output_has_no_kind_table() {
        let out = time(&kind_sample(), 5);

        assert!(!out.contains("proc-macro"), "{out}");
        assert!(!out.contains("share"), "{out}");
    }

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

    #[test]
    fn a_workspace_listing_groups_members_under_headings_and_says_why_one_was_skipped() {
        use crate::workspace::Member;
        let workspace = Workspace {
            members: vec![
                Member {
                    package: "app".to_owned(),
                    status: Status::Done(sample_unused()),
                },
                Member {
                    package: "empty".to_owned(),
                    status: Status::Skipped("no enabled feature to remove".to_owned()),
                },
            ],
        };

        let out = unused_workspace(&workspace);

        assert!(out.starts_with("== app ==\n"), "{out}");
        assert!(out.contains(&unused(&sample_unused())));
        assert!(
            out.ends_with("== empty ==\nskipped: no enabled feature to remove\n"),
            "{out}"
        );
    }

    #[test]
    fn a_workspace_plan_totals_the_builds_of_the_members_that_run() {
        use crate::ablate::PlannedBuild;
        use crate::workspace::Member;
        let build = |feature: Option<&str>| PlannedBuild {
            feature: feature.map(str::to_owned),
            also_removed: Vec::new(),
            command: "cargo build".to_owned(),
            dependency: false,
        };
        let workspace = Workspace {
            members: vec![
                Member {
                    package: "a".to_owned(),
                    status: Status::Done(Plan {
                        package: "a".to_owned(),
                        builds: vec![build(None), build(Some("x"))],
                        in_copy: false,
                    }),
                },
                Member {
                    package: "b".to_owned(),
                    status: Status::Skipped("none".to_owned()),
                },
                Member {
                    package: "c".to_owned(),
                    status: Status::Done(Plan {
                        package: "c".to_owned(),
                        builds: vec![build(None)],
                        in_copy: false,
                    }),
                },
            ],
        };

        let out = ablate_plan_workspace(&workspace);

        assert!(
            out.ends_with("3 builds across 2 members (nothing was built).\n"),
            "{out}"
        );
    }

    fn tune_plan_of(builds: usize) -> crate::tune::Plan {
        crate::tune::Plan {
            profile: "release".to_owned(),
            builds: (0..builds)
                .map(|_| crate::tune::PlannedBuild {
                    setting: None,
                    command: "cargo build".to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn a_tune_workspace_plan_totals_the_builds_of_the_members_that_run() {
        use crate::workspace::Member;
        let workspace = Workspace {
            members: vec![
                Member {
                    package: "a".to_owned(),
                    status: Status::Done(tune_plan_of(9)),
                },
                Member {
                    package: "lib".to_owned(),
                    status: Status::Skipped("builds no binary".to_owned()),
                },
                Member {
                    package: "c".to_owned(),
                    status: Status::Done(tune_plan_of(9)),
                },
            ],
        };

        let out = tune_plan_workspace(&workspace);

        assert!(out.starts_with("== a ==\n"), "{out}");
        assert!(
            out.contains("== lib ==\nskipped: builds no binary\n"),
            "{out}"
        );
        assert!(
            out.ends_with("18 builds across 2 members (nothing was built).\n"),
            "{out}"
        );
    }

    #[test]
    fn suggestions_name_what_keeps_a_feature_on_in_the_workspace() {
        let mut result = sample_suggestions();
        result.kept_on = vec![crate::unification::KeptOn {
            feature: "tls".to_owned(),
            by: vec!["consumer feature \"fast\"".to_owned()],
        }];

        let out = suggest(&result);

        assert!(
            out.contains("other workspace members")
                && out.contains("  tls: consumer feature \"fast\"\n"),
            "{out}"
        );
    }

    fn kept() -> Vec<KeptOn> {
        vec![KeptOn {
            feature: "tls".to_owned(),
            by: vec!["consumer feature \"fast\"".to_owned()],
        }]
    }

    #[test]
    fn unused_says_that_another_member_keeps_a_feature_on() {
        let mut result = sample_unused();
        assert!(!unused(&result).contains("other workspace members"));
        result.kept_on = kept();

        let out = unused(&result);

        assert!(out.contains("  tls: consumer feature \"fast\"\n"), "{out}");
        assert!(
            out.contains("numbers above are for this package alone"),
            "{out}"
        );
    }

    #[test]
    fn ablate_says_that_another_member_keeps_a_feature_on() {
        let result = Ablation {
            package: "app".to_owned(),
            baseline_bytes: None,
            rows: Vec::new(),
            kept_on: kept(),
        };

        let out = ablate(&result);

        assert!(out.contains("  tls: consumer feature \"fast\"\n"), "{out}");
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

    #[test]
    fn lists_the_slowest_first_with_features_and_critical_path_marks() {
        let timings = timings_of(
            r#"{"i":0,"name":"fast","version":"1.0.0","mode":"todo","features":[],"start":0.0,"duration":0.5,"unblocked_units":[1]},
               {"i":1,"name":"slow","version":"2.0.0","mode":"todo","features":["rt","net"],"start":0.5,"duration":3.0,"unblocked_units":[]},
               {"i":2,"name":"gen","version":"0.1.0","mode":"run-custom-build","target":" build-script (run)","features":[],"start":0.0,"duration":0.1,"unblocked_units":[]}"#,
        );

        let text = time(&timings, 2);

        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.first().copied(),
            Some("*   3.00s  slow v2.0.0  [rt,net]")
        );
        assert_eq!(lines.get(1).copied(), Some("*   0.50s  fast v1.0.0"));
        assert!(!text.contains("gen v0.1.0"));
        assert!(text.contains("build took 3.50s"));
    }

    const SECTIONED: &str = r#"{"i":0,"name":"solo","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":2.0,"unblocked_units":[],"sections":[["frontend",{"start":0.0,"end":1.5}],["codegen",{"start":1.5,"end":2.0}]]},
               {"i":1,"name":"libc","version":"0.2.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"unblocked_units":[],"sections":null}"#;

    #[test]
    fn sections_are_listed_under_their_unit_only_when_asked() {
        let timings = timings_of(SECTIONED);

        let with = time_with_sections(&timings, 10);

        assert!(
            with.contains("*   2.00s  solo v1.0.0\n        frontend 1.50s  codegen 0.50s\n"),
            "{with}"
        );
        assert!(
            with.contains("    1.00s  libc v0.2.0\n\nbuild took"),
            "{with}"
        );
        assert!(!time(&timings, 10).contains("frontend"));
    }

    #[test]
    fn units_of_the_same_crate_are_told_apart_by_their_target() {
        let timings = timings_of(
            r#"{"i":0,"name":"libc","version":"0.2.1","mode":"todo","target":" build-script","features":[],"start":0.0,"duration":0.3,"unblocked_units":[1]},
               {"i":1,"name":"libc","version":"0.2.1","mode":"run-custom-build","target":" build-script (run)","features":[],"start":0.3,"duration":0.2,"unblocked_units":[2]},
               {"i":2,"name":"libc","version":"0.2.1","mode":"todo","target":"","features":["std"],"start":0.5,"duration":0.1,"unblocked_units":[]},
               {"i":3,"name":"app","version":"0.1.0","mode":"todo","target":" app \"bin\"","features":[],"start":0.6,"duration":0.05,"unblocked_units":[]}"#,
        );

        let text = time(&timings, 10);

        assert!(text.contains("libc v0.2.1 @ build-script\n"), "{text}");
        assert!(
            text.contains("libc v0.2.1 @ build-script (run)\n"),
            "{text}"
        );
        assert!(text.contains("libc v0.2.1  [std]\n"), "{text}");
        assert!(text.contains("app v0.1.0 @ app \"bin\"\n"), "{text}");
    }

    #[test]
    fn the_critical_path_is_listed_in_order_even_beyond_the_top_n() {
        let timings = timings_of(
            r#"{"i":0,"name":"first","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":0.1,"unblocked_units":[1]},
               {"i":1,"name":"second","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.1,"duration":0.1,"unblocked_units":[2]},
               {"i":2,"name":"third","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.2,"duration":5.0,"unblocked_units":[]}"#,
        );

        let text = time(&timings, 1);

        assert!(
            text.contains("critical path: first v1.0.0 -> second v1.0.0 -> third v1.0.0"),
            "{text}"
        );
    }

    fn chain(symbols: &[&str], reason: Option<&str>) -> why_live::Chain {
        why_live::Chain {
            symbols: symbols.iter().map(|s| (*s).to_owned()).collect(),
            reason: reason.map(str::to_owned),
        }
    }

    #[test]
    fn why_chain_shows_demangled_names_crates_and_the_root_reason() {
        let chains = [chain(
            &[
                "__RNvNtCslElat0oqjV8_3std5alloc8rust_oom",
                "l_anon.d6ff487609d11c32c0000927ad67527f.423",
                "_main",
            ],
            Some("initial-undef"),
        )];

        assert_eq!(
            why(&chains),
            "std::alloc::rust_oom  [std]\n  <- l_anon.d6ff487609d11c32c0000927ad67527f.423\n  <- _main\nroot: initial-undef\n"
        );
    }

    #[test]
    fn already_demangled_symbols_from_lld_get_their_crate() {
        let chains = [chain(
            &[
                "std::alloc::rust_oom",
                ".data.rel.ro..Lanon.1.2",
                "rust_eh_personality",
            ],
            None,
        )];

        assert_eq!(
            why(&chains),
            "std::alloc::rust_oom  [std]\n  <- .data.rel.ro..Lanon.1.2\n  <- rust_eh_personality\n"
        );
    }

    #[test]
    fn why_shows_the_shortest_path_and_counts_the_rest() {
        let chains = [
            chain(&["t", "a", "b", "_main"], None),
            chain(&["t", "_main"], None),
            chain(&["t", "c", "_main"], None),
        ];

        assert_eq!(
            why(&chains),
            "t\n  <- _main\n(2 other reference paths not shown)\n"
        );
    }

    #[test]
    fn breakdown_lists_costliest_dependency_first_with_sizes() {
        use crate::breakdown::breakdown;
        use crate::dep_graph::parse;
        use std::collections::BTreeMap;

        let graph = parse("0app v1.0.0\n1small v1.0.0\n1big v2.0.0\n2leaf v1.0.0\n").unwrap();
        let timings = timings_of(
            r#"{"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null},
               {"i":1,"name":"small","version":"1.0.0","mode":"todo","target":"","features":["x"],"start":0.0,"duration":0.5,"sections":null},
               {"i":2,"name":"big","version":"2.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":2.0,"sections":null},
               {"i":3,"name":"leaf","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null}"#,
        );
        let sizes = BTreeMap::from([("big".to_owned(), 2048), ("leaf".to_owned(), 1024)]);
        let result = breakdown(&graph, &timings, Some(&sizes)).unwrap();

        let text = report(&result, 10);

        let lines: Vec<&str> = text.lines().collect();
        let (header, big, small) = (
            lines.first().unwrap(),
            lines.get(1).unwrap(),
            lines.get(2).unwrap(),
        );
        assert!(header.contains("dependency of app v1.0.0"), "{text}");
        assert!(big.contains("big v2.0.0"), "{text}");
        assert!(big.contains("3.0 KiB"), "{text}");
        assert!(big.contains("3.00s"), "{text}");
        assert!(small.contains("small v1.0.0  [x]"), "{text}");
        assert!(text.contains("app itself: 1.00s"), "{text}");
        assert!(
            text.contains("not attributed to any package: 0 B"),
            "{text}"
        );
    }

    #[test]
    fn breakdown_without_a_binary_has_no_size_columns() {
        use crate::breakdown::breakdown;
        use crate::dep_graph::parse;

        let graph = parse("0app v1.0.0\n1dep v1.0.0\n").unwrap();
        let result = breakdown(&graph, &timings_of(""), None).unwrap();

        let text = report(&result, 10);

        assert!(!text.contains("excl size"), "{text}");
        assert!(!text.contains("-0.00"), "{text}");
        assert!(!text.contains("\n\n"), "{text}");
    }

    #[test]
    fn render_timings_text_is_pinned() {
        let timings = timings_of(
            r#"{"i":0,"name":"fast","version":"1.0.0","mode":"todo","features":[],"start":0.0,"duration":0.5,"unblocked_units":[1]},
               {"i":1,"name":"slow","version":"2.0.0","mode":"todo","features":["rt","net"],"start":0.5,"duration":3.0,"unblocked_units":[]},
               {"i":2,"name":"gen","version":"0.1.0","mode":"run-custom-build","target":" build-script (run)","features":[],"start":0.0,"duration":0.1,"unblocked_units":[]}"#,
        );

        assert_eq!(
            time(&timings, 10),
            "*   3.00s  slow v2.0.0  [rt,net]\n*   0.50s  fast v1.0.0\n    0.10s  gen v0.1.0 @ build-script (run)\n\nbuild took 3.50s; durations are wall-clock and overlap; * = on the critical path\ncritical path: fast v1.0.0 -> slow v2.0.0\n"
        );
    }

    #[test]
    fn render_breakdown_sized_text_is_pinned() {
        use crate::breakdown::breakdown;
        use crate::dep_graph::parse;
        use std::collections::BTreeMap;

        let graph = parse("0app v1.0.0\n1small v1.0.0\n1big v2.0.0\n2leaf v1.0.0\n").unwrap();
        let timings = timings_of(
            r#"{"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null},
               {"i":1,"name":"small","version":"1.0.0","mode":"todo","target":"","features":["x"],"start":0.0,"duration":0.5,"sections":null},
               {"i":2,"name":"big","version":"2.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":2.0,"sections":null},
               {"i":3,"name":"leaf","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null}"#,
        );
        let sizes = BTreeMap::from([("big".to_owned(), 2048), ("leaf".to_owned(), 1024)]);
        let result = breakdown(&graph, &timings, Some(&sizes)).unwrap();

        assert_eq!(
            report(&result, 10),
            "excl time  incl time   excl size   incl size  crates  dependency of app v1.0.0\n    3.00s      3.00s     3.0 KiB     3.0 KiB       2  big v2.0.0\n    0.50s      0.50s         0 B         0 B       1  small v1.0.0  [x]\napp itself: 1.00s, 0 B\nnot attributed to any package: 0 B (std/core/alloc, generics they instantiate, C code)\nexcl = only through that dependency (what removing it would save); incl = also counts crates shared with others\ntimes are wall-clock sums and sizes come from symbol names, so treat them as a guide for where to look\n"
        );
    }

    #[test]
    fn render_breakdown_unsized_text_is_pinned() {
        use crate::breakdown::breakdown;
        use crate::dep_graph::parse;

        let graph = parse("0app v1.0.0\n1small v1.0.0\n1big v2.0.0\n2leaf v1.0.0\n").unwrap();
        let timings = timings_of(
            r#"{"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null},
               {"i":1,"name":"small","version":"1.0.0","mode":"todo","target":"","features":["x"],"start":0.0,"duration":0.5,"sections":null},
               {"i":2,"name":"big","version":"2.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":2.0,"sections":null},
               {"i":3,"name":"leaf","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null}"#,
        );
        let result = breakdown(&graph, &timings, None).unwrap();

        assert_eq!(
            report(&result, 10),
            "excl time  incl time  crates  dependency of app v1.0.0\n    3.00s      3.00s       2  big v2.0.0\n    0.50s      0.50s       1  small v1.0.0  [x]\napp itself: 1.00s\nexcl = only through that dependency (what removing it would save); incl = also counts crates shared with others\ntimes are wall-clock sums, so treat them as a guide for where to look (no binary was built, so no sizes)\n"
        );
    }

    fn section_detail(rows: &[(&str, u64)], debug: u64, other: u64) -> Detail {
        use crate::symbols::SectionSizes;

        let total = rows.iter().map(|(_, b)| *b).chain([debug, other]).sum();
        Detail {
            sections: Some(SectionSizes {
                rows: rows.iter().map(|(n, b)| ((*n).to_owned(), *b)).collect(),
                debug,
                other,
                total,
            }),
            ..Detail::default()
        }
    }

    fn report_of_nothing() -> Breakdown {
        use crate::breakdown::breakdown;
        use crate::dep_graph::parse;
        use std::collections::BTreeMap;

        let graph = parse("0app v1.0.0\n").unwrap();
        let timings = timings_of(
            r#"{"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null}"#,
        );
        breakdown(&graph, &timings, Some(&BTreeMap::new())).unwrap()
    }

    #[test]
    fn sections_are_listed_with_debug_and_other_so_they_add_up_to_the_file() {
        let detail = section_detail(&[(".text", 8192), (".rodata", 2048)], 1024, 512);

        let text = report_with(&report_of_nothing(), 20, &detail);

        assert!(text.contains(
            "size by section (largest first; same-named sections are summed and the rows add up to the file size, 11.5 KiB)\n   8.0 KiB  .text\n   2.0 KiB  .rodata\n   1.0 KiB  (debug info: every debug section together)\n     512 B  (other: headers, padding, anything outside a section; on macOS the symbol tables)\n"
        ), "{text}");
        assert!(!text.contains("hint:"), "{text}");
    }

    #[test]
    fn large_unwind_tables_and_debug_info_are_followed_by_hedged_hints() {
        let detail = section_detail(&[(".text", 600), (".eh_frame", 200)], 200, 0);

        let text = report_with(&report_of_nothing(), 20, &detail);

        assert!(text.contains("hint: Unwind tables"), "{text}");
        assert!(text.contains("hint: Debug info"), "{text}");
        assert!(text.contains(" may "), "{text}");
    }

    #[test]
    fn report_text_is_unchanged_without_sections() {
        let result = report_of_nothing();

        assert_eq!(
            report_with(&result, 5, &Detail::default()),
            report(&result, 5)
        );
    }

    #[test]
    fn small_sizes_are_in_bytes_and_large_ones_scale() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(3 * 1024 * 1024 + 512 * 1024), "3.5 MiB");
    }

    #[test]
    fn report_with_appends_module_and_duplicate_sections_after_the_unchanged_report() {
        use crate::breakdown::breakdown;
        use crate::dep_graph::parse;
        use crate::detail::ModuleSizes;
        use crate::symbols::Duplicate;
        use std::collections::BTreeMap;

        let graph = parse("0app v1.0.0\n").unwrap();
        let timings = timings_of(
            r#"{"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null}"#,
        );
        let result = breakdown(&graph, &timings, Some(&BTreeMap::new())).unwrap();
        let detail = Detail {
            modules: Some(ModuleSizes {
                depth: 2,
                rows: vec![
                    ("core::fmt".to_owned(), 2048),
                    ("app::run".to_owned(), 1024),
                ],
            }),
            duplicates: Some(vec![Duplicate {
                function: "core::ptr::drop_glue".to_owned(),
                instances: 3,
                bytes: 4096,
            }]),
            files: None,
            sections: None,
        };

        let plain = report(&result, 1);
        let text = report_with(&result, 1, &detail);

        assert_eq!(report_with(&result, 1, &Detail::default()), plain);
        assert!(text.starts_with(&plain), "{text}");
        assert!(text.contains("   2.0 KiB  core::fmt\n"), "{text}");
        assert!(!text.contains("app::run"), "top applies: {text}");
        assert!(
            text.contains("   4.0 KiB      3x  core::ptr::drop_glue\n"),
            "{text}"
        );
    }

    fn files_detail(depth: Option<usize>) -> Detail {
        Detail {
            files: Some(crate::lines::FileSizes {
                depth,
                rows: vec![
                    ("src/big.rs".to_owned(), 3000),
                    ("src/small.rs".to_owned(), 200),
                    ("library/core/src/fmt/mod.rs".to_owned(), 100),
                ],
                no_line_info: 2048,
            }),
            ..Detail::default()
        }
    }

    fn app_report() -> crate::breakdown::Breakdown {
        use crate::breakdown::breakdown;
        use crate::dep_graph::parse;
        use std::collections::BTreeMap;

        let graph = parse("0app v1.0.0\n").unwrap();
        let timings = timings_of(
            r#"{"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"sections":null}"#,
        );
        breakdown(&graph, &timings, Some(&BTreeMap::new())).unwrap()
    }

    #[test]
    fn a_workspace_report_puts_each_members_unchanged_report_under_its_heading() {
        use crate::workspace::Member;
        let workspace = Workspace {
            members: vec![
                Member {
                    package: "app".to_owned(),
                    status: Status::Done((app_report(), Detail::default())),
                },
                Member {
                    package: "lib".to_owned(),
                    status: Status::Skipped("builds no binary".to_owned()),
                },
            ],
        };

        let out = report_workspace(&workspace, 5);

        assert_eq!(
            out,
            format!(
                "== app ==\n{}\n== lib ==\nskipped: builds no binary\n",
                report(&app_report(), 5)
            )
        );
    }

    #[test]
    fn files_section_follows_the_unchanged_report_and_sums_to_the_whole() {
        let result = app_report();

        let text = report_with(&result, 5, &files_detail(None));

        assert!(text.starts_with(&report(&result, 5)), "{text}");
        assert!(
            text.contains("size by source file (largest first"),
            "{text}"
        );
        assert!(text.contains("   2.9 KiB  src/big.rs\n"), "{text}");
        assert!(text.contains("   2.0 KiB  (no line info)\n"), "{text}");
        assert!(!text.contains("more files"), "{text}");
    }

    #[test]
    fn files_beyond_top_are_summed_into_one_line_so_the_table_still_adds_up() {
        let text = report_with(&app_report(), 1, &files_detail(None));

        assert!(text.contains("src/big.rs"), "{text}");
        assert!(!text.contains("src/small.rs"), "{text}");
        assert!(text.contains("     300 B  (2 more files)\n"), "{text}");
        assert!(text.contains("(no line info)"), "{text}");
    }

    #[test]
    fn a_folded_files_table_says_how_deep_it_goes() {
        let text = report_with(&app_report(), 5, &files_detail(Some(2)));

        assert!(text.contains("folded to 2 path components"), "{text}");
    }

    #[test]
    fn diff_lists_changes_and_the_gate_verdict() {
        let diff = crate::test_support::sample_diff();
        let verdict = crate::diff::check(&diff, crate::diff::Gate::default());

        let text = super::diff(&diff, Some(&verdict), 10);

        let expected = "app v1.0.0 -> app v1.0.0
total    time 2.00s -> 2.75s (+0.75s)  size 1.9 KiB -> 4.9 KiB (+3.0 KiB)
package  time 1.00s -> 1.00s (0.00s)  size 1000 B -> 1000 B (0 B)
not attributed to a package: 0 B

dependencies (exclusive cost, largest time change first)
changed    +0.50s    +1.0 KiB    0 crates  a v1.0.0
added      +0.25s    +2.0 KiB   +2 crates  new v0.1.0

gate FAILED: total size grew by +3.0 KiB, more than the allowed 0 B
gate FAILED: total time grew by +0.75s, more than the allowed 0.00s

Times are wall-clock sums that overlap in parallel builds: a rough guide, not a benchmark.
";
        assert_eq!(text, expected);
    }

    #[test]
    fn diff_truncates_to_top_and_omits_the_gate_without_the_flag() {
        let diff = crate::test_support::sample_diff();

        let text = super::diff(&diff, None, 1);

        assert!(text.contains("(1 more changed dependencies)"), "{text}");
        assert!(!text.contains("gate"), "{text}");
    }

    #[test]
    fn diff_markdown_tabulates_the_totals_dependencies_and_the_gate() {
        let diff = crate::test_support::sample_diff();
        let verdict = crate::diff::check(&diff, crate::diff::Gate::default());

        let text = super::diff_markdown(&diff, Some(&verdict), 10);

        let expected = "### cargo-bonsai diff: app v1.0.0 -> app v1.0.0

| | time | size |
|---|---:|---:|
| total | 2.00s -> 2.75s (+0.75s) | 1.9 KiB -> 4.9 KiB (+3.0 KiB) |
| package | 1.00s -> 1.00s (0.00s) | 1000 B -> 1000 B (0 B) |

Not attributed to a package: 0 B

| change | dependency | time | size | crates |
|---|---|---:|---:|---:|
| changed | a v1.0.0 | +0.50s | +1.0 KiB | 0 |
| added | new v0.1.0 | +0.25s | +2.0 KiB | +2 |

:x: **gate failed**
- total size grew by +3.0 KiB, more than the allowed 0 B
- total time grew by +0.75s, more than the allowed 0.00s

_Times are wall-clock sums that overlap in parallel builds: a rough guide, not a benchmark._
";
        assert_eq!(text, expected);
    }

    #[test]
    fn diff_markdown_reports_a_passed_gate_truncation_and_omits_sizes_when_not_compared() {
        let mut diff = crate::test_support::sample_diff();
        diff.sizes_comparable = false;
        for change in &mut diff.changes {
            change.exclusive.bytes = None;
        }
        let verdict = crate::diff::check(&diff, crate::diff::Gate::default());
        let passed = crate::diff::Verdict {
            gate: verdict.gate,
            violations: Vec::new(),
        };

        let text = super::diff_markdown(&diff, Some(&passed), 1);

        assert!(
            text.contains(":white_check_mark: **gate passed**"),
            "{text}"
        );
        assert!(text.contains("1 more changed dependencies"), "{text}");
        assert!(!text.contains("| size |"), "{text}");
        assert!(text.contains("Sizes are not compared"), "{text}");
    }

    #[test]
    fn diff_markdown_without_the_flag_has_no_gate_and_says_when_nothing_changed() {
        let mut diff = crate::test_support::sample_diff();
        diff.changes.clear();
        diff.unchanged = 2;

        let text = super::diff_markdown(&diff, None, 10);

        assert!(!text.contains("gate"), "{text}");
        assert!(text.contains("No dependency changed"), "{text}");
        assert!(text.contains("2 dependencies unchanged"), "{text}");
    }

    fn duplicates_of(tree: &str) -> crate::duplicates::Duplicates {
        crate::duplicates::find(&crate::dep_graph::parse(tree).unwrap())
    }

    #[test]
    fn duplicate_versions_shows_parents_path_and_how_to_unify() {
        let result = duplicates_of(
            "0app v0.1.0\n1a v1.0.0\n2x v1.0.5\n1b v1.0.0\n2x v1.0.9\n1c v1.0.0\n2x v2.0.0\n",
        );

        let out = duplicate_versions(&result, 5);

        assert!(
            out.starts_with(
                "1 crates are built in several versions; unifying them would drop 2 packages.\n"
            ),
            "{out}"
        );
        assert!(out.contains("x: 3 versions\n"), "{out}");
        assert!(out.contains("  x v1.0.5  [not compatible with 2.0.0: its dependents need a newer requirement]\n    pulled in by: a v1.0.0\n    path: app v0.1.0 -> a v1.0.0 -> x v1.0.5\n"), "{out}");
        assert!(
            out.contains("  x v2.0.0  [highest: the others would move to it]\n"),
            "{out}"
        );
        assert!(
            out.ends_with(&format!("{}\n", crate::duplicates::SIZE_NOTE)),
            "{out}"
        );
    }

    #[test]
    fn duplicate_versions_with_kinds_split_each_versions_time_and_without_they_stay_plain() {
        let graph = crate::dep_graph::parse("0app v0.1.0\n1x v1.0.0\n1x v2.0.0\n").unwrap();
        let mut result = crate::duplicates::find(&graph);
        result.add_times(&graph, |_| 1.5);
        let plain = duplicate_versions(&result, 5);
        result.add_kinds(|p| crate::kinds::KindSeconds {
            build_script: if p.version == "1.0.0" { 0.5 } else { 0.0 },
            proc_macro: 0.25,
        });

        let split = duplicate_versions(&result, 5);

        assert!(
            split.contains("    compile time: 1.50s (build script 0.50s, proc-macro 0.25s)"),
            "{split}"
        );
        assert!(!plain.contains("build script"), "{plain}");
    }

    fn kinds_breakdown(with_kinds: bool) -> Breakdown {
        let graph = crate::dep_graph::parse("0app v1.0.0\n1dep v1.0.0\n").unwrap();
        let timings = timings_of(
            r#"
        {"i":0,"name":"app","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":1.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null},
        {"i":1,"name":"dep","version":"1.0.0","mode":"todo","target":"","features":[],"start":0.0,"duration":2.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null},
        {"i":2,"name":"dep","version":"1.0.0","mode":"run-custom-build","target":" build-script (run)","features":[],"start":0.0,"duration":1.5,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}
    "#,
        );
        let flags: crate::kinds::ProcMacroFlags = [("app", false), ("dep", false)]
            .into_iter()
            .map(|(n, p)| ((n.to_owned(), "1.0.0".to_owned()), p))
            .collect();
        crate::breakdown::breakdown_with_kinds(
            &graph,
            &timings,
            None,
            &std::collections::BTreeMap::new(),
            with_kinds.then_some(&flags),
        )
        .unwrap()
    }

    #[test]
    fn report_with_kinds_adds_build_script_and_proc_macro_columns_only_when_asked() {
        let plain = report(&kinds_breakdown(false), 5);
        let split = report(&kinds_breakdown(true), 5);

        assert!(!plain.contains("script"), "{plain}");
        assert!(split.contains("excl script  excl macro"), "{split}");
        assert!(
            split.contains("    3.50s      3.50s        1.50s       0.00s       1  dep v1.0.0\n"),
            "{split}"
        );
        assert!(
            split.contains("app itself: 1.00s (build script 0.00s, proc-macro 0.00s)\n"),
            "{split}"
        );
    }

    #[test]
    fn duplicate_versions_with_time_shows_time_and_savings_and_the_caveat() {
        let graph = crate::dep_graph::parse(
            "0app v0.1.0\n1a v1.0.0\n2x v1.0.0\n3old v1.0.0\n1b v1.0.0\n2x v2.0.0\n",
        )
        .unwrap();
        let mut result = crate::duplicates::find(&graph);
        result.add_times(&graph, |p| match p.name.as_str() {
            "x" if p.version == "1.0.0" => 1.5,
            "old" => 2.0,
            _ => 0.25,
        });

        let out = duplicate_versions(&result, 5);

        assert!(
            out.contains("would drop 1 packages (about 3.50s, 2 packages).\n"),
            "{out}"
        );
        assert!(
            out.contains("x: 2 versions, unifying saves about 3.50s, 2 packages\n"),
            "{out}"
        );
        assert!(
            out.contains("    compile time: 1.50s; dropping it saves about 3.50s, 2 packages\n"),
            "{out}"
        );
        assert!(out.contains("    compile time: 0.25s\n"), "{out}");
        assert!(
            out.ends_with(&format!("{}\n", crate::duplicates::TIME_NOTE)),
            "{out}"
        );
    }

    #[test]
    fn duplicate_versions_without_time_shows_no_times() {
        let out = duplicate_versions(&duplicates_of("0app v0.1.0\n1x v1.0.0\n1x v2.0.0\n"), 5);

        assert!(!out.contains("compile time"), "{out}");
        assert!(!out.contains("wall-clock"), "{out}");
    }

    #[test]
    fn duplicate_versions_gives_the_command_for_a_compatible_pair() {
        let result = duplicates_of("0app v0.1.0\n1x v1.0.5\n1x v1.0.9\n");

        let out = duplicate_versions(&result, 5);

        assert!(
            out.contains("[compatible: cargo update -p x@1.0.5 --precise 1.0.9]"),
            "{out}"
        );
        assert!(out.contains("pulled in by: app v0.1.0"), "{out}");
    }

    #[test]
    fn duplicate_versions_says_when_a_root_is_the_repeated_package() {
        let result = duplicates_of("0x v1.0.0\n0app v0.1.0\n1x v2.0.0\n");

        let out = duplicate_versions(&result, 5);

        assert!(out.contains("pulled in by: (queried package)\n"), "{out}");
    }

    #[test]
    fn duplicate_versions_counts_the_crates_left_out_by_top() {
        let result = duplicates_of("0app v0.1.0\n1a v1.0.0\n1a v2.0.0\n1b v1.0.0\n1b v2.0.0\n");

        let out = duplicate_versions(&result, 1);

        assert!(out.contains("a: 2 versions"), "{out}");
        assert!(!out.contains("b: 2 versions"), "{out}");
        assert!(out.contains("... and 1 more (see --top)"), "{out}");
    }

    #[test]
    fn duplicate_versions_without_repeats_says_so() {
        let result = duplicates_of("0app v0.1.0\n1x v1.0.0\n");

        assert_eq!(
            duplicate_versions(&result, 5),
            "No crate is built in more than one version.\n"
        );
    }

    #[test]
    fn unused_lists_candidates_what_was_skipped_and_the_caveats() {
        let text = unused(&sample_unused());

        let expected = "\
2 removal candidates in app v0.1.0:
feature  removed with  size saved  time saved  crates gone
tls      -                2.0 KiB       1.50s            2
std      default             64 B       0.00s            0
Not listed: 2 needed (the package does not build without them); 1 with no effect on size or crates.
A build that still passes does not prove a feature is unused: `cfg(feature)` can change behaviour and tests can fail, so treat these as candidates.
Times are wall-clock from a single measurement: treat them as a rough guide.
";
        assert_eq!(text, expected);
    }

    #[test]
    fn unused_without_candidates_still_carries_the_caveats() {
        let mut result = sample_unused();
        result.candidates.clear();
        result.required = 0;
        result.no_effect = 0;

        let text = unused(&result);

        assert!(
            text.starts_with("No removal candidates in app v0.1.0.\n"),
            "{text}"
        );
        assert!(!text.contains("Not listed"), "{text}");
        assert!(text.contains("treat these as candidates"), "{text}");
    }

    #[test]
    fn suggest_lists_each_edit_with_its_saving_and_what_was_skipped() {
        let text = suggest(&sample_suggestions());

        let expected = "\
2 edits to try for app v0.1.0 (nothing was changed):
tls: saves 2.0 KiB, 1.50s, 1 crates gone
  [features] remove \"tls\" from `default`: default = [\"std\"]
extra: saves 64 B, 0.00s, 0 crates gone
  stop passing `extra` with --features
  build with --no-default-features (dependents: `default-features = false`)
No edit for: 2 switched on by another package (not fixable in this manifest); 1 whose enabler was not found.
Nothing was changed: these are edits to try. Each saving was measured on its own, so the savings of several edits overlap and do not add up.
Run your tests after an edit: a build that passes does not prove the feature is unused.
";
        assert_eq!(text, expected);
    }

    #[test]
    fn suggest_without_proposals_still_carries_the_caveats() {
        let mut result = sample_suggestions();
        result.proposals.clear();
        result.other_package = 0;
        result.untraced = 0;

        let text = suggest(&result);

        assert!(
            text.starts_with("No edits to suggest for app v0.1.0.\n"),
            "{text}"
        );
        assert!(!text.contains("No edit for"), "{text}");
        assert!(text.contains("Run your tests"), "{text}");
    }

    #[test]
    fn what_if_text_shows_the_saving_the_count_and_both_chains() {
        let timings = test_support::analysis_sample();
        let result = crate::whatif::what_if(&timings, "slow").unwrap();

        let out = time_analysis(&timings, Some(&result), None);

        assert!(
            out.contains("what if `slow` took no time (1 unit set to zero)?"),
            "{out}"
        );
        assert!(out.contains("6.00s -> 4.00s (saves 2.00s)"), "{out}");
        assert!(
            out.contains("before: root v1.0.0 -> slow v1.0.0 -> app v1.0.0"),
            "{out}"
        );
        assert!(
            out.contains("after:  root v1.0.0 -> quick v1.0.0 -> app v1.0.0"),
            "{out}"
        );
        assert!(!out.contains("parallelism"), "{out}");
    }

    #[test]
    fn parallelism_text_shows_the_figures_the_idle_stretches_and_the_verdict() {
        let timings = test_support::analysis_sample();
        let measured = crate::parallelism::measure(&timings, 4, 2).unwrap();

        let out = time_analysis(&timings, None, Some(&measured));

        assert!(
            out.contains("parallelism over 6.00s on 4 threads:"),
            "{out}"
        );
        assert!(
            out.contains("average 1.33 units at once (33% of the threads), peak 2"),
            "{out}"
        );
        assert!(out.contains("1: 4.00s  2: 2.00s"), "{out}");
        assert!(
            out.contains("3.00s - 6.00s  slow v1.0.0, app v1.0.0"),
            "{out}"
        );
        assert!(
            out.contains("verdict: limited by the dependency chain"),
            "{out}"
        );
        assert!(!out.contains("what if"), "{out}");
    }

    #[test]
    fn analysis_text_says_the_numbers_are_estimates() {
        let timings = test_support::analysis_sample();
        let measured = crate::parallelism::measure(&timings, 4, 2).unwrap();

        let out = time_analysis(&timings, None, Some(&measured));

        assert!(out.contains("not a promise"), "{out}");
    }

    #[test]
    fn time_incremental_lists_units_and_the_remainder() {
        let result = crate::incremental::analyze(&test_support::analysis_sample(), 7.0, 4).unwrap();

        let out = time_incremental(&result, "src/main.rs", 2);

        assert!(
            out.starts_with("rebuild after touching src/main.rs: 7.00s\n"),
            "{out}"
        );
        assert!(
            out.contains("recompiled 4 units, 4 were up to date:"),
            "{out}"
        );
        assert!(out.contains("    4.00s  slow v1.0.0\n"), "{out}");
        assert!(out.contains("    2.00s  quick v1.0.0\n"), "{out}");
        assert!(out.contains("  ... and 2 more\n"), "{out}");
        assert!(
            out.contains("longest chain of recompiled units: 6.00s\n"),
            "{out}"
        );
        assert!(out.contains("link and other (estimated): 1.00s\n"), "{out}");
        assert!(out.contains("measured once"), "{out}");
        assert!(!out.contains("lld"), "{out}");
    }

    #[test]
    fn time_incremental_hints_at_the_linker_only_when_a_binary_unit_dominates() {
        let timings = test_support::timings_of(
            r#"{"i":0,"name":"app","version":"0.1.0","mode":"todo","target":"app \"bin\"","features":[],"start":0.0,"duration":3.0,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}"#,
        );
        let result = crate::incremental::analyze(&timings, 3.1, 0).unwrap();

        let out = time_incremental(&result, "src/main.rs", 20);

        assert!(out.contains("lld, mold"), "{out}");
        assert!(out.contains("split-debuginfo"), "{out}");
        assert!(out.contains("Your current settings were not read"), "{out}");
    }
}
