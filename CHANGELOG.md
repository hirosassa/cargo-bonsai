# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this
project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2026-12-26

### Changed

- Exit status: every command now exits with 2 when it fails (unreadable or malformed input,
  a failed build, a command that cannot run). A failed `diff --fail-on-increase` gate still
  exits with 1, and success with 0, so CI can tell "the build grew" from "the tool broke".
  Scripts that treat any non-zero status as failure, or check `== 1` for the gate, are
  unaffected; scripts that checked `== 1` to catch errors must now check for 2. Usage
  errors from the argument parser already exited with 2. (#40)

### Added

- `report --by section`: size the binary file by section (`.text`, `.eh_frame`, ...), with
  debug info and everything no section covers as their own rows so the table adds up to
  the file size, and hints about `panic`, `strip` and `debug` when unwind tables or debug
  info are large. Opt-in; the default text and JSON are unchanged. (#30)
- `time --what-if <crate>`: how much shorter the longest dependency chain gets if the
  crate took no time. `time --parallelism`: concurrency over the build, thread
  utilization, the longest idle stretches and whether the build is CPU-bound or limited by
  the dependency chain. Both are opt-in; the default `time` output and JSON are unchanged. (#31)
- `time --incremental`: build, touch one source file (`--file`, by default the root of the
  binary or library) and build again, and show which units the rebuild recompiled, how
  many were up to date, and the time the longest chain does not explain as `link and other
  (estimated)`. Both builds use a throw-away target directory and the touched file's
  modification time is restored afterwards. Opt-in and exclusive with `--sections`, `--by`,
  `--what-if`, `--parallelism` and `--cmd`; the default `time` output and JSON are unchanged. (#37)
- `time --cmd check|test`: take the timings from `cargo check` (metadata-only units) or
  `cargo test --no-run` (test targets get their own units) instead of `cargo build`.
  Opt-in; the default is `build` and the output is unchanged. (#32)
- `tune --workspace`: tune every workspace member in turn, grouped under `== <member> ==`
  headings; `--plan` lists the builds per member. Members with no binary or several are
  skipped with the reason, and a failing baseline stops the run. `--json` wraps each
  member's unchanged result in `members[]`. (#39)
- `tune`: rebuild with each profile setting (`opt-level`, `lto`, `codegen-units`,
  `panic = "abort"`, `strip`, `debug`) switched on top of your `Cargo.toml` and report the
  change in binary size and build time against the baseline. The settings are passed with
  `--config`, so nothing is edited. `--profile` picks the profile (default `release`);
  `--plan` lists the builds without running them. (#34)
- `diff --markdown`: the comparison as Markdown tables with the `--fail-on-increase`
  verdict, for a pull request comment; the README has a GitHub Actions example. Opt-in; not
  with `--json`, and the default text and JSON are unchanged. (#33)

## [0.2.0] - 2026-12-24

### Added

- `ablate`: build once per feature with that feature removed and report its marginal
  cost in size, crates and build time. `--plan` lists the builds without running them.
  (#3)
- `unused`: list the features whose removal still builds and saves size or crates. (#7)
- `suggest`: show the `Cargo.toml` edits that switch off each unused feature. Display
  only; nothing is written. (#8)
- `--workspace` for `ablate`, `unused`, `suggest` (#9) and `report` (#14): process every
  workspace member in turn and group the output by member. The `--json` result is a
  `members[]` wrapper around the existing per-package schema.
- `ablate` / `unused` / `suggest` now show the features that other workspace members keep
  enabled, so a reduction that would not survive feature unification is flagged. (#10)
- `--dep-features` for `ablate`, `unused` and `suggest`: also measure the features
  written on dependency declarations (`tokio = { features = ["full"] }`). The project is
  copied to a temporary directory; your `Cargo.toml` is never modified. (#15, #16)
- `versions`: list crates built in more than one version, who pulls in each version, and
  how easy each is to unify. `--time` adds per-version compile time and an estimate of
  what unifying would save. (#12, #13)
- `diff <BASE.json> <HEAD.json>`: compare two `report --json` outputs.
  `--fail-on-increase` with `--max-increase-bytes` / `--max-increase-seconds` gates CI on
  growth. (#6)
- `report --by module --depth N`: group symbol sizes by module path. `core`, `alloc` and
  `compiler_builtins` get their own rows, which matters for `no_std` crates. (#1)
- `report --duplicates`: rank monomorphization duplicates by instance count and total
  size. (#1)
- `report --by file`: attribute symbol sizes to source files using DWARF line tables
  (Linux ELF and macOS `.dSYM`). (#4)
- `time --sections`: split each unit's time into frontend, codegen and other sections.
  (#2)
- `time --by kind`: split build time into compile, build script compile, build script run
  and proc-macro. Packages built more than once (for example with `--target`) are
  reported separately. `--host-deps` also separates libraries reachable only from the
  host side. (#17, #21, #24)
- `report --kinds` and `versions --time --kinds`: add build script and proc-macro seconds
  to the cost columns. (#23)

### Fixed

- Crates whose library name differs from the package name are now sized correctly. (#5)
- Path normalization no longer drops a leading `..`. (#25)

## [0.1.0] - 2026-12-22

First release.

### Added

- `features <crate> <feature>`: explain why a feature is enabled by tracing the chain
  back to its root cause, using `cargo tree` so that `-p`, `--features`, `--target` and
  optional dependencies are resolved by cargo itself.
- `time`: per-crate compile times from `cargo build --timings`, with the critical path
  marked.
- `why <symbol>`: show what keeps a symbol in the final binary, by relinking with the
  linker's why-live output. Supported on macOS, and on Linux through the lld bundled with
  rustc.
- `report`: the cost of each direct dependency in time, size and crate count, both
  exclusive (what removing it would save) and inclusive (shared crates included).
- `--json` for every command.

### Fixed

- A feature's edge to itself is ignored when the crate appears in a single version, as
  with `tokio = ["dep:tokio", "tokio/rt"]`.
- Cargo colour output is disabled so escape codes never reach the parsed output.

[Unreleased]: https://github.com/hirosassa/cargo-bonsai/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/hirosassa/cargo-bonsai/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/hirosassa/cargo-bonsai/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/hirosassa/cargo-bonsai/releases/tag/v0.1.0
