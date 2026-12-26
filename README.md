# cargo-bonsai

[![Crates.io](https://img.shields.io/crates/v/cargo-bonsai.svg)](https://crates.io/crates/cargo-bonsai)
[![Documentation](https://docs.rs/cargo-bonsai/badge.svg)](https://docs.rs/cargo-bonsai)
[![build](https://github.com/hirosassa/cargo-bonsai/actions/workflows/ci.yaml/badge.svg?branch=main)](https://github.com/hirosassa/cargo-bonsai/actions/workflows/ci.yaml)
[![codecov](https://codecov.io/gh/hirosassa/cargo-bonsai/branch/main/graph/badge.svg)](https://codecov.io/gh/hirosassa/cargo-bonsai)

Explain why features, crates and symbols stay in your Rust build, so you know what to
prune to cut **build time** and **binary size**.

```
cargo bonsai features <crate> <feature>   why is this feature enabled?
cargo bonsai time                         which crates take the longest to compile?
cargo bonsai time --what-if <crate>       how much shorter would the build get without it?
cargo bonsai time --parallelism           were the threads busy, or waiting on dependencies?
cargo bonsai time --cmd check|test        the same for `cargo check` / `cargo test --no-run`
cargo bonsai time --incremental           what does a rebuild after touching one file cost?
cargo bonsai report                       what does each direct dependency cost?
cargo bonsai why <symbol>                 what keeps this symbol in the binary?
cargo bonsai ablate -p <crate>            what does each feature of a crate cost?
cargo bonsai unused -p <crate>            which features can probably go?
cargo bonsai tune                         what does each profile setting (opt-level, lto, ...) change?
cargo bonsai suggest -p <crate>           which edits would switch them off?
cargo bonsai unused --workspace           the same, for every workspace member
cargo bonsai unused --dep-features        ... and the features written on dependencies
cargo bonsai report --workspace           the cost of each member's dependencies, member by member
cargo bonsai versions                     which crates are built in several versions?
```

Rust has no tree shaking of the kind JavaScript bundlers do: a dependency you merely
`use` is compiled in full, and a feature enabled anywhere in the graph is enabled
everywhere. `cargo-bonsai` answers the questions that come before pruning:

- **Who turned that feature on?** `cargo tree -i` shows the dependents, but not the
  feature chain. `features` follows it back to the command line.
- **What is my build time spent on?** `time` runs a clean `cargo build --timings` and
  reads the critical path out of it.
- **Which dependency should I drop first?** `report` attributes time and size to each
  direct dependency, counting only what removing it would actually save.
- **Which crates are built twice?** `versions` lists every crate present in several
  versions, who pulls each one in, and whether they could be unified.
- **Why is this function still in my binary?** `why` asks the linker.
- **What does this feature of mine cost?** `ablate` rebuilds without it and measures the
  difference, which also works when there are few or no dependencies to blame.

## Install

```sh
cargo install cargo-bonsai
# or, from source
cargo install --git https://github.com/hirosassa/cargo-bonsai
```

It needs a working `cargo` and `rustc` on `PATH`. `why` needs macOS, or Linux with a
rustup toolchain (it uses the `lld` that ships with rustc).

All commands accept the usual cargo selection flags (`--manifest-path`, `-p`,
`--features`, `--no-default-features`, `--all-features`, `--target`, `--locked`,
`--offline`) and the global `--json` flag. The examples below were run on a real
project; long feature lists and paths are shortened with `...`.

## `features`: why is this feature enabled?

```
$ cargo bonsai features tokio rt
tokio v1.54.1 feature "rt"
  <- tokio v1.54.1 feature "rt-multi-thread"
  <- ksnotify v0.0.0 (/path/to/ksnotify)
  <- ksnotify v0.0.0 (/path/to/ksnotify) feature "default" [requested on the command line]
```

It prints the shortest chain from the feature back to whoever requested it, using
cargo's own resolution (`cargo tree -e features --invert`), so it agrees with what cargo
builds. When a crate appears in several versions, name one as `crate@version`.
Dev-dependencies are ignored unless you pass `--with-dev`.

## `time`: where does the build time go?

```
$ cargo bonsai time --top 5
*  13.53s  aws-lc-sys v0.47.0 @ build-script (run)  [prebuilt-nasm]
*  12.89s  octocrab v0.54.9  [default,default-client,follow-redirect,...]
    4.99s  ring v0.17.14 @ build-script (run)  [alloc,default,dev_urandom_fallback]
    4.54s  thiserror v1.0.69 @ build-script (run)
    4.49s  futures-util v0.3.34  [alloc,async-await,async-await-macro,...]

build took 34.07s; durations are wall-clock and overlap; * = on the critical path
critical path: libc v0.2.191 @ build-script -> ... -> octocrab v0.54.9 -> ksnotify v0.0.0 @ ksnotify "bin"
```

It builds from scratch in a throw-away target directory (your `target/` is untouched,
and `RUSTC_WRAPPER` caches such as sccache are bypassed so nothing is served from
cache). Pass `--release` and `--jobs` to match the build you care about. Speeding up
anything off the critical path will not shorten the build.

Add `--sections` to split each crate's time into the compiler phases cargo reports
(typically `frontend` and `codegen`), e.g. to tell whether a crate without dependencies is
front-end or codegen bound. Units that report no phases (some build scripts) just show no
split; the exact phase names depend on your cargo version.

### `time --what-if` and `time --parallelism`: would it help?

`--what-if <crate>` answers "how much shorter would the build get if this crate took no
time?" It recomputes the longest dependency chain with every unit of the crate (a name, or
`name@version`, where the version may be partial as in cargo: `syn@2` matches `2.0.117`)
set to zero seconds, and shows the chain before and after:

```
$ cargo bonsai time --what-if syn
what if `syn` took no time (2 units set to zero)?
  longest dependency chain: 14.20s -> 11.85s (saves 2.35s)
  before: ... -> syn v2.0.117 -> serde_derive v1.0.228 -> ... -> app v0.1.0
  after:  ... -> tokio v1.52.0 -> ... -> app v0.1.0
```

A crate that appears in several units (host and target, build script and library) has all
of them zeroed, and the count is shown. A crate that is not in the build is an error. A
crate off the longest chain saves 0.00s: another chain takes over.

`--parallelism` shows how many units ran at once, from the units' start times and
durations: the average, the peak, the seconds spent at each level, how busy the threads
were (`--jobs`, or the machine's parallelism when it is not given), the `--top` longest
stretches with at most one unit running, and a one-line verdict. A build is called CPU-bound when
the threads were at least 80% busy on average, and limited by the dependency chain otherwise.

Both are opt-in and replace the table (they can be given together); `time` without them is
unchanged. They cannot be combined with `--sections` or `--by`. With `--json` they have
their own schema (`what_if` and `parallelism`, each present only when asked for) and the
default `time` schema is not touched. The chain is computed from the dependency edges
alone, as if there were threads to spare, so its "before" is not the observed
critical path (shown by plain `time`) and the saving is a rough guide, not a promise.

### `time --incremental`: what does a rebuild cost?

The clean builds above say little about the edit-build loop. `--incremental` builds once,
touches a source file, builds again and shows what the second build had to do:

```
$ cargo bonsai time --incremental
rebuild after touching /path/to/app/src/main.rs: 1.84s
recompiled 1 units, 212 were up to date:
    1.71s  app v0.1.0 @ app "bin"
longest chain of recompiled units: 1.71s
link and other (estimated): 0.13s
```

- Both builds go into a throw-away target directory, so your `target/` is left alone.
- The touch changes the file's modification time only; its contents are not read or written,
  and the time is put back when the measurement ends, also when a build fails. A process
  that is killed outright (Ctrl-C, `kill -9`, power loss) cannot put it back; the file is
  unchanged, and the only effect is that cargo rebuilds what depends on it next time.
- The file is `--file <path>`, or by default the root source of what was built: the last
  binary or library target (narrowed by `-p` and `--bin`). A file that is not part of the
  build recompiles nothing, which is reported as an error.
- `--release`, `-p`, `--bin`, `--features` and the other build flags work as in `time`.
  `--top` limits the units listed.
- Opt-in and exclusive with `--sections`, `--by`, `--what-if`, `--parallelism` and `--cmd`.
  `--json` has its own schema (`touched`, `total_seconds`, `recompiled_units`, `recompiled`, `fresh_units`,
  `chain_seconds`, `link_and_other_seconds`, `link_may_dominate`); the default `time`
  output is unchanged.

**How the numbers are found** (checked against real cargo): the timing report of the second
build lists only the units cargo recompiled, so it is the answer by itself; units that were
up to date are counted from cargo's JSON messages (`fresh`). **The link is not a separate
item.** The linker runs inside the last unit of a binary (or dynamic library), and that unit's
seconds include it (a linker slowed by two seconds showed up as a unit of 2.3s). So `link
and other (estimated)` is the whole rebuild's wall-clock time minus the longest chain of
recompiled units: mostly cargo's own work (fingerprinting, starting rustc), and zero when
the units overlap more than that. When the slowest unit is a binary (dynamic libraries are not recognised: cargo does not name their crate type) taking at least half of
the rebuild, the output suggests looking at the linker (`lld`, `mold`) and at `debug` /
`split-debuginfo`; it does not read your current settings, so it is a pointer, not a
diagnosis. One build per side makes the numbers a rough guide: a rebuild of a few hundred
milliseconds varies a lot between runs.

### `time --cmd`: check and test builds

`--cmd check` takes the timings from `cargo check` and `--cmd test` from
`cargo test --no-run` instead of `cargo build` (the default, `--cmd build`), to see where the
time of an edit-check loop or of compiling the tests goes. The report format is the same as
for a build, so every other `time` option works with it. Two things differ, as seen on real
cargo output:

- With `check`, units only produce metadata (no code generation), so they are much faster
  than in a build and the ranking can differ; their targets are labelled `(check)`.
- With `test`, the test targets get units of their own (`app "lib" (test)`,
  `it "test" (test)`), next to the normal ones for the dependencies and the binary.

Opt-in: without `--cmd` the output, JSON included, is unchanged.

### `time --by kind`: build scripts and proc-macros

A crate's time can hide what it is made of. `--by kind` splits the same units into normal
compiles, build scripts (compiling `build.rs`, and running it) and proc-macros:

```
$ cargo bonsai time --by kind --top 3
kind                   units    seconds   share
compile                   53     19.00s   45.5%
build script compile      11      2.76s    6.6%
build script run          11     18.34s   44.0%
proc-macro                 3      1.62s    3.9%
total                     78     41.72s

slowest build scripts:
    2.96s  thiserror v2.0.21 @ build-script (run)
...
critical path (6.98s of unit time; share of that):
compile                    3      3.84s   55.0%
build script run           1      2.96s   42.4%
...
```

The table sums wall-clock durations, which overlap, so it exceeds the build time. The
critical-path table is the part that matters for the wait: its shares are of the durations
of the units on the path, and it names the build scripts and proc-macros on it.
Build scripts are recognised from the timings report; proc-macros are looked up in
`cargo metadata` (the report lists them like any library), which is run before the build.
A unit that is neither a build script nor in the metadata is counted on its own `unknown`
row rather than as a compile. `--top` limits the build-script and proc-macro lists.
`--by kind` cannot be combined with `--sections`, and `--json` gives a separate schema
(`kinds`, `slowest_build_scripts`, `slowest_proc_macros`, `critical_path`); the default
`time` output is unchanged.

With `--target`, a crate needed both by proc-macros / build scripts (built for the host) and
by the target is compiled twice. The timings report does not say which side a unit is on, so
nothing is labelled host or target; instead a "built more than once" list appears (only when
there is something to list) with each package's total and the part that is repeated, and
`--json` has `built_more_than_once` (empty otherwise). Units with the same name and version
and no target of their own (so not build scripts, binaries or tests) count. Only a
non-host `--target` can produce this, which CI cannot reproduce; the detection is covered by
unit tests on the report data.

By default only units that are themselves build scripts or proc-macros are counted as such:
`syn`, `quote` and `proc-macro2` stay normal crates even when only proc-macros and build
scripts depend on them (a crate is counted as an ordinary dependency of the proc-macro or
build script that needs it, as in any other command). Add **`--host-deps`** to separate
them:

```sh
cargo bonsai time --by kind --host-deps
```

A library that only the host side needs (proc-macros, build dependencies, and whatever those
pull in) gets its own `host dependency` row, in the totals and in the critical-path split.
A library needed by both the host side and normal code (`syn` that a normal crate also uses)
is **not** moved: it stays in `compile`, and a "shared with the host side" list names the
biggest ones so their time is not double counted or silently attributed to one side.
The sides come from `cargo metadata`'s own resolution (`[dependencies]` edges, `[build-dependencies]`
edges, proc-macro targets; dev-dependencies are ignored), starting at the `-p` packages or the
workspace's default members, so no resolver is reimplemented. Platform-specific dependencies
are all counted, which can only make a library look shared rather than host-only. `--json`
then has a `host_dependency` entry in `kinds` and `shared_with_host`. `--host-deps` needs
`--by kind`; without it nothing changes.

## `report`: what does each dependency cost?

```
$ cargo bonsai report --release --top 6
excl time  incl time   excl size   incl size  crates  dependency of ksnotify v0.0.0 (...)
   53.15s    205.84s   243.1 KiB     1.7 MiB      40  octocrab v0.54.9  [default,...]
   33.30s    192.98s   213.4 KiB     1.6 MiB      26  gitlab v0.1905.0  [async-trait,...]
   17.06s     77.32s   237.4 KiB   434.7 KiB      11  handlebars v6.4.4  [default]
    6.85s     30.04s   222.5 KiB   256.8 KiB       6  serde_yml v0.0.13  [default]
    4.85s     19.32s    13.7 KiB   526.5 KiB       4  env_logger v0.11.11  [...]
    1.86s      1.86s    19.3 KiB    19.3 KiB       1  anyhow v1.0.104  [default,std]
ksnotify itself: 2.81s, 74.6 KiB
not attributed to any package: 4.9 MiB (std/core/alloc, generics they instantiate, C code; ...)
excl = only through that dependency (what removing it would save); incl = also counts crates shared with others
times are wall-clock sums and sizes come from symbol names, so treat them as a guide for where to look
```

For every direct dependency of the examined package:

- **excl** counts only the crates reachable through that dependency alone. This is what
  removing it would save.
- **incl** also counts crates it shares with other dependencies.
- The last column lists the features that are enabled, which is where to look first.

Sizes come from the symbols in the linked binary, so they need a binary target; for a
library-only package the size columns are left out. Use `--bin` to choose among several
binaries, and `--release` for sizes that mean something.

Add `--kinds` to see how much of each dependency's exclusive time is build scripts and
proc-macros: two extra columns, `excl script` (compiling and running its `build.rs`) and
`excl macro` (compiling it, when it is a proc-macro), and the same split on the
`itself` line. They are parts of `excl time`, not extra time. `--json` then adds
`build_script_seconds` and `proc_macro_seconds` to `own` and to each `exclusive` /
`inclusive`. Without `--kinds` the output is exactly as before. Proc-macros are looked up in
`cargo metadata`, as in `time --by kind`.

## `why`: what keeps a symbol in the binary?

```
$ cargo bonsai why handlebars::helpers::helper_extras::AND_HELPER
handlebars::helpers::helper_extras::AND_HELPER  [handlebars]
  <- <handlebars::registry::Registry>::setup_builtins  [handlebars]
  <- <handlebars::registry::Registry>::new  [handlebars]
  <- <ksnotify::template::Template>::is_same_build  [ksnotify]
  <- <ksnotify::ci::notifier::gitlab::GitlabNotifier>::retrieve_same_build_comment  [ksnotify]
  ...
  <- ksnotify::run  [ksnotify]
  <- ksnotify::main  [ksnotify]
  <- _main
```

`why` builds the binary, finds the symbol whose demangled name contains your query, then
relinks with the linker's "why is this live" option (`-why_live` on macOS, lld's
`--why-live` on Linux) and prints the shortest reference chain. If the query matches
several symbols they are listed so you can narrow it down.

## `ablate`: what does each feature cost?

```
$ cargo bonsai ablate -p mycrate --release
feature  removed with  size saved  time saved  crates gone
tls      -               412.3 KiB      14.20s            9
json     -                88.0 KiB       2.10s            2
default  -                 0 B          0.00s            0
std      default           3.1 KiB      0.35s            0
```

`ablate` builds once as you asked (the baseline), then once per feature with that feature
removed, one after the other, and reports baseline minus each. By default every enabled
feature of the package is tried; `--feature X` (repeatable) limits it, and `--plan` lists
the builds (`N + 1` of them) without running any. Progress goes to stderr.

Cargo cannot subtract a feature, so a build without one is assembled from the package's
`[features]` table: `default` and `--features` are expanded to the enabled set, and the
build is `--no-default-features --features <what remains>`. A feature that switches the
removed one on has to go too (removing `std` from `default = ["std"]` removes `default`);
those are listed under *removed with*. A feature that no longer compiles without the
other shows up as `build failed (<first error line>)` and the run goes on.

All builds share one temporary target directory, so cargo only recompiles what a feature
changed. Time is therefore the wall-clock time of the units that disappeared plus the
package's own recompile difference, from a single measurement: a rough guide, and noisy
for small crates. Size is the whole linked binary; `--json` also lists the size change per
crate. Needs a single `-p`; sizes need a binary target (`--bin` to choose one).

Features written into a dependency declaration (`tokio = { version = "1", features =
["full"] }`) are measured with `--dep-features`; see [below](#--dep-features-features-written-on-a-dependency).
Out of scope: several packages at once (use `--workspace`) and workspace-wide feature
unification.

## `unused`: which features can probably go?

```
$ cargo bonsai unused -p mycrate --release
2 removal candidates in mycrate v0.1.0:
feature  removed with  size saved  time saved  crates gone
tls      -               412.3 KiB      14.20s            9
json     -                88.0 KiB       2.10s            2
Not listed: 1 needed (the package does not build without them); 3 with no effect on size or crates.
```

`unused` runs `ablate` and keeps the features whose removal still builds and either shrinks
the binary or drops a crate from the build. It takes the same options as `ablate`
(`-p`, `--features`, `--release`, `--feature`, `--bin`) except `--plan`; use `ablate --plan`
to see the builds. A feature the package does not build without is counted, not listed, and
so is one that changes nothing. Time is shown but never decides: it is one wall-clock
measurement.

A build that still passes does not prove a feature is unused: `cfg(feature)` can change
behaviour and tests can fail, so treat the list as candidates and run your tests without
each one. `--json` adds `candidates`, `skipped` and a `note` with this caveat. The same
limits as `ablate` apply; `--dep-features` adds the features written on dependency
declarations.

## `suggest`: which edits switch them off?

```
$ cargo bonsai suggest -p mycrate --release
2 edits to try for mycrate v0.1.0 (nothing was changed):
tls: saves 412.3 KiB, 14.20s, 9 crates gone
  [features] remove "tls" from `default`: default = ["std"]
json: saves 88.0 KiB, 2.10s, 2 crates gone
  stop passing `json` with --features
```

`suggest` takes what `unused` found and says what to edit for each feature, next to the
saving `ablate` measured for it. Nothing is written: it only prints. The edit comes from who
switches the feature on, as `cargo tree` resolves it:

- another feature lists it: remove that entry from the `[features]` list (the list as it
  would read afterwards is shown; several lists mean several edits, and all are needed);
- you pass it with `--features`: stop passing it;
- it is `default` itself: build with `--no-default-features`, or have dependents declare
  `default-features = false`.

A feature that another package switches on (feature unification) cannot be turned off in
this manifest, so it only appears as a count, as do features whose enabler was not found.
Same options as `unused`. Each saving was measured on its own; the savings of several edits
overlap and do not add up. As with `unused`, run your tests after an edit. `--json` adds the
edits as `proposals[].changes` with a `kind` field.

## `tune`: what does each profile setting change?

```
$ cargo bonsai tune --plan        # list the builds, run nothing
$ cargo bonsai tune               # the `release` profile
$ cargo bonsai tune --profile dev
setting                size change  time change
strip = "symbols"          -1.1 MiB       0.12s
opt-level = "z"          -812.0 KiB      -1.30s
lto = "fat"              -540.2 KiB       9.84s
panic = "abort"          -210.7 KiB      -0.40s
debug = false                    0B       0.02s
```

`tune` builds once as your `Cargo.toml` says (the baseline), then once per candidate with
one key of the profile overridden: `opt-level` (`"s"`, `"z"`, `3`), `lto = "fat"`,
`codegen-units = 1`, `panic = "abort"`, `strip = "symbols"` and `debug = false`. Every row is
"what if I changed this setting to X", against the baseline. Settings go in with
`cargo build --config profile.<name>.<key>=<value>`, so your `Cargo.toml` is never touched.
Takes the usual `-p`, `--features`, `--target`, `--bin`, `-j`, `--manifest-path`, `--locked`
and `--offline`; `--profile` names the profile (default `release`).

- The effective value of a profile key cannot be read from cargo, so only the overriding
  side is measured. A row that sets what your profile already has changes nothing (any
  difference is noise).
- Each build starts from an empty throw-away target directory, since changing the profile
  recompiles everything anyway. A run is therefore 9 full builds: use `--plan` first.
- Size is the executable's bytes, which is deterministic. Time is the wall-clock of one
  `cargo build`: a rough guide, not a benchmark.
- Settings are tried one at a time; their effects do not simply add up.
- A setting that does not build (e.g. `panic = "abort"` with a crate that needs unwinding)
  becomes a `build failed` row and the run goes on. A failing baseline stops it.
- `--workspace` tunes every member in turn, under a `== <member> ==` heading (9 full builds
  each, so use `--plan --workspace` first). A member that builds no binary or several is
  left out with the reason shown (`--bin` cannot be chosen per member: use `-p` and `--bin`).
  A failing baseline stops the whole run. It cannot be combined with `-p` or `--bin`; with
  `--json` the output is `{"members": [{"package", "result", "skipped"}]}` and each `result`
  is what `tune --json` prints for that package.
- Not covered: per-package `[profile.*.package]` overrides and custom values for the keys.
  `--json` has `profile`, `baseline_bytes`, `baseline_seconds` and `rows[]`
  (`setting`, `size_change_bytes`, `time_change_seconds`, `build_failed`).

## `--dep-features`: features written on a dependency

`ablate`, `unused` and `suggest` take `--dep-features` to also measure each feature that
the package writes out on a normal dependency: with `tokio = { version = "1", features =
["full"] }` there is a row `tokio/full` that shows what the build saves without `full`.
Cargo has no flag for this, so the declaration has to change. **Your `Cargo.toml` is never
written**: the project is copied to a temporary directory (a git repository by `git
ls-files`, so ignored output and `node_modules` stay behind; otherwise everything except
`target/` and `.git/`; `Cargo.lock`, `rust-toolchain` and `.cargo/` always come along), the
copy's manifest is edited there, and every build, the baseline included, runs from the copy
so that paths and cache keys match.

```
cargo bonsai ablate -p app --dep-features
cargo bonsai unused -p app --dep-features
cargo bonsai suggest -p app --dep-features     # "remove "full" from the features of `tokio`"
cargo bonsai ablate -p app --dep-features --feature tokio/full   # just this one
cargo bonsai ablate -p app --dep-features --plan                 # what would be built
```

Off by default: each such feature costs one more build, and the copy is made once per
package (once per member with `--workspace`). A copy over 256 MiB is announced as large.
The temporary directory is removed when the command ends; if the process is killed (for
example by Ctrl-C at the wrong moment) it can stay in your system's temporary directory
under `.tmp*` and can simply be deleted.

How the cases come out:

- **Where it is found.** The candidates come from `cargo metadata` (so renamed
  dependencies and `[target.'cfg(..)'.dependencies]` need no special handling); the edit
  removes the feature from every declaration of that dependency in the package's manifest,
  however it is spelled (inline table, `[dependencies.x]`, dotted keys).
- **`workspace = true`.** A feature written in the root's `[workspace.dependencies]` is
  removed there. It is shared by every member that inherits the dependency, so `suggest`
  says "in the workspace root ... affects every member that inherits it", and `--json` lists
  `places: ["workspace_root"]` (`"member"` for the member's own declaration).
- **Path dependencies outside the project** keep working: in the copy they get absolute
  paths (also in `[workspace.dependencies]`, `[patch]` and `[replace]`); paths inside the
  project stay relative and use the copy's files.
- A feature that does not build without it is a `build failed` row, as for `ablate`. If
  `Cargo.toml` cannot be edited for a feature that cargo reports, that is shown the same way.
- Only normal dependencies; dev and build dependencies are not measured, and neither is
  `default-features` (only features listed in `features = [..]`).
- If another dependent also enables the same feature on the dependency, removing it here
  changes nothing: the row then shows no effect. (The "kept on by another member" note
  of `--workspace` covers the package's own features only.)
- Settings above the project are not seen from the copy: a `~/.cargo/config.toml` or a
  `.cargo/` in a parent directory, and relative paths inside the project's own
  `.cargo/config.toml`. A project that depends on them may build differently there.

`--json` adds a `dependency` object (`package`, `key`, `feature`, `places`) to the rows and
candidates, a `remove_dependency_feature` kind to `suggest`'s changes, and `in_copy` /
`dependency` to `--plan` builds; none of these appear without `--dep-features`.

## `--workspace`: every member at once

`report`, `ablate`, `unused` and `suggest` examine one package, so a workspace needs `-p`. With
`--workspace` they run over each member in turn (builds are sequential, so this is slow) and
group the output under a `== <member> ==` heading. A member with no enabled feature is listed
as skipped. Any other failure (a member that does not build, or has several binaries) stops
the whole run without output, and each member gets a fresh target directory, so shared
dependencies are rebuilt per member: use `-p` for the members you care about.

```
cargo bonsai unused --workspace --release
cargo bonsai ablate --workspace --plan    # builds per member and in total, nothing is built
```

`--plan` is only available on `unused` and `suggest` together with `--workspace`; it prints
the plan of the builds `ablate` would run. `--workspace` cannot be combined with `-p`,
`--feature` or `--bin`. With `--json` the output is `{"members": [{"package", "result",
"skipped"}]}`: `result` is what the same command prints for one package, `null` for a skipped
member, whose `skipped` holds the reason. Each member is measured on its own, so a feature
that is a candidate in one member says nothing about the same-named feature in another.

### `report --workspace`

Each member gets its own clean build and its own `report`, exactly as `report -p <member>`
would print it, under a `== <member> ==` heading; the builds are one per member. A dependency
shared by several members is counted in each of them (the exclusive and inclusive columns
answer "what does this member's dependency cost this member"), so the members' numbers do not
add up to a whole-workspace build. A member that is a library gets the time columns only.

Left out, with the reason shown: a member with several binaries (`--bin` cannot be chosen per
member: report it alone with `-p` and `--bin`), and, when `--by module`, `--by file`,
`--by section` or `--duplicates` is given, a member that builds no binary. All members' dependency trees are
read before the first build, so a member that cannot be examined stops the run before any
time is spent; a build that fails stops the whole run. `--workspace` cannot be combined with
`-p` or `--bin`. `--json` has the same `{"members": [...]}` shape as above, and each
`result` is the report `report --json` prints for that package, which is unchanged.

```
cargo bonsai report --workspace --release
cargo bonsai report --workspace --release --json > report.json
```

### Features another member keeps on

`ablate`, `unused` and `suggest` build one package (`-p`, or each member in turn), and a
build of one package never sees the other members. The numbers are therefore for that
package alone: if another member also switches a feature on, a build of the whole workspace
keeps it, and the saving shown for it will not appear there. This is why a feature can show
"no effect" or a saving that a workspace build does not give.

To say so, each command also asks `cargo tree --workspace` (cargo's own resolution, nothing
re-derived) who enables each feature, and lists the features another member also switches on,
with what does it: `consumer feature "fast"`, or just `consumer` when it declares the
feature on its dependency. The measured numbers are not changed. In `unused` only features
that built without are listed; `suggest` lists its candidates, and still proposes the edit
for this package, which is not enough on its own. `--json` adds `kept_on: [{"feature",
"by"}]` to all three; it works with `-p` and with `--workspace` (per member). This costs one
extra `cargo tree` per package.

## `diff`: did this change make the build bigger or slower?

Save `report --json` on the base branch and on your branch, then compare the two files.
Nothing is built: `diff` only reads the JSON.

```sh
cargo bonsai --json report --release --top 1000 > base.json   # on main
cargo bonsai --json report --release --top 1000 > head.json   # on the branch
cargo bonsai diff base.json head.json
```

Pass a `--top` large enough to include every dependency to `report`; a truncated list
would show the cut-off dependencies as added or removed. The output gives the change of the
total (the package itself plus the exclusive cost of each dependency) and of every
dependency that was added, removed or changed, largest time change first. Crates that
appear in several versions are matched by `name@version`. Sizes are compared only when both
reports have a binary; `--json` adds the same data as a separate, pinned schema.

To fail CI when the build grew:

```sh
cargo bonsai diff base.json head.json --fail-on-increase \
    --max-increase-bytes 4096 --max-increase-seconds 2
```

The exit status is 1 when the total grew by more than the allowed increase (the verdict is
printed first); see [Exit status](#exit-status). The default allowance is 0, which also
fails on jitter: build times are wall-clock sums that overlap in parallel builds, so they
are a rough guide rather than a benchmark. Give `--max-increase-seconds` some headroom, or gate on size only with a large
seconds value. Sizes are exact for the same toolchain and profile.

### A pull request comment

`--markdown` prints the same comparison as Markdown tables (the total and package, then each
changed dependency) plus the `--fail-on-increase` verdict, ready to post as a pull request
comment. It cannot be combined with `--json`, and the exit status is unchanged: with
`--fail-on-increase` the comment is still printed before the step fails, and an error
prints nothing to stdout.

A GitHub Actions workflow that builds the report on both sides and comments the result
(copy it into your own repository; adjust the profile and `--top`):

```yaml
name: bonsai
on: pull_request
permissions:
  contents: read
  pull-requests: write
jobs:
  diff:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
        with:
          fetch-depth: 0
      - uses: dtolnay/rust-toolchain@stable
      - run: cargo install cargo-bonsai --locked
      - name: Report on the base and on the branch
        run: |
          cargo bonsai --json report --release --top 1000 > head.json
          git checkout --detach "origin/${{ github.base_ref }}"
          cargo bonsai --json report --release --top 1000 > base.json
          git checkout --detach "${{ github.sha }}"
      - name: Compare
        run: |
          status=0
          cargo bonsai diff base.json head.json --markdown --fail-on-increase \
            --max-increase-bytes 4096 --max-increase-seconds 5 > comment.md || status=$?
          echo "status=$status" >> "$GITHUB_ENV"
          # 1 is a failed gate (the comment is still posted); anything else is an error.
          [ "$status" -le 1 ] || exit "$status"
      - name: Comment
        env:
          GH_TOKEN: ${{ github.token }}
        run: gh pr comment "${{ github.event.pull_request.number }}" --body-file comment.md --edit-last --create-if-none
      - name: Fail when the build grew
        if: env.status != '0'
        run: exit 1
```

`--edit-last --create-if-none` keeps one comment up to date instead of adding one per push.
It edits the last comment of the token's user, so leave it out if another workflow also
comments on pull requests as `github-actions[bot]`.
Drop `--fail-on-increase` to only comment. Pull requests from forks get a read-only token
and cannot comment; use the job summary there (`cat comment.md >> "$GITHUB_STEP_SUMMARY"`).

### Exit status

Every command uses the same statuses:

| Status | Meaning |
|---|---|
| 0 | Success (for `diff --fail-on-increase`: the build did not grow beyond the allowance) |
| 1 | `diff --fail-on-increase` only: the total grew by more than the allowance; the verdict is in the output |
| 2 | Error: invalid arguments, unreadable or malformed input, a failed build or cargo command, or a write failure. The message is on stderr and stdout is empty |

## `versions`: which crates are built in several versions?

`cargo tree -d` shows the duplicates; `versions` also says how far each could be unified.
By default it only runs `cargo tree`, so nothing is built and it takes a moment:

```sh
cargo bonsai versions                    # the selected package(s), like cargo's own default
cargo bonsai versions -p app             # one package
cargo bonsai versions --workspace        # every member together
```

For each crate with several versions (the most versions first, `--top` many) it lists:

- every version and the packages that depend on it directly (`pulled in by`),
- a shortest `path` from the examined package down to that version,
- how that version relates to the highest one, which is where the others would be unified:
  `compatible` (same caret range, e.g. `1.0.5` and `1.0.9`): `cargo update -p x@1.0.5
  --precise 1.0.9` is enough, no manifest edit; or `not compatible`: the dependents must
  move to a newer requirement. `0.x` and `0.0.x` follow cargo's rules (`0.3` and `0.4` do not
  match, nor do `0.0.1` and `0.0.2`). A pre-release is always listed as not compatible:
  whether it can move depends on a requirement written in a manifest, which `cargo tree`
  does not show.

The summary line counts the packages that would disappear if every crate were unified.

### `--time`: what unifying would save

```sh
cargo bonsai versions --time             # one clean build (--release and -j work as in `time`)
cargo bonsai versions --workspace --time # builds every member
```

Adds a clean `cargo build --timings`, so it takes a build's time (and is skipped when
nothing is duplicated). Each version shows its own compile time and, except for the highest
version (which stays), **what dropping it saves**: its own time plus that of every package
only it keeps alive, and how many packages that is. A package another version or crate
also needs is not counted. Per crate and overall, the versions that go together are
worked out together, so what two old versions share is counted once; crates are then listed
biggest saving first. Read it as a guide:

- Times are wall-clock sums of one build, and units compile in parallel, so the build gets
  shorter by less than the sum.
- The saving does not subtract packages the highest version may need that the old one did
  not (a newer release can bring new dependencies), and only a manifest change can tell
  whether a bump is possible at all.
- Two packages with the same name and version but different sources (a `[patch]`) share
  one time, as everywhere else in `cargo-bonsai`.

With `--time --kinds` each version's line also says how much of its own time is build script
and proc-macro work (`(build script 0.30s, proc-macro 0.00s)`; `--json` adds
`build_script_seconds` and `proc_macro_seconds` next to `time_seconds`). The saving stays one
number: splitting it would need the reachability walk repeated per kind. `--kinds` needs
`--time` and changes nothing without it.

`report` leaves these crates *not attributed* in its size table (symbols carry no version),
so **`versions` gives no size per version either**, and says so in its output. `--json`
has the same data (`crates[].versions[]` with `parents`, `path` and
`unify`: `target`, `compatible` or `needs_bump`) plus `notes`. With `--time`, `time_seconds`
and `saving: {seconds, crates}` appear on each version (no `saving` on the target), `saving`
on each crate and overall, and `notes` gains the caveat above. This
is not `report --duplicates`, which is about generic functions instantiated several times.

Dev-dependencies are left out, as in a normal build. Two packages with the same name and
version but different sources (such as a `[patch]`) are listed as separate entries.

## JSON output

Few or no dependencies (including `no_std` crates)? Size by module instead of by crate:

```sh
cargo bonsai report --release --by module --depth 2   # biggest modules, e.g. core::fmt
cargo bonsai report --release --duplicates            # generic functions with many copies
```

`core`, `alloc` and `compiler_builtins` (`memcpy` and friends) get rows of their own rather
than disappearing into "not attributed". `--duplicates` strips generic arguments and lists
the functions with several monomorphized copies, by total size. When a row such as
`core::fmt` stands out, `cargo bonsai why core::fmt::write` shows which of your functions
keeps it in the binary.

Want to know which of *your* files is heavy, including code from `include!`, macros and your
own file splits? Size by source file:

```sh
cargo bonsai report --release --by file               # every file, largest first
cargo bonsai report --release --by file --depth 2     # fold deep paths into directories
```

This rebuilds with line tables (`debug = "line-tables-only"`; on macOS also a `.dSYM`) and
resolves each symbol's address through DWARF. Rust code is generated as before, so crate
sizes match the plain report (the C `main` shim grows by a few bytes under debug info); your
own `target/` is not touched. How bytes are attributed:

- A symbol's whole size goes to the file of its entry address. There is no per-line split.
- **Inlined code counts for the function it was inlined into**, not for the file it was
  written in: an `#[inline(always)]` helper in `util.rs` called from `main.rs` adds to
  `main.rs`, and `core/iter/range.rs` does not collect what your loops pull in.
- `include!`d code counts for the included file; `macro_rules!` expansions for the file that
  defines the macro.
- Paths are relative to the workspace. Standard library code is `library/core/src/...`,
  registry dependencies `<crate>-<version>/src/...`, build-script output
  `<package>/OUT_DIR/...`. Path dependencies outside the workspace keep their full path.
- Symbols the line tables do not cover (statics, strings, C code, stubs) are one
  `(no line info)` row, and files beyond `--top` are one `(N more files)` row, so the rows
  add up to the symbol bytes. If the binary has no line information at all (for example a
  `[profile]` override removes it), the command fails instead of printing an empty table.

Want to know what the binary *file* is made of (code, constants, unwind tables, debug info)?
Size by section:

```sh
cargo bonsai report --release --by section
```

Every section is listed, largest first, from the file's own section table (nothing is
rebuilt). Sections with the same name are summed (on macOS `__const` exists in both
`__TEXT` and `__DATA_CONST`); all `.debug_*` sections are one `(debug info)` row; and
`(other)` is what no section covers (headers and padding; on macOS also the symbol and string tables, which ELF
lists as sections of their own), so the
rows add up to the file size. The names are the platform's own: `.text`, `.rodata`,
`.eh_frame` on Linux (ELF) and `__text`, `__const`, `__eh_frame` on macOS (Mach-O).
Sections that take no room in the file (`.bss`) are not listed. `--top` does not cut this
table. With `--json` it is a separate `sections` object that appears only with this option.

When the unwind tables (`.eh_frame`) or the debug info are a tenth or more of the file, a
`hint:` line points at the profile settings that may shrink them (`panic = "abort"`,
`strip`, a lower `debug`). These are pointers, not promises: `panic = "abort"` changes how
panics behave, and a section's size says nothing about what removing it would save.

`--json` works with every command. The schema is separate from the internal types and
pinned by tests. Durations are seconds rounded to milliseconds; sizes are byte counts,
`null` when there is no binary to size:

```sh
cargo bonsai --json report --release | jq '.dependencies[0]'
```

## Limitations

- **Sizes are a heuristic**, in the spirit of `cargo-bloat`: a symbol is charged to the
  crate its name says, so generic code is charged to whoever instantiates it, and
  `std`/`core`/`alloc`, C code and the like are reported as *not attributed*. Crates that
  appear in several versions are not split between them.
- `why` takes a symbol's library name, which can differ from the package name (for
  example `serde_yml`, whose library is `serde_yaml`).
- Times are wall-clock sums over units that run in parallel: a guide to where to look,
  not a promise of how much faster a build will get.
- `time --what-if` ignores the number of threads (it follows dependency edges only), so a
  crate it says would save time may save less on a machine that is already saturated;
  `time --parallelism` says which case you are in. The 80% line for "CPU-bound" is a rule
  of thumb, and the thread count is `--jobs` or the machine's parallelism, not cargo's
  `build.jobs` / `CARGO_BUILD_JOBS`, so pass `--jobs` when those are set. An unknown crate is only noticed after the build has run.
- `time --incremental` times one rebuild after one touched file, once. The link cannot be
  told apart from the compile of the unit it belongs to (cargo's report has no entry for
  it), so `link and other` is an estimate (the rebuild's time minus the longest chain of
  units), and it is not the link time. A process killed without a chance to clean up
  leaves the touched file's modification time moved forward (never its contents).
- A debug build is the default. Pass `--release` when the sizes matter.
- `--by file` reads line tables from the ELF on Linux and from a `.dSYM` on macOS; other
  platforms are not supported. Data (statics, strings) has no line entry, so it is listed
  under `(no line info)`.
- `--by section` sizes the file, not the program in memory: sections without file contents
  (`.bss`) are left out, and a binary that was stripped or linked with split debug info
  shows little or no `(debug info)`. The hints only look at `.eh_frame` and debug info, and
  only with a fixed threshold of a tenth of the file.
- `why` supports macOS and Linux only. Linux needs a rustup toolchain that ships
  `rust-lld`.
- The feature lists in `time` and `report` come from `cargo build --timings`, which only
  includes them in recent cargo versions (1.87 does not). The minimum supported Rust
  version, 1.87, is the version `cargo-bonsai` itself builds with.
- `[patch]`ed crates with the same name and version share timings.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.
