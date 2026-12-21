//! Reads what we need out of `cargo --message-format json` output.

use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("no binary target was built")]
    NoBinary,
    #[error("several binaries were built ({0}); choose one with --bin")]
    SeveralBinaries(String),
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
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
