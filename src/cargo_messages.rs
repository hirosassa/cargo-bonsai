//! Reads what we need out of `cargo --message-format json` output.

use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("no binary target was built")]
    NoBinary,
    #[error("several binaries were built ({0}); choose one with --bin")]
    SeveralBinaries(String),
    #[error("no source file to touch was found in the build; choose one with --file")]
    NoRootSource,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    src_path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
struct Diagnostic {
    code: Option<Code>,
    message: String,
    level: Option<String>,
    rendered: Option<String>,
}

#[derive(Deserialize)]
struct Line {
    reason: String,
    package_id: Option<String>,
    target: Option<Target>,
    executable: Option<PathBuf>,
    features: Option<Vec<String>>,
    fresh: Option<bool>,
    message: Option<Diagnostic>,
}

/// A built binary target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binary {
    pub name: String,
    pub path: PathBuf,
    /// The package's cargo id spec, usable as `-p <package_id>`.
    pub package_id: String,
}

/// Parses the lines that are JSON objects with a `reason`; anything else is skipped.
fn lines(output: &str) -> impl Iterator<Item = Line> + '_ {
    output
        .lines()
        .filter_map(|l| serde_json::from_str::<Line>(l).ok())
}

/// The built binary named `bin`, or the only binary when `bin` is `None`.
///
/// # Errors
/// Fails when there is no such binary, or several to choose from.
pub fn binary(output: &str, bin: Option<&str>) -> Result<Binary, Error> {
    let bins: Vec<Binary> = lines(output)
        .filter(|l| l.reason == "compiler-artifact")
        .filter_map(|l| {
            let target = l.target.filter(|t| t.kind.iter().any(|k| k == "bin"))?;
            Some(Binary {
                name: target.name,
                path: l.executable?,
                package_id: l.package_id?,
            })
        })
        .filter(|b| bin.is_none_or(|wanted| wanted == b.name))
        .collect();
    match bins.as_slice() {
        [] => Err(Error::NoBinary),
        [only] => Ok(only.clone()),
        several => Err(Error::SeveralBinaries(
            several
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        )),
    }
}

/// One compilation unit the build used, whether it was compiled just now or found fresh.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BuiltUnit {
    pub name: String,
    pub version: String,
    /// Sorted, so equal feature sets compare equal.
    pub features: Vec<String>,
}

/// Splits a cargo package id into name and version.
///
/// Cargo writes `<source>#<name>@<version>`, or `<source>#<version>` when the name is the
/// last segment of the source path; older cargo wrote `<name> <version> (<source>)`.
fn name_and_version(package_id: &str) -> Option<(String, String)> {
    if let Some((source, fragment)) = package_id.split_once('#') {
        if let Some((name, version)) = fragment.split_once('@') {
            return Some((name.to_owned(), version.to_owned()));
        }
        let name = source.trim_end_matches('/').rsplit('/').next()?;
        return Some((name.to_owned(), fragment.to_owned()));
    }
    let mut words = package_id.split_whitespace();
    Some((words.next()?.to_owned(), words.next()?.to_owned()))
}

/// Every unit a `--message-format json` build reported, fresh ones included.
///
/// `cargo build --timings` lists only the units that were recompiled, so with a target
/// directory shared between builds this is the only way to see what a build consisted of.
#[must_use]
pub fn built_units(output: &str) -> Vec<BuiltUnit> {
    let mut units: Vec<BuiltUnit> = lines(output)
        .filter(|l| l.reason == "compiler-artifact")
        .filter_map(|l| {
            let (name, version) = name_and_version(&l.package_id?)?;
            let mut features = l.features.unwrap_or_default();
            features.sort();
            features.dedup();
            Some(BuiltUnit {
                name,
                version,
                features,
            })
        })
        .collect();
    units.sort();
    units.dedup();
    units
}

/// How many of the units a `--message-format json` build reported were up to date.
#[must_use]
pub fn fresh_units(output: &str) -> usize {
    lines(output)
        .filter(|l| l.reason == "compiler-artifact" && l.fresh == Some(true))
        .count()
}

/// The package name of a `-p` spec such as `name`, `name@1.2` or `name:1.2`.
fn spec_name(spec: &str) -> &str {
    spec.split(['@', ':']).next().unwrap_or(spec)
}

/// The root source file of what the build was asked for: the last binary or library it
/// produced (the root finishes after everything it depends on), narrowed to the packages in
/// `packages` and to the binary `bin` when those are given.
///
/// # Errors
/// Fails when no such target was built.
pub fn root_source(output: &str, packages: &[String], bin: Option<&str>) -> Result<PathBuf, Error> {
    lines(output)
        .filter(|l| l.reason == "compiler-artifact")
        .filter(|l| {
            packages.is_empty()
                || l.package_id
                    .as_deref()
                    .and_then(name_and_version)
                    .is_some_and(|(name, _)| packages.iter().any(|spec| spec_name(spec) == name))
        })
        .filter_map(|l| l.target)
        .filter(|t| !t.kind.iter().any(|k| k == "custom-build"))
        .filter(|t| bin.is_none_or(|wanted| t.name == wanted && t.kind.iter().any(|k| k == "bin")))
        .filter_map(|t| t.src_path)
        .last()
        .ok_or(Error::NoRootSource)
}

/// The linker's output as rustc reports it (`linker stderr: ...` / `linker stdout: ...`),
/// one diagnostic per line block.
///
/// Apple's `ld` prints the reference chains on stderr, lld on stdout.
#[must_use]
pub fn linker_messages(output: &str) -> String {
    let blocks: Vec<String> = lines(output)
        .filter(|l| l.reason == "compiler-message")
        .filter_map(|l| l.message)
        .filter(|m| m.code.as_ref().is_some_and(|c| c.code == "linker_messages"))
        .map(|m| m.message)
        .filter(|m| m.starts_with("linker stderr:") || m.starts_with("linker stdout:"))
        .collect();
    blocks.join("\n")
}

/// The rendered text of every error diagnostic.
#[must_use]
pub fn rendered_errors(output: &str) -> String {
    let errors: Vec<String> = lines(output)
        .filter(|l| l.reason == "compiler-message")
        .filter_map(|l| l.message)
        .filter(|m| m.level.as_deref() == Some("error"))
        .map(|m| m.rendered.unwrap_or(m.message))
        .collect();
    errors.join("\n")
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    const LIB: &str = r#"{"reason":"compiler-artifact","package_id":"path+file:///t/dep#0.1.0","target":{"name":"dep","kind":["lib"]},"executable":null}"#;
    const APP: &str = r#"{"reason":"compiler-artifact","package_id":"path+file:///t/app#0.1.0","target":{"name":"app","kind":["bin"]},"executable":"/t/release/app"}"#;
    const TOOL: &str = r#"{"reason":"compiler-artifact","package_id":"path+file:///t/app#0.1.0","target":{"name":"tool","kind":["bin"]},"executable":"/t/release/tool"}"#;

    #[test]
    fn finds_the_only_binary_ignoring_libraries_and_noise() {
        let output = format!("{LIB}\nnot json at all\n{APP}\n{{\"reason\":\"build-finished\"}}\n");

        assert_eq!(
            binary(&output, None).unwrap(),
            Binary {
                name: "app".to_owned(),
                path: PathBuf::from("/t/release/app"),
                package_id: "path+file:///t/app#0.1.0".to_owned(),
            }
        );
    }

    #[test]
    fn picks_the_named_binary_among_several() {
        let output = format!("{APP}\n{TOOL}\n");

        assert_eq!(
            binary(&output, Some("tool")).unwrap().path,
            PathBuf::from("/t/release/tool")
        );
    }

    #[test]
    fn several_binaries_without_a_choice_are_rejected() {
        let output = format!("{APP}\n{TOOL}\n");

        assert_eq!(
            binary(&output, None).unwrap_err(),
            Error::SeveralBinaries("app, tool".to_owned())
        );
    }

    #[test]
    fn no_binary_is_an_error() {
        assert_eq!(binary(LIB, None).unwrap_err(), Error::NoBinary);
        assert_eq!(
            binary(&format!("{APP}\n"), Some("other")).unwrap_err(),
            Error::NoBinary
        );
    }

    fn artifact(package: &str, name: &str, kind: &str, src: &str, fresh: bool) -> String {
        format!(
            r#"{{"reason":"compiler-artifact","package_id":"path+file:///t/{package}#0.1.0","target":{{"name":"{name}","kind":["{kind}"],"src_path":"{src}"}},"fresh":{fresh}}}"#
        )
    }

    #[test]
    fn counts_the_units_that_were_up_to_date() {
        let output = format!(
            "{}\n{}\n{}\n",
            artifact("dep", "dep", "lib", "/t/dep/src/lib.rs", true),
            artifact("app", "app", "bin", "/t/app/src/main.rs", false),
            r#"{"reason":"build-finished","success":true}"#,
        );

        assert_eq!(fresh_units(&output), 1);
    }

    #[test]
    fn the_root_source_is_the_last_target_built_not_its_build_script() {
        let output = format!(
            "{}\n{}\n{}\n",
            artifact("dep", "dep", "lib", "/t/dep/src/lib.rs", true),
            artifact("app", "app", "bin", "/t/app/src/main.rs", false),
            artifact(
                "app",
                "build-script-build",
                "custom-build",
                "/t/app/build.rs",
                false
            ),
        );

        assert_eq!(
            root_source(&output, &[], None).unwrap(),
            PathBuf::from("/t/app/src/main.rs")
        );
    }

    #[test]
    fn the_root_source_can_be_narrowed_to_packages_and_a_binary() {
        let output = format!(
            "{}\n{}\n{}\n",
            artifact("a", "a", "lib", "/t/a/src/lib.rs", false),
            artifact("b", "tool", "bin", "/t/b/src/main.rs", false),
            artifact("b", "other", "bin", "/t/b/src/bin/other.rs", false),
        );

        let by_package = root_source(&output, &["a".to_owned()], None).unwrap();
        let by_bin = root_source(&output, &[], Some("tool")).unwrap();

        assert_eq!(by_package, PathBuf::from("/t/a/src/lib.rs"));
        assert_eq!(by_bin, PathBuf::from("/t/b/src/main.rs"));
    }

    #[test]
    fn a_package_spec_with_a_version_selects_by_its_name() {
        let output = format!(
            "{}\n{}\n",
            artifact("a", "a", "lib", "/t/a/src/lib.rs", false),
            artifact("b", "b", "lib", "/t/b/src/lib.rs", false),
        );

        let found = root_source(&output, &["a@0.1.0".to_owned()], None).unwrap();

        assert_eq!(found, PathBuf::from("/t/a/src/lib.rs"));
    }

    #[test]
    fn no_target_to_touch_is_an_error() {
        let output = artifact("a", "a", "lib", "/t/a/src/lib.rs", false);

        assert_eq!(
            root_source(&output, &["z".to_owned()], None).unwrap_err(),
            Error::NoRootSource
        );
        assert_eq!(root_source("", &[], None).unwrap_err(), Error::NoRootSource);
    }

    #[test]
    fn built_units_include_fresh_ones_with_sorted_features() {
        let output = concat!(
            r#"{"reason":"compiler-artifact","package_id":"path+file:///t/dep#0.1.0","target":{"name":"dep","kind":["lib"]},"features":[],"fresh":true}"#,
            "\n",
            r#"{"reason":"compiler-artifact","package_id":"registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0","target":{"name":"serde","kind":["lib"]},"features":["std","derive"],"fresh":false}"#,
            "\n",
            r#"{"reason":"compiler-artifact","package_id":"path+file:///t/app#my-app@0.1.0","target":{"name":"my_app","kind":["bin"]},"features":["b","a","a"]}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
            "\n",
        );

        let units = built_units(output);

        let shown: Vec<String> = units
            .iter()
            .map(|u| format!("{} {} {:?}", u.name, u.version, u.features))
            .collect();
        assert_eq!(
            shown,
            [
                "dep 0.1.0 []",
                r#"my-app 0.1.0 ["a", "b"]"#,
                r#"serde 1.0.0 ["derive", "std"]"#
            ]
        );
    }

    #[test]
    fn built_units_read_the_pre_1_77_package_id_form() {
        let output = r#"{"reason":"compiler-artifact","package_id":"dep 0.2.0 (path+file:///t/dep)","target":{"name":"dep","kind":["lib"]},"features":[]}"#;

        let units = built_units(output);

        assert_eq!(units.len(), 1);
        assert_eq!(units.first().map(|u| u.name.as_str()), Some("dep"));
        assert_eq!(units.first().map(|u| u.version.as_str()), Some("0.2.0"));
    }

    #[test]
    fn built_units_of_one_package_with_different_features_stay_apart() {
        let lib = |features: &str| {
            format!(
                r#"{{"reason":"compiler-artifact","package_id":"path+file:///t/dep#0.1.0","target":{{"name":"dep","kind":["lib"]}},"features":[{features}]}}"#
            )
        };
        let output = format!("{}\n{}\n{}\n", lib(""), lib(r#""x""#), lib(""));

        assert_eq!(built_units(&output).len(), 2);
    }

    #[test]
    fn collects_linker_stderr_and_stdout_blocks_each_on_its_own_line() {
        let output = concat!(
            r#"{"reason":"compiler-message","message":{"code":{"code":"unused_variables"},"message":"unused","level":"warning"}}"#,
            "\n",
            r#"{"reason":"compiler-message","message":{"code":{"code":"linker_messages"},"message":"linker stderr: a from x.o\nb from x.o","level":"warning"}}"#,
            "\n",
            r#"{"reason":"compiler-message","message":{"code":{"code":"linker_messages"},"message":"linker stdout: /usr/lib/libSystem.tbd","level":"warning"}}"#,
            "\n",
            r#"{"reason":"compiler-message","message":{"code":{"code":"linker_messages"},"message":"linker stderr: c from x.o","level":"warning"}}"#,
            "\n",
        );

        assert_eq!(
            linker_messages(output),
            "linker stderr: a from x.o\nb from x.o\nlinker stdout: /usr/lib/libSystem.tbd\nlinker stderr: c from x.o"
        );
    }

    #[test]
    fn collects_the_rendered_text_of_errors_only() {
        let output = concat!(
            r#"{"reason":"compiler-message","message":{"code":null,"message":"mismatched types","level":"error","rendered":"error[E0308]: mismatched types\n"}}"#,
            "\n",
            r#"{"reason":"compiler-message","message":{"code":null,"message":"just a warning","level":"warning","rendered":"warning: just a warning\n"}}"#,
            "\n",
        );

        assert_eq!(rendered_errors(output), "error[E0308]: mismatched types\n");
    }
}
