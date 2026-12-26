//! Results of running a per-package command over every member of a workspace.
//!
//! The members are processed one after the other and kept apart: a feature of one member
//! says nothing about the same-named feature of another.

/// What became of one member.
#[derive(Debug, PartialEq, Eq)]
pub enum Status<T> {
    Done(T),
    /// Left out, with the reason.
    Skipped(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Member<T> {
    pub package: String,
    pub status: Status<T>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Workspace<T> {
    pub members: Vec<Member<T>>,
}

impl<T> Workspace<T> {
    /// Applies `f` to every member that was not skipped.
    #[must_use]
    pub fn map<U>(self, mut f: impl FnMut(T) -> U) -> Workspace<U> {
        Workspace {
            members: self
                .members
                .into_iter()
                .map(|member| Member {
                    package: member.package,
                    status: match member.status {
                        Status::Done(value) => Status::Done(f(value)),
                        Status::Skipped(reason) => Status::Skipped(reason),
                    },
                })
                .collect(),
        }
    }

    /// Like [`Self::map`], stopping at the first failure; `f` is told the member's package.
    ///
    /// # Errors
    /// Fails with the first error `f` returns.
    pub fn try_map<U, E>(
        self,
        mut f: impl FnMut(&str, T) -> Result<U, E>,
    ) -> Result<Workspace<U>, E> {
        let mut members = Vec::with_capacity(self.members.len());
        for member in self.members {
            let status = match member.status {
                Status::Done(value) => Status::Done(f(&member.package, value)?),
                Status::Skipped(reason) => Status::Skipped(reason),
            };
            members.push(Member {
                package: member.package,
                status,
            });
        }
        Ok(Workspace { members })
    }
}

/// Why `report` leaves a member out, given the binaries it builds; `None` when it can be
/// reported. A member without a binary still has a time report, so it is only left out when
/// the options ask for a size view; one with several needs `--bin`, which cannot be given
/// per member.
#[must_use]
pub fn report_skip(bins: &[String], needs_binary: bool) -> Option<String> {
    match bins {
        [] if needs_binary => Some(
            "builds no binary, which `--by module`, `--by file`, `--by section` and `--duplicates` need".to_owned(),
        ),
        [] | [_] => None,
        several => Some(format!(
            "builds several binaries ({}); report it alone with `-p` and `--bin`",
            several.join(", ")
        )),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn a_member_without_a_binary_is_reported_unless_a_size_view_needs_one() {
        assert_eq!(report_skip(&[], false), None);
        assert!(report_skip(&[], true).is_some_and(|reason| reason.contains("builds no binary")));
    }

    #[test]
    fn a_member_with_one_binary_is_always_reported() {
        assert_eq!(report_skip(&names(&["app"]), true), None);
        assert_eq!(report_skip(&names(&["app"]), false), None);
    }

    #[test]
    fn a_member_with_several_binaries_is_left_out_and_they_are_named() {
        let reason = report_skip(&names(&["a", "b"]), false).unwrap();

        assert!(
            reason.contains("(a, b)") && reason.contains("--bin"),
            "{reason}"
        );
    }

    fn sample() -> Workspace<u32> {
        Workspace {
            members: vec![
                Member {
                    package: "a".to_owned(),
                    status: Status::Done(1),
                },
                Member {
                    package: "b".to_owned(),
                    status: Status::Skipped("nothing".to_owned()),
                },
            ],
        }
    }

    #[test]
    fn map_changes_finished_members_and_keeps_skipped_ones() {
        let mapped = sample().map(|n| n.saturating_add(1));

        assert_eq!(
            mapped.members.first().map(|m| &m.status),
            Some(&Status::Done(2))
        );
        assert_eq!(
            mapped.members.get(1).map(|m| &m.status),
            Some(&Status::Skipped("nothing".to_owned()))
        );
    }

    #[test]
    fn try_map_passes_the_package_and_stops_at_the_first_error() {
        let mut seen = Vec::new();
        let result = sample().try_map(|package, n| {
            seen.push(package.to_owned());
            Err::<u32, _>(n)
        });

        assert_eq!(result, Err(1));
        assert_eq!(seen, vec!["a".to_owned()]);
    }
}
