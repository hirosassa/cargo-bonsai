//! The marginal cost of profile settings: build once as configured, then once per candidate
//! setting switched on top of it, and compare size and time.
//!
//! Cargo cannot report the effective value of a profile key (`cargo metadata` and `--config`
//! do not expose it), so only the overriding side is measured: each row answers "what if I
//! changed this setting to X". The settings are passed with `cargo build --config
//! profile.<name>.<key>=<value>`, so the user's `Cargo.toml` is never touched.

use std::time::Instant;

use crate::ablate::first_line;
use crate::cargo_args::{BuildSelection, cargo, clean_build};
use crate::cargo_build::BuildError;
use crate::cargo_messages;
use crate::cargo_metadata;
use crate::workspace::{Member, Status, Workspace};

/// One profile key set to one value, as it is written in `Cargo.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub key: &'static str,
    /// A TOML value: strings are quoted.
    pub value: &'static str,
}

/// The settings tried, one at a time. Deliberately fixed: they are the ones that move binary
/// size and build time the most, and a longer list costs one more full build each.
pub const CANDIDATES: [Candidate; 8] = [
    Candidate {
        key: "opt-level",
        value: "\"s\"",
    },
    Candidate {
        key: "opt-level",
        value: "\"z\"",
    },
    Candidate {
        key: "opt-level",
        value: "3",
    },
    Candidate {
        key: "lto",
        value: "\"fat\"",
    },
    Candidate {
        key: "codegen-units",
        value: "1",
    },
    Candidate {
        key: "panic",
        value: "\"abort\"",
    },
    Candidate {
        key: "strip",
        value: "\"symbols\"",
    },
    Candidate {
        key: "debug",
        value: "false",
    },
];

impl Candidate {
    /// `opt-level = "s"`: how the row names the setting.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} = {}", self.key, self.value)
    }

    /// The value of cargo's `--config` for this setting in `profile`.
    #[must_use]
    pub fn config(&self, profile: &str) -> String {
        format!("profile.{profile}.{}={}", self.key, self.value)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "`{0}` is not a usable profile name: use letters, digits, `-` and `_` (it becomes part of a `--config` key)"
    )]
    InvalidProfile(String),
    #[error("the baseline build failed: {0}")]
    Baseline(#[source] BuildError),
    #[error("a size difference does not fit in 64 bits")]
    Overflow,
    #[error(transparent)]
    Metadata(#[from] cargo_metadata::Error),
}

#[derive(Debug, Clone, clap::Args)]
pub struct TuneOptions {
    #[command(flatten)]
    pub build: BuildSelection,
    /// Profile whose settings are switched (cargo's `--profile`)
    #[arg(long, default_value = "release")]
    pub profile: String,
    /// Binary to size when the package builds several
    #[arg(long)]
    pub bin: Option<String>,
    /// Number of parallel jobs (cargo's `-j`)
    #[arg(short, long)]
    pub jobs: Option<u32>,
    /// List the builds that would run, without running them
    #[arg(long)]
    pub plan: bool,
    /// Tune every member of the workspace in turn (nine clean builds each) instead of one package
    #[arg(long, conflicts_with_all = ["package", "bin"])]
    pub workspace: bool,
}

/// The profile name goes into a `--config` key unquoted, so keep it to what a bare TOML key
/// allows.
fn check_profile(profile: &str) -> Result<(), Error> {
    let valid = !profile.is_empty()
        && profile
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if valid {
        Ok(())
    } else {
        Err(Error::InvalidProfile(profile.to_owned()))
    }
}

/// The arguments of a build: the baseline, or with `candidate` switched.
fn build_args(options: &TuneOptions, candidate: Option<&Candidate>) -> Vec<String> {
    let mut args: Vec<String> = ["build", "--color", "never", "--message-format", "json"]
        .map(str::to_owned)
        .into();
    args.extend(["--profile".to_owned(), options.profile.clone()]);
    if let Some(bin) = &options.bin {
        args.extend(["--bin".to_owned(), bin.clone()]);
    }
    if let Some(jobs) = options.jobs {
        args.extend(["--jobs".to_owned(), jobs.to_string()]);
    }
    if let Some(candidate) = candidate {
        args.extend(["--config".to_owned(), candidate.config(&options.profile)]);
    }
    args
}

/// The cargo command line of a build, for `--plan`.
fn command_line(options: &TuneOptions, candidate: Option<&Candidate>) -> String {
    let mut cmd = cargo();
    cmd.args(build_args(options, candidate));
    options.build.apply(&mut cmd);
    std::iter::once(cmd.get_program())
        .chain(cmd.get_args())
        .map(|a| shell_quoted(&a.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Single-quotes an argument that a shell would otherwise split or unquote (`--config` values
/// contain `"`), so the printed plan can be pasted and run.
fn shell_quoted(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@".contains(c));
    if plain {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PlannedBuild {
    /// `None` for the baseline.
    pub setting: Option<String>,
    pub command: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub profile: String,
    pub builds: Vec<PlannedBuild>,
}

/// The builds `run` would perform, without performing them.
///
/// # Errors
/// Fails when the profile name cannot be used in a `--config` key.
pub fn plan(options: &TuneOptions) -> Result<Plan, Error> {
    check_profile(&options.profile)?;
    let mut builds = vec![PlannedBuild {
        setting: None,
        command: command_line(options, None),
    }];
    builds.extend(CANDIDATES.iter().map(|c| PlannedBuild {
        setting: Some(c.label()),
        command: command_line(options, Some(c)),
    }));
    Ok(Plan {
        profile: options.profile.clone(),
        builds,
    })
}

/// What one build produced.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    /// Size of the linked executable; `None` when the build produced no binary.
    pub bytes: Option<u64>,
    /// Wall-clock seconds of the whole `cargo build`.
    pub seconds: f64,
}

/// What a setting changed, relative to the baseline (negative: smaller / faster).
#[derive(Debug, PartialEq)]
pub struct Delta {
    /// `None` when either build produced no binary.
    pub bytes: Option<i64>,
    pub seconds: f64,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Built(Delta),
    /// The first line of the compiler's error.
    Failed(String),
}

#[derive(Debug, PartialEq)]
pub struct Row {
    /// `opt-level = "s"`
    pub setting: String,
    pub outcome: Outcome,
}

#[derive(Debug, PartialEq)]
pub struct Tuning {
    pub profile: String,
    pub baseline: Measurement,
    /// Smallest binary first; failed builds last.
    pub rows: Vec<Row>,
}

fn signed_change(from: u64, to: u64) -> Result<i64, Error> {
    i128::from(to)
        .checked_sub(i128::from(from))
        .and_then(|diff| i64::try_from(diff).ok())
        .ok_or(Error::Overflow)
}

fn compare(base: Measurement, with: Measurement) -> Result<Delta, Error> {
    let bytes = match (base.bytes, with.bytes) {
        (Some(base), Some(with)) => Some(signed_change(base, with)?),
        _ => None,
    };
    Ok(Delta {
        bytes,
        seconds: with.seconds - base.seconds,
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
        (Some((bytes_a, secs_a)), Some((bytes_b, secs_b))) => bytes_a
            .cmp(&bytes_b)
            .then_with(|| secs_a.total_cmp(&secs_b)),
    });
}

/// Compares each variant's result with the baseline.
///
/// # Errors
/// Fails when a size difference does not fit in 64 bits.
pub fn assemble(
    profile: &str,
    baseline: Measurement,
    variants: Vec<(String, Result<Measurement, String>)>,
) -> Result<Tuning, Error> {
    let mut rows = variants
        .into_iter()
        .map(|(setting, result)| {
            let outcome = match result {
                Ok(with) => Outcome::Built(compare(baseline, with)?),
                Err(error) => Outcome::Failed(error),
            };
            Ok(Row { setting, outcome })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    sort_rows(&mut rows);
    Ok(Tuning {
        profile: profile.to_owned(),
        baseline,
        rows,
    })
}

/// One build in its own throw-away target directory, so each starts from scratch: a changed
/// profile recompiles everything anyway, and a shared directory would only leave stale
/// artifacts behind.
fn measure(
    options: &TuneOptions,
    candidate: Option<&Candidate>,
) -> Result<Measurement, BuildError> {
    let target_dir = tempfile::tempdir()?;
    let started = Instant::now();
    let stdout = clean_build(
        target_dir.path(),
        &options.build,
        build_args(options, candidate),
        "cargo build",
    )?;
    let seconds = started.elapsed().as_secs_f64();
    let bytes = match cargo_messages::binary(&stdout, options.bin.as_deref()) {
        Ok(binary) => Some(std::fs::metadata(&binary.path)?.len()),
        Err(cargo_messages::Error::NoBinary) => None,
        Err(other) => return Err(other.into()),
    };
    Ok(Measurement { bytes, seconds })
}

/// Builds the baseline and then each candidate, one after the other, and compares them.
/// `progress` is told what is about to be built.
///
/// A setting that does not build becomes a failed row; the baseline failing is an error.
///
/// # Errors
/// Fails when the profile name is unusable or the baseline cannot be built.
pub fn run(options: &TuneOptions, progress: &mut dyn FnMut(&str)) -> Result<Tuning, Error> {
    check_profile(&options.profile)?;
    let total = CANDIDATES.len().saturating_add(1);
    progress(&format!("baseline (1/{total})"));
    let baseline = measure(options, None).map_err(Error::Baseline)?;
    let variants = CANDIDATES
        .iter()
        .enumerate()
        .map(|(i, candidate)| {
            let label = candidate.label();
            progress(&format!("with `{label}` ({}/{total})", i.saturating_add(2)));
            let result = measure(options, Some(candidate)).map_err(|e| first_line(&e));
            (label, result)
        })
        .collect();
    assemble(&options.profile, baseline, variants)
}

/// Why a workspace member is left out, given the binaries it builds; `None` when it can be
/// tuned. Settings are judged by the executable's size, so a member needs exactly one binary
/// (`--bin` cannot be given per member).
#[must_use]
pub fn skip_reason(bins: &[String]) -> Option<String> {
    match bins {
        [_] => None,
        [] => Some("builds no binary, whose size `tune` compares".to_owned()),
        several => Some(format!(
            "builds several binaries ({}); tune it alone with `-p` and `--bin`",
            several.join(", ")
        )),
    }
}

/// Runs `f` for each workspace member as if `-p <member>` had been given; members that
/// [`skip_reason`] rules out are left out.
fn per_member<T>(
    options: &TuneOptions,
    mut f: impl FnMut(&TuneOptions) -> Result<T, Error>,
) -> Result<Workspace<T>, Error> {
    // Up front, so a bad profile fails even when every member is left out.
    check_profile(&options.profile)?;
    let mut members = Vec::new();
    for (package, bins) in cargo_metadata::member_bins(&options.build)? {
        let status = if let Some(reason) = skip_reason(&bins) {
            Status::Skipped(reason)
        } else {
            let mut one = options.clone();
            one.build.package = vec![package.clone()];
            Status::Done(f(&one)?)
        };
        members.push(Member { package, status });
    }
    Ok(Workspace { members })
}

/// [`run`] for every member of the workspace. `progress` is told which member each step is for.
///
/// # Errors
/// Fails when any member's `run` does, a failing baseline included.
pub fn run_workspace(
    options: &TuneOptions,
    progress: &mut dyn FnMut(&str),
) -> Result<Workspace<Tuning>, Error> {
    per_member(options, |one| {
        let member = one.build.package.join(",");
        run(one, &mut |step| progress(&format!("{member}: {step}")))
    })
}

/// [`plan`] for every member of the workspace.
///
/// # Errors
/// Fails when the profile name cannot be used in a `--config` key.
pub fn plan_workspace(options: &TuneOptions) -> Result<Workspace<Plan>, Error> {
    per_member(options, plan)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn options(profile: &str) -> TuneOptions {
        TuneOptions {
            build: BuildSelection {
                manifest_path: None,
                package: vec!["app".to_owned()],
                features: None,
                no_default_features: false,
                all_features: false,
                target: None,
                resolution: crate::cargo_args::ResolutionFlags {
                    locked: false,
                    offline: false,
                },
            },
            profile: profile.to_owned(),
            bin: None,
            jobs: None,
            plan: false,
            workspace: false,
        }
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn a_member_with_exactly_one_binary_is_tuned() {
        assert_eq!(skip_reason(&names(&["app"])), None);
    }

    #[test]
    fn a_member_without_a_binary_is_left_out_with_the_reason() {
        assert!(skip_reason(&[]).is_some_and(|r| r.contains("builds no binary")));
    }

    #[test]
    fn a_member_with_several_binaries_is_left_out_and_they_are_named() {
        let reason = skip_reason(&names(&["a", "b"])).unwrap();

        assert!(
            reason.contains("(a, b)") && reason.contains("--bin"),
            "{reason}"
        );
    }

    fn measured(bytes: Option<u64>, seconds: f64) -> Measurement {
        Measurement { bytes, seconds }
    }

    #[test]
    fn a_setting_is_passed_as_a_config_override_on_the_chosen_profile() {
        let strip = Candidate {
            key: "strip",
            value: "\"symbols\"",
        };

        assert_eq!(strip.config("release"), "profile.release.strip=\"symbols\"");
        assert_eq!(strip.label(), "strip = \"symbols\"");
    }

    #[test]
    fn the_plan_lists_the_baseline_first_and_then_every_candidate() {
        let plan = plan(&options("release")).unwrap();

        assert_eq!(plan.builds.len(), CANDIDATES.len() + 1);
        let baseline = plan.builds.first().unwrap();
        assert_eq!(baseline.setting, None);
        assert!(
            !baseline.command.contains("--config"),
            "{}",
            baseline.command
        );
        assert!(baseline.command.contains("--profile release"));
        let panic = plan
            .builds
            .iter()
            .find(|b| b.setting.as_deref() == Some("panic = \"abort\""))
            .unwrap();
        assert!(
            panic
                .command
                .contains("--config 'profile.release.panic=\"abort\"'"),
            "{}",
            panic.command
        );
        assert!(panic.command.contains("-p app"), "{}", panic.command);
    }

    #[test]
    fn plan_commands_quote_what_a_shell_would_unquote() {
        assert_eq!(shell_quoted("--profile"), "--profile");
        assert_eq!(
            shell_quoted("profile.release.lto=\"fat\""),
            "'profile.release.lto=\"fat\"'"
        );
        assert_eq!(shell_quoted("my dir/it's"), "'my dir/it'\\''s'");
    }

    #[test]
    fn a_profile_name_that_is_not_a_bare_key_is_refused() {
        for bad in ["", "re lease", "a.b", "x=\"y\""] {
            assert!(
                matches!(plan(&options(bad)), Err(Error::InvalidProfile(_))),
                "{bad:?}"
            );
        }
        assert!(plan(&options("release-small_2")).is_ok());
    }

    #[test]
    fn rows_show_the_change_from_the_baseline_smallest_binary_first() {
        let tuning = assemble(
            "release",
            measured(Some(1000), 10.0),
            vec![
                ("slow".to_owned(), Ok(measured(Some(900), 14.0))),
                ("bigger".to_owned(), Ok(measured(Some(1100), 9.0))),
                ("small".to_owned(), Ok(measured(Some(500), 12.5))),
            ],
        )
        .unwrap();

        let order: Vec<&str> = tuning.rows.iter().map(|r| r.setting.as_str()).collect();
        assert_eq!(order, ["small", "slow", "bigger"]);
        assert_eq!(
            tuning.rows.first().unwrap().outcome,
            Outcome::Built(Delta {
                bytes: Some(-500),
                seconds: 2.5
            })
        );
    }

    #[test]
    fn a_failed_build_is_kept_as_a_row_after_the_built_ones() {
        let tuning = assemble(
            "release",
            measured(Some(1000), 1.0),
            vec![
                ("bad".to_owned(), Err("error: no".to_owned())),
                ("ok".to_owned(), Ok(measured(Some(2000), 1.0))),
            ],
        )
        .unwrap();

        let order: Vec<&str> = tuning.rows.iter().map(|r| r.setting.as_str()).collect();
        assert_eq!(order, ["ok", "bad"]);
        assert_eq!(
            tuning.rows.last().unwrap().outcome,
            Outcome::Failed("error: no".to_owned())
        );
    }

    #[test]
    fn without_a_binary_only_the_time_is_compared() {
        let tuning = assemble(
            "release",
            measured(None, 1.0),
            vec![("x".to_owned(), Ok(measured(None, 3.0)))],
        )
        .unwrap();

        assert_eq!(
            tuning.rows.first().unwrap().outcome,
            Outcome::Built(Delta {
                bytes: None,
                seconds: 2.0
            })
        );
    }

    #[test]
    fn a_size_difference_beyond_64_bits_is_an_error_not_a_wrapped_number() {
        let result = assemble(
            "release",
            measured(Some(0), 1.0),
            vec![("x".to_owned(), Ok(measured(Some(u64::MAX), 1.0)))],
        );

        assert!(matches!(result, Err(Error::Overflow)));
    }
}
