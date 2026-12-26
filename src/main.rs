use std::error::Error;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cargo_bonsai::ablate::{self, AblateOptions};
use cargo_bonsai::breakdown::{self, breakdown_with_kinds};
use cargo_bonsai::cargo_args::BuildSelection;
use cargo_bonsai::cargo_build::{self, TimeOptions};
use cargo_bonsai::cargo_metadata;
use cargo_bonsai::cargo_tree::{self, TreeOptions};
use cargo_bonsai::cargo_why::{self, WhyOptions};
use cargo_bonsai::dep_graph;
use cargo_bonsai::detail::Detail;
use cargo_bonsai::diff::{self, Gate};
use cargo_bonsai::duplicates;
use cargo_bonsai::incremental;
use cargo_bonsai::json;
use cargo_bonsai::kinds::{self, KindSeconds};
use cargo_bonsai::lines;
use cargo_bonsai::parallelism;
use cargo_bonsai::rebuild;
use cargo_bonsai::suggest;
use cargo_bonsai::symbols;
use cargo_bonsai::text;
use cargo_bonsai::timings;
use cargo_bonsai::tree;
use cargo_bonsai::tune::{self, TuneOptions};
use cargo_bonsai::unused;
use cargo_bonsai::whatif;
use cargo_bonsai::why_live;
use cargo_bonsai::workspace::{self, Member, Status, Workspace};
use clap::{Args, Parser, Subcommand, ValueEnum};

/// Invoked as `cargo bonsai ...`; cargo passes `bonsai` as the first argument.
#[derive(Parser)]
#[command(name = "cargo", bin_name = "cargo")]
enum Cargo {
    Bonsai(Bonsai),
}

#[derive(Args)]
#[command(version, about)]
struct Bonsai {
    /// Print the result as JSON instead of text
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Explain why a crate feature is enabled
    Features {
        /// Crate name, or `name@version` when several versions exist
        #[arg(value_name = "CRATE")]
        krate: String,
        feature: String,
        #[command(flatten)]
        tree: TreeOptions,
    },
    /// Show per-crate compile times of a clean build
    Time {
        #[command(flatten)]
        show: TimeShow,
        #[command(flatten)]
        options: TimeOptions,
    },
    /// Show what each direct dependency costs in build time and binary size
    Report {
        /// How many of the costliest dependencies to list
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Binary to size when the selected packages build several
        #[arg(long)]
        bin: Option<String>,
        /// Also break the binary size down by module instead of by crate only
        #[arg(long, value_enum, default_value_t = SizeBy::Crate)]
        by: SizeBy,
        /// With `--by module`, the path segments that make up a module (default 2, e.g.
        /// `core::fmt`); with `--by file`, fold paths deeper than this many components into
        /// their directory (default: list every file)
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=8))]
        depth: Option<u8>,
        /// Also list generic functions instantiated several times, by total size
        #[arg(long)]
        duplicates: bool,
        /// Also show how much of each dependency's time is build scripts and proc-macros
        #[arg(long)]
        kinds: bool,
        /// Report every member of the workspace in turn (one clean build each) instead of one package
        #[arg(long, conflicts_with_all = ["package", "bin"])]
        workspace: bool,
        #[command(flatten)]
        options: TimeOptions,
    },
    /// Measure what each feature costs by rebuilding without it, one feature at a time
    Ablate {
        #[command(flatten)]
        options: AblateOptions,
    },
    /// List features that can be removed: they still build without and save size or crates
    #[command(mut_arg("plan", |arg| arg.hide(true)))]
    Unused {
        #[command(flatten)]
        options: AblateOptions,
    },
    /// Show the Cargo.toml edits that would switch off each unused feature (changes nothing)
    #[command(mut_arg("plan", |arg| arg.hide(true)))]
    Suggest {
        #[command(flatten)]
        options: AblateOptions,
    },
    /// Measure what each profile setting (opt-level, lto, ...) changes by rebuilding with it
    Tune {
        #[command(flatten)]
        options: TuneOptions,
    },
    /// Compare two `report --json` outputs and show what grew or shrank
    Diff {
        /// `report --json` output of the baseline (e.g. from main)
        base: PathBuf,
        /// `report --json` output to compare against it
        head: PathBuf,
        /// How many of the largest dependency changes to list
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Exit with status 1 when the total (the package plus the exclusive cost of its
        /// dependencies) grew by more than the allowed increase
        #[arg(long)]
        fail_on_increase: bool,
        /// With `--fail-on-increase`, bytes the total may grow by before failing
        #[arg(
            long,
            value_name = "BYTES",
            default_value_t = 0,
            requires = "fail_on_increase"
        )]
        max_increase_bytes: u64,
        /// With `--fail-on-increase`, seconds the total may grow by before failing: wall-clock
        /// time is noisy, so 0 fails on jitter
        #[arg(long, value_name = "SECONDS", default_value_t = 0.0, requires = "fail_on_increase", value_parser = non_negative_seconds)]
        max_increase_seconds: f64,
        /// Print a Markdown summary for a pull request comment instead of text; not with
        /// `--json`
        #[arg(long)]
        markdown: bool,
    },
    /// List crates built in several versions and who pulls each in (a build only with --time)
    Versions(VersionsArgs),
    /// Show the reference chain that keeps a symbol in the linked binary
    Why {
        /// Part of the symbol's demangled name, e.g. `serde_json::de::from_str`
        symbol: String,
        #[command(flatten)]
        options: WhyOptions,
    },
}

#[derive(Args)]
#[expect(clippy::struct_excessive_bools, reason = "independent CLI flags")]
struct VersionsArgs {
    /// How many crates to list, the ones with the most versions first
    #[arg(long, default_value_t = 20)]
    top: usize,
    /// Examine every member of the workspace together
    #[arg(long, conflicts_with = "package")]
    workspace: bool,
    /// Also run a clean build and show each version's compile time and what unifying saves
    #[arg(long)]
    time: bool,
    /// With `--time`, build in release mode
    #[arg(long, requires = "time")]
    release: bool,
    /// With `--time`, also split each version's time into build scripts and proc-macros
    #[arg(long, requires = "time")]
    kinds: bool,
    /// With `--time`, number of parallel jobs (cargo's `-j`)
    #[arg(short, long, requires = "time")]
    jobs: Option<u32>,
    #[command(flatten)]
    build: BuildSelection,
}

/// What `time` shows. `--what-if` and `--parallelism` are opt-in analyses that replace the table.
#[derive(Args)]
struct TimeShow {
    /// How many of the slowest crates to list
    #[arg(long, default_value_t = 20)]
    top: usize,
    /// Also split each crate's time into compiler phases (frontend, codegen, ...)
    #[arg(long, conflicts_with = "by")]
    sections: bool,
    /// Group the time by what each unit is (build script / proc-macro / compile)
    #[arg(long, value_enum)]
    by: Option<TimeBy>,
    /// With `--by kind`, count libraries only proc-macros and build scripts need (`syn`) as `host dependency`
    #[arg(long, requires = "by")]
    host_deps: bool,
    /// Instead of the table, show how much shorter the longest dependency chain gets if CRATE (or `name@version`) took no time
    #[arg(long, value_name = "CRATE", conflicts_with_all = ["sections", "by"])]
    what_if: Option<String>,
    /// Instead of the table, show how many units ran at once, how busy the threads were and where the build sat idle
    #[arg(long, conflicts_with_all = ["sections", "by"])]
    parallelism: bool,
    #[command(flatten)]
    rebuild: RebuildFlags,
    /// Which cargo command to take the timings from: `check` shows metadata-only units, `test` adds the test targets
    #[arg(long, value_enum, default_value_t)]
    cmd: cargo_build::BuildCmd,
}

/// `time --incremental` and the flags that only it takes.
#[derive(Args)]
struct RebuildFlags {
    /// Instead of the table, build, touch one source file and build again, and show what the rebuild recompiled and how long it took
    #[arg(long, conflicts_with_all = ["sections", "by", "what_if", "parallelism", "cmd"])]
    incremental: bool,
    /// With `--incremental`, the file to touch (default: the root source of the binary or library)
    #[arg(long, value_name = "PATH", requires = "incremental")]
    file: Option<PathBuf>,
    /// With `--incremental`, the binary to build when the package has several
    #[arg(long, requires = "incremental")]
    bin: Option<String>,
}

/// How `time` groups the units.
#[derive(Clone, Copy, ValueEnum)]
enum TimeBy {
    /// Normal compiles, build scripts (compiled and run) and proc-macros, with their share of
    /// the critical path
    Kind,
}

/// What `report` sizes the binary by.
#[derive(Clone, Copy, ValueEnum)]
enum SizeBy {
    /// One row per direct dependency (the default)
    Crate,
    /// Also list the biggest modules, e.g. `core::fmt`; useful with few or no dependencies
    Module,
    /// List the biggest source files, from DWARF line tables (a rebuild with line info)
    File,
    /// List what the binary file is made of, by section (`.text`, `.eh_frame`, debug info, ...)
    Section,
}

/// What a command produced, before it is rendered as text or JSON.
enum Outcome {
    Features(tree::Chain),
    Time(timings::Timings, usize, bool),
    TimeAnalysis(
        timings::Timings,
        Option<whatif::WhatIf>,
        Option<parallelism::Parallelism>,
    ),
    TimeIncremental(incremental::Incremental, String, usize),
    TimeByKind(
        timings::Timings,
        kinds::ProcMacroFlags,
        kinds::HostSides,
        usize,
    ),
    Report(breakdown::Breakdown, Detail, usize),
    ReportWorkspace(Workspace<(breakdown::Breakdown, Detail)>, usize),
    Why(Vec<why_live::Chain>),
    Ablate(ablate::Ablation),
    AblatePlan(ablate::Plan),
    Unused(unused::Unused),
    Suggest(suggest::Suggestions),
    AblateWorkspace(Workspace<ablate::Ablation>),
    AblatePlanWorkspace(Workspace<ablate::Plan>),
    UnusedWorkspace(Workspace<unused::Unused>),
    SuggestWorkspace(Workspace<suggest::Suggestions>),
    Tune(tune::Tuning),
    TunePlan(tune::Plan),
    TuneWorkspace(Workspace<tune::Tuning>),
    TunePlanWorkspace(Workspace<tune::Plan>),
    Diff(diff::Diff, Option<diff::Verdict>, usize, bool),
    Versions(duplicates::Duplicates, usize),
}

impl Outcome {
    /// True when a gate was asked for and the result broke it.
    fn gate_failed(&self) -> bool {
        matches!(self, Self::Diff(_, Some(verdict), _, _) if !verdict.passed())
    }
}

fn non_negative_seconds(text: &str) -> Result<f64, String> {
    let seconds: f64 = text.parse().map_err(|e| format!("{e}"))?;
    if seconds.is_finite() && seconds >= 0.0 {
        Ok(seconds)
    } else {
        Err("must be a finite number of seconds, 0 or more".to_owned())
    }
}

/// What a build can use when `-j` is not given.
fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
}

fn run_incremental(show: &TimeShow, options: &TimeOptions) -> Result<Outcome, Box<dyn Error>> {
    let rebuilt = rebuild::run(
        options,
        show.rebuild.bin.as_deref(),
        show.rebuild.file.as_deref(),
    )?;
    let timings = timings::parse(&rebuilt.timings_html)?;
    let result = incremental::analyze(&timings, rebuilt.total_seconds, rebuilt.fresh)?;
    Ok(Outcome::TimeIncremental(
        result,
        rebuilt.touched.display().to_string(),
        show.top,
    ))
}

fn run_time(show: &TimeShow, options: &TimeOptions) -> Result<Outcome, Box<dyn Error>> {
    if show.rebuild.incremental {
        return run_incremental(show, options);
    }
    // `None` for the plain table, `Some(host_deps)` for `--by kind`.
    let by_kind_with_host_deps = show.by.map(|TimeBy::Kind| show.host_deps);
    // Cheap and able to fail on a bad `--manifest-path`: do it before the build.
    let flags = by_kind_with_host_deps
        .map(|_| cargo_metadata::proc_macros(&options.build))
        .transpose()?;
    let sides = if by_kind_with_host_deps == Some(true) {
        cargo_metadata::host_sides_of(&options.build)?
    } else {
        kinds::HostSides::new()
    };
    let timings = timings::parse(&cargo_build::run_cmd(options, show.cmd)?)?;
    if show.what_if.is_some() || show.parallelism {
        let what_if = show
            .what_if
            .as_deref()
            .map(|spec| whatif::what_if(&timings, spec))
            .transpose()?;
        let threads = options.jobs.map_or_else(default_threads, |j| {
            usize::try_from(j).unwrap_or(usize::MAX)
        });
        let measured = show
            .parallelism
            .then(|| {
                parallelism::measure(&timings, threads, show.top)
                    .ok_or("no unit took any time, so there is no parallelism to measure")
            })
            .transpose()?;
        return Ok(Outcome::TimeAnalysis(timings, what_if, measured));
    }
    Ok(match flags {
        Some(flags) => Outcome::TimeByKind(timings, flags, sides, show.top),
        None => Outcome::Time(timings, show.top, show.sections),
    })
}

fn run_features(
    krate: &str,
    feature: &str,
    options: &TreeOptions,
) -> Result<Outcome, Box<dyn Error>> {
    let text = cargo_tree::run(krate, options)?;
    let graph = tree::parse(&text)?;
    Ok(Outcome::Features(tree::explain(&graph, krate, feature)?))
}

fn run(cmd: Command) -> Result<Outcome, Box<dyn Error>> {
    match cmd {
        Command::Features {
            krate,
            feature,
            tree: options,
        } => run_features(&krate, &feature, &options),
        Command::Time { show, options } => run_time(&show, &options),
        Command::Report {
            top,
            bin,
            by,
            depth,
            duplicates,
            kinds,
            workspace,
            options,
        } => {
            let view = ReportView {
                bin: bin.as_deref(),
                by,
                depth,
                duplicates,
                kinds,
            };
            run_report_or_workspace(top, &view, &options, workspace)
        }
        Command::Ablate { options }
        | Command::Unused { options }
        | Command::Suggest { options }
            if options.plan && options.workspace =>
        {
            Ok(Outcome::AblatePlanWorkspace(ablate::plan_workspace(
                &options,
            )?))
        }
        Command::Ablate { options } if options.plan => {
            Ok(Outcome::AblatePlan(ablate::plan(&options)?))
        }
        Command::Ablate { options } if options.workspace => Ok(Outcome::AblateWorkspace(
            ablate::run_workspace(&options, &mut report_progress)?,
        )),
        Command::Ablate { options } => Ok(Outcome::Ablate(ablate::run(
            &options,
            &mut report_progress,
        )?)),
        Command::Unused { options } if options.plan => Err(
            "`unused` has no --plan; use `ablate --plan` to list the builds it would run".into(),
        ),
        Command::Unused { options } if options.workspace => Ok(Outcome::UnusedWorkspace(
            ablate::run_workspace(&options, &mut report_progress)?.map(unused::find),
        )),
        Command::Unused { options } => {
            let ablation = ablate::run(&options, &mut report_progress)?;
            Ok(Outcome::Unused(unused::find(ablation)))
        }
        Command::Suggest { options } if options.plan => Err(
            "`suggest` has no --plan; use `ablate --plan` to list the builds it would run".into(),
        ),
        Command::Suggest { options } if options.workspace => {
            let members = ablate::run_workspace(&options, &mut report_progress)?;
            Ok(Outcome::SuggestWorkspace(members.try_map(
                |package, ablation| suggest_for(&options, Some(package), ablation),
            )?))
        }
        Command::Suggest { options } => {
            let ablation = ablate::run(&options, &mut report_progress)?;
            Ok(Outcome::Suggest(suggest_for(&options, None, ablation)?))
        }
        Command::Tune { options } if options.plan && options.workspace => {
            Ok(Outcome::TunePlanWorkspace(tune::plan_workspace(&options)?))
        }
        Command::Tune { options } if options.workspace => Ok(Outcome::TuneWorkspace(
            tune::run_workspace(&options, &mut report_progress)?,
        )),
        Command::Tune { options } if options.plan => Ok(Outcome::TunePlan(tune::plan(&options)?)),
        Command::Tune { options } => Ok(Outcome::Tune(tune::run(&options, &mut report_progress)?)),
        Command::Diff {
            base,
            head,
            top,
            fail_on_increase,
            max_increase_bytes,
            max_increase_seconds,
            markdown,
        } => {
            let gate = fail_on_increase.then_some(Gate {
                max_bytes: max_increase_bytes,
                max_seconds: max_increase_seconds,
            });
            run_diff(&base, &head, top, gate, markdown)
        }
        Command::Versions(args) => run_versions(args),
        Command::Why { symbol, options } => {
            cargo_why::ensure_supported()?;
            let built = cargo_why::build(&options)?;
            let picked = symbols::pick(symbols::find(&built.read()?, &symbol)?, &symbol)?;
            let report = cargo_why::linker_report(&options, &built, &picked.name)?;
            Ok(Outcome::Why(why_live::parse(&report)?))
        }
    }
}

/// What a `report` shows beyond the per-dependency table, and which binary it sizes.
struct ReportView<'a> {
    bin: Option<&'a str>,
    by: SizeBy,
    depth: Option<u8>,
    duplicates: bool,
    kinds: bool,
}

impl ReportView<'_> {
    /// Whether the options ask for something only a binary can give.
    fn needs_binary(&self) -> bool {
        !matches!(self.by, SizeBy::Crate) || self.duplicates
    }
}

fn run_report_or_workspace(
    top: usize,
    view: &ReportView<'_>,
    options: &TimeOptions,
    workspace: bool,
) -> Result<Outcome, Box<dyn Error>> {
    if workspace {
        run_report_workspace(top, view, options)
    } else {
        run_report(top, view, options)
    }
}

fn run_report(
    top: usize,
    view: &ReportView<'_>,
    options: &TimeOptions,
) -> Result<Outcome, Box<dyn Error>> {
    // Cheap checks first: a workspace without `-p` should fail before a full build.
    let graph = dep_graph::parse(&cargo_tree::run_forward(&options.build, false)?)?;
    breakdown::single_root(&graph)?;
    let (result, detail) = report_built(&graph, view, options)?;
    Ok(Outcome::Report(result, detail, top))
}

/// [`run_report`] for each member of the workspace, one clean build after another.
///
/// Every member's dependency tree is read before the first build, so a member that cannot be
/// reported stops the run before any time is spent.
fn run_report_workspace(
    top: usize,
    view: &ReportView<'_>,
    options: &TimeOptions,
) -> Result<Outcome, Box<dyn Error>> {
    let mut prepared = Vec::new();
    for (package, bins) in cargo_metadata::member_bins(&options.build)? {
        let mut one = options.clone();
        one.build.package = vec![package.clone()];
        let status = if let Some(reason) = workspace::report_skip(&bins, view.needs_binary()) {
            Status::Skipped(reason)
        } else {
            let graph = dep_graph::parse(&cargo_tree::run_forward(&one.build, false)?)?;
            breakdown::single_root(&graph)?;
            Status::Done((graph, one))
        };
        prepared.push(Member { package, status });
    }
    let members = Workspace { members: prepared }.try_map(|package, (graph, one)| {
        report_progress(package);
        report_built(&graph, view, &one)
    })?;
    Ok(Outcome::ReportWorkspace(members, top))
}

/// Builds the package whose dependency `graph` is given and breaks the result down.
fn report_built(
    graph: &dep_graph::DepGraph,
    view: &ReportView<'_>,
    options: &TimeOptions,
) -> Result<(breakdown::Breakdown, Detail), Box<dyn Error>> {
    let ReportView {
        bin,
        by,
        depth,
        duplicates,
        kinds,
    } = *view;
    let lib_names = cargo_metadata::lib_names(&options.build)?;
    // Before the build, like `lib_names`: a metadata failure should not cost a full build.
    let proc_macros = kinds
        .then(|| cargo_metadata::proc_macros(&options.build))
        .transpose()?;
    let by_file = matches!(by, SizeBy::File);
    let roots = if by_file {
        source_roots(&options.build)?
    } else {
        Vec::new()
    };
    let built = if by_file {
        cargo_build::run_for_report_with_lines(options, bin)?
    } else {
        cargo_build::run_for_report(options, bin)?
    };
    let timings = timings::parse(&built.timings_html)?;
    let sizes = built
        .binary
        .as_deref()
        .map(symbols::sizes_by_crate)
        .transpose()?;
    let module_depth = matches!(by, SizeBy::Module).then(|| usize::from(depth.unwrap_or(2)));
    let by_section = matches!(by, SizeBy::Section);
    let detail = match built.binary.as_deref() {
        Some(binary) => {
            let mut detail = Detail::of(binary, module_depth, duplicates)?;
            if by_section {
                detail.sections = Some(symbols::sizes_by_section(binary)?);
            }
            if by_file {
                detail.files = Some(lines::sizes_by_file(
                    binary,
                    built.debug.as_deref(),
                    &roots,
                    depth.map(usize::from),
                )?);
            }
            detail
        }
        None if module_depth.is_some() || by_file || by_section || duplicates => {
            return Err("`--by module`, `--by file`, `--by section` and `--duplicates` need a binary to size, but this package builds none".into());
        }
        None => Detail::default(),
    };
    Ok((
        breakdown_with_kinds(
            graph,
            &timings,
            sizes.as_ref(),
            &lib_names,
            proc_macros.as_ref(),
        )?,
        detail,
    ))
}

fn run_versions(args: VersionsArgs) -> Result<Outcome, Box<dyn Error>> {
    let VersionsArgs {
        top,
        workspace,
        time,
        release,
        kinds,
        jobs,
        build,
    } = args;
    let timed = time.then(|| TimeOptions {
        build: build.clone(),
        release,
        jobs,
    });
    let build = &build;
    let listing = if workspace {
        cargo_tree::run_forward_workspace(build, false)?
    } else {
        cargo_tree::run_forward(build, false)?
    };
    let graph = dep_graph::parse(&listing)?;
    let mut found = duplicates::find(&graph);
    // The tree comes first: a typo in `-p` fails before a full build, and a build with
    // nothing duplicated is not worth running.
    if let Some(options) = timed.filter(|_| !found.crates.is_empty()) {
        let proc_macros = kinds
            .then(|| cargo_metadata::proc_macros(build))
            .transpose()?;
        let html = if workspace {
            cargo_build::run_workspace(&options)?
        } else {
            cargo_build::run(&options)?
        };
        let timings = timings::parse(&html)?;
        let seconds = breakdown::seconds_by_package(&timings);
        found.add_times(&graph, |p| {
            seconds
                .get(&(p.name.clone(), p.version.clone()))
                .copied()
                .unwrap_or(0.0)
        });
        if let Some(flags) = &proc_macros {
            let kind_seconds = breakdown::kind_seconds_by_package(&timings, flags);
            found.add_kinds(|p| {
                kind_seconds
                    .get(&(p.name.clone(), p.version.clone()))
                    .copied()
                    .unwrap_or(KindSeconds {
                        build_script: 0.0,
                        proc_macro: 0.0,
                    })
            });
        }
    }
    Ok(Outcome::Versions(found, top))
}

fn report_progress(step: &str) {
    eprintln!("building {step}...");
}

/// The edits for the candidates of `ablation`. `package` overrides `-p` (a workspace run
/// examines each member in turn); `None` means the options already pick the package.
fn suggest_for(
    options: &AblateOptions,
    package: Option<&str>,
    ablation: ablate::Ablation,
) -> Result<suggest::Suggestions, Box<dyn Error>> {
    let mut build = options.options.build.clone();
    if let Some(package) = package {
        build.package = vec![package.to_owned()];
    }
    let features = cargo_metadata::own_features(&build)?;
    let unused = unused::find(ablation);
    // One `cargo tree` for every candidate: it is cargo's own answer to who enables what.
    let tree_options = TreeOptions {
        build,
        with_dev: false,
    };
    let graph = tree::parse(&cargo_tree::run(&features.package, &tree_options)?)?;
    let enablers = unused
        .candidates
        .iter()
        .map(|c| {
            (
                c.feature.clone(),
                tree::enablers(&graph, &features.package, &c.feature).ok(),
            )
        })
        .collect();
    Ok(suggest::suggest(unused, &enablers, &features.features))
}

fn run_diff(
    base: &Path,
    head: &Path,
    top: usize,
    gate: Option<Gate>,
    markdown: bool,
) -> Result<Outcome, Box<dyn Error>> {
    let result = diff::compare(&diff::load(base)?, &diff::load(head)?)?;
    let verdict = gate.map(|gate| diff::check(&result, gate));
    Ok(Outcome::Diff(result, verdict, top, markdown))
}

/// Directories that source paths are shown relative to: the workspace root, both as cargo
/// reports it and with symlinks resolved (DWARF records whichever rustc was given).
fn source_roots(build: &BuildSelection) -> Result<Vec<String>, Box<dyn Error>> {
    let root = cargo_metadata::workspace_root(build)?;
    let mut roots = vec![root.clone()];
    if let Ok(real) = std::fs::canonicalize(&root) {
        let real = real.to_string_lossy().into_owned();
        if real != root {
            roots.push(real);
        }
    }
    Ok(roots)
}

fn render(outcome: &Outcome, as_json: bool) -> Result<String, serde_json::Error> {
    match (outcome, as_json) {
        (Outcome::Features(chain), false) => Ok(text::features(chain)),
        (Outcome::Features(chain), true) => json::features(chain),
        (Outcome::Time(timings, top, false), false) => Ok(text::time(timings, *top)),
        (Outcome::Time(timings, top, true), false) => Ok(text::time_with_sections(timings, *top)),
        (Outcome::Time(timings, top, false), true) => json::time(timings, *top),
        (Outcome::Time(timings, top, true), true) => json::time_with_sections(timings, *top),
        (Outcome::TimeAnalysis(timings, what_if, measured), false) => Ok(text::time_analysis(
            timings,
            what_if.as_ref(),
            measured.as_ref(),
        )),
        (Outcome::TimeAnalysis(timings, what_if, measured), true) => {
            json::time_analysis(timings, what_if.as_ref(), measured.as_ref())
        }
        (Outcome::TimeIncremental(result, touched, top), false) => {
            Ok(text::time_incremental(result, touched, *top))
        }
        (Outcome::TimeIncremental(result, touched, top), true) => {
            json::time_incremental(result, touched, *top)
        }
        (Outcome::TimeByKind(timings, flags, sides, top), false) => Ok(text::time_by_kind(
            &kinds::by_kind_with_sides(timings, flags, sides, *top),
        )),
        (Outcome::TimeByKind(timings, flags, sides, top), true) => {
            json::time_by_kind(&kinds::by_kind_with_sides(timings, flags, sides, *top))
        }
        (Outcome::Report(result, detail, top), false) => {
            Ok(text::report_with(result, *top, detail))
        }
        (Outcome::Report(result, detail, top), true) => json::report_with(result, *top, detail),
        (Outcome::ReportWorkspace(result, top), false) => Ok(text::report_workspace(result, *top)),
        (Outcome::ReportWorkspace(result, top), true) => json::report_workspace(result, *top),
        (Outcome::Why(chains), false) => Ok(text::why(chains)),
        (Outcome::Why(chains), true) => json::why(chains),
        (Outcome::Ablate(result), false) => Ok(text::ablate(result)),
        (Outcome::Ablate(result), true) => json::ablate(result),
        (Outcome::AblatePlan(plan), false) => Ok(text::ablate_plan(plan)),
        (Outcome::AblatePlan(plan), true) => json::ablate_plan(plan),
        (Outcome::Unused(result), false) => Ok(text::unused(result)),
        (Outcome::Unused(result), true) => json::unused(result),
        (Outcome::Suggest(result), false) => Ok(text::suggest(result)),
        (Outcome::Suggest(result), true) => json::suggest(result),
        (Outcome::AblateWorkspace(result), false) => Ok(text::ablate_workspace(result)),
        (Outcome::AblateWorkspace(result), true) => json::ablate_workspace(result),
        (Outcome::AblatePlanWorkspace(plan), false) => Ok(text::ablate_plan_workspace(plan)),
        (Outcome::AblatePlanWorkspace(plan), true) => json::ablate_plan_workspace(plan),
        (Outcome::UnusedWorkspace(result), false) => Ok(text::unused_workspace(result)),
        (Outcome::UnusedWorkspace(result), true) => json::unused_workspace(result),
        (Outcome::SuggestWorkspace(result), false) => Ok(text::suggest_workspace(result)),
        (Outcome::SuggestWorkspace(result), true) => json::suggest_workspace(result),
        (Outcome::Tune(result), false) => Ok(text::tune(result)),
        (Outcome::Tune(result), true) => json::tune(result),
        (Outcome::TunePlan(plan), false) => Ok(text::tune_plan(plan)),
        (Outcome::TunePlan(plan), true) => json::tune_plan(plan),
        (Outcome::TuneWorkspace(result), false) => Ok(text::tune_workspace(result)),
        (Outcome::TuneWorkspace(result), true) => json::tune_workspace(result),
        (Outcome::TunePlanWorkspace(plan), false) => Ok(text::tune_plan_workspace(plan)),
        (Outcome::TunePlanWorkspace(plan), true) => json::tune_plan_workspace(plan),
        (Outcome::Diff(result, verdict, top, false), false) => {
            Ok(text::diff(result, verdict.as_ref(), *top))
        }
        (Outcome::Diff(result, verdict, top, true), false) => {
            Ok(text::diff_markdown(result, verdict.as_ref(), *top))
        }
        (Outcome::Diff(result, verdict, top, _), true) => {
            json::diff(result, verdict.as_ref(), *top)
        }
        (Outcome::Versions(result, top), false) => Ok(text::duplicate_versions(result, *top)),
        (Outcome::Versions(result, top), true) => json::duplicate_versions(result, *top),
    }
}

/// `--fail-on-increase` found the build grew.
const EXIT_GATE_FAILED: u8 = 1;
/// Any error; 2 is also what clap uses for usage errors, so CI can tell "the build grew" from
/// "the tool broke".
const EXIT_ERROR: u8 = 2;

fn main() -> ExitCode {
    let Cargo::Bonsai(args) = Cargo::parse();
    // clap cannot declare this conflict: `--json` is a global flag set before the subcommand.
    let outcome = if args.json && matches!(args.command, Command::Diff { markdown: true, .. }) {
        Err("`--markdown` cannot be combined with `--json`".to_owned())
    } else {
        run(args.command).map_err(|e| e.to_string())
    };
    let result = outcome
        .and_then(|outcome| {
            let output =
                render(&outcome, args.json).map_err(|e| format!("failed to render JSON: {e}"))?;
            Ok((outcome.gate_failed(), output))
        })
        .and_then(|(gate_failed, output)| {
            io::stdout()
                .lock()
                .write_all(output.as_bytes())
                .map_err(|e| format!("failed to write to stdout: {e}"))?;
            Ok(gate_failed)
        });
    match result {
        Ok(false) => ExitCode::SUCCESS,
        // The verdict is already in the output; a failing status is what CI acts on.
        Ok(true) => ExitCode::from(EXIT_GATE_FAILED),
        Err(message) => {
            // stderr is the last-resort channel: if even that fails there is nothing left to do.
            #[expect(
                clippy::let_underscore_must_use,
                reason = "no channel remains to report a stderr write failure"
            )]
            let _ = writeln!(io::stderr(), "error: {message}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::non_negative_seconds;

    #[test]
    fn seconds_accept_zero_and_positive_values() {
        assert_eq!(non_negative_seconds("0"), Ok(0.0));
        assert_eq!(non_negative_seconds("1.5"), Ok(1.5));
    }

    #[test]
    fn seconds_reject_negative_and_non_finite_values() {
        for bad in ["-0.1", "NaN", "inf", "-inf"] {
            let err = non_negative_seconds(bad).unwrap_err();
            assert!(err.contains("finite"), "{bad}: {err}");
        }
    }

    #[test]
    fn seconds_reject_text_that_is_not_a_number() {
        assert!(non_negative_seconds("soon").is_err());
    }
}
