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

#[cfg(test)]
mod tests {
    use super::*;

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
