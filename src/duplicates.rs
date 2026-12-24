//! Finds crates that the build contains in more than one version, and who pulls each in.
//!
//! Sizes cannot be told apart per version (symbols carry no version, see
//! `breakdown::Breakdown::ambiguous_crates`), so only the dependency structure is judged here.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::dep_graph::{DepGraph, Package};
use crate::kinds::KindSeconds;

/// Why no size is given per version: shown with every rendering so nobody reads a missing
/// number as zero.
pub const SIZE_NOTE: &str = "Binary size is not split by version: symbols carry no version, so it cannot be attributed (`report` leaves these crates unattributed).";

/// Caveat for every time shown: compile times are wall-clock sums, not build-time reductions.
pub const TIME_NOTE: &str = "Times are wall-clock sums of one clean build, and units compile in parallel, so unifying shortens the build by less than the sum. A saving also leaves out packages the highest version may need that the older one did not.";

/// Whether a version could be replaced by the one the others are unified onto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unify {
    /// The version the others would move to: the highest one.
    Target,
    /// Semver-compatible with the target: `cargo update -p <crate>@<version> --precise <target>`
    /// can move it without editing a manifest.
    Compatible,
    /// Not compatible with the target: its dependents must move to a newer requirement.
    NeedsBump,
}

/// What disappears from the build when some versions are dropped.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Saving {
    /// Wall-clock compile time of the packages that go; they overlap in a parallel build, so
    /// this is a guide rather than the time the build gets shorter by.
    pub seconds: f64,
    /// How many packages go: the versions themselves and everything only they keep alive.
    pub crates: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VersionTime {
    /// Compile time of this version alone.
    pub seconds: f64,
    /// What dropping this version saves; `None` for the target, which stays.
    pub saving: Option<Saving>,
    /// How much of `seconds` is build script and proc-macro work; set by
    /// [`Duplicates::add_kinds`].
    pub kinds: Option<KindSeconds>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VersionUse {
    pub package: Package,
    /// Packages that depend on this version directly.
    pub parents: Vec<Package>,
    /// A shortest chain from a queried package down to this version (both ends included).
    pub path: Vec<Package>,
    pub unify: Unify,
    /// Set by [`Duplicates::add_times`].
    pub time: Option<VersionTime>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DuplicateCrate {
    pub name: String,
    /// Lowest version first; the last one is the unification target.
    pub versions: Vec<VersionUse>,
    /// What unifying this crate saves. Set by [`Duplicates::add_times`].
    pub saving: Option<Saving>,
}

impl DuplicateCrate {
    /// How many packages disappear if every version moves onto the target.
    #[must_use]
    pub fn extra_versions(&self) -> usize {
        self.versions.len().saturating_sub(1)
    }

    /// The version the others would be unified onto.
    #[must_use]
    pub fn target(&self) -> Option<&Package> {
        self.versions.last().map(|v| &v.package)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Duplicates {
    /// Most versions first, then by name; after [`Duplicates::add_times`] the biggest saving
    /// first.
    pub crates: Vec<DuplicateCrate>,
    /// What unifying every crate saves. Set by [`Duplicates::add_times`].
    pub saving: Option<Saving>,
}

impl Duplicates {
    /// How many packages disappear if every crate is unified.
    #[must_use]
    pub fn extra_versions(&self) -> usize {
        self.crates.iter().map(DuplicateCrate::extra_versions).sum()
    }
}

impl Duplicates {
    /// Adds compile times and the saving of unifying, given `graph` (the one searched) and the
    /// compile time of a package (0 when the build did not compile it).
    ///
    /// Dropping a version drops its own time plus that of every package only it keeps alive,
    /// found by walking the graph from the roots without it. Versions dropped together (per
    /// crate, and overall) are walked once, so what two of them share is not counted twice.
    /// The target may need packages the old version did not; those are not subtracted.
    pub fn add_times(&mut self, graph: &DepGraph, seconds_of: impl Fn(&Package) -> f64) {
        let saving_of = |dropped: &BTreeSet<&Package>| saving(graph, dropped, &seconds_of);
        let per_crate: Vec<_> = self
            .crates
            .iter()
            .map(|krate| {
                let dropped: Vec<&Package> = krate
                    .versions
                    .iter()
                    .filter(|v| v.unify != Unify::Target)
                    .map(|v| &v.package)
                    .collect();
                let each: Vec<Option<Saving>> = krate
                    .versions
                    .iter()
                    .map(|v| {
                        (v.unify != Unify::Target).then(|| saving_of(&BTreeSet::from([&v.package])))
                    })
                    .collect();
                (each, saving_of(&dropped.into_iter().collect()))
            })
            .collect();
        let everything: BTreeSet<&Package> = self
            .crates
            .iter()
            .flat_map(|c| &c.versions)
            .filter(|v| v.unify != Unify::Target)
            .map(|v| &v.package)
            .collect();
        let total = saving_of(&everything);

        for (krate, (each, crate_saving)) in self.crates.iter_mut().zip(per_crate) {
            for (version, version_saving) in krate.versions.iter_mut().zip(each) {
                version.time = Some(VersionTime {
                    seconds: seconds_of(&version.package),
                    saving: version_saving,
                    kinds: None,
                });
            }
            krate.saving = Some(crate_saving);
        }
        self.saving = Some(total);
        // `sort_by` is stable, so ties keep the order of `find`.
        self.crates.sort_by(|a, b| {
            let seconds = |c: &DuplicateCrate| c.saving.map_or(0.0, |s| s.seconds);
            seconds(b).total_cmp(&seconds(a))
        });
    }
}

impl Duplicates {
    /// Splits each version's compile time (see [`Duplicates::add_times`], which must run first)
    /// into its build script and proc-macro parts. The saving of dropping a version is left as
    /// one number: the split would need the reachability walk repeated per kind.
    pub fn add_kinds(&mut self, kind_of: impl Fn(&Package) -> KindSeconds) {
        for version in self.crates.iter_mut().flat_map(|c| &mut c.versions) {
            if let Some(time) = &mut version.time {
                time.kinds = Some(kind_of(&version.package));
            }
        }
    }
}

/// Everything reachable from the roots of `graph` without passing through `dropped`.
fn reachable<'a>(graph: &'a DepGraph, dropped: &BTreeSet<&Package>) -> BTreeSet<&'a Package> {
    let mut seen = BTreeSet::new();
    let mut pending: Vec<&Package> = graph
        .roots()
        .iter()
        .filter(|root| !dropped.contains(root))
        .collect();
    while let Some(next) = pending.pop() {
        if seen.insert(next) {
            pending.extend(graph.children(next).iter().filter(|c| !dropped.contains(c)));
        }
    }
    seen
}

fn saving(
    graph: &DepGraph,
    dropped: &BTreeSet<&Package>,
    seconds_of: &impl Fn(&Package) -> f64,
) -> Saving {
    let before = reachable(graph, &BTreeSet::new());
    let after = reachable(graph, dropped);
    let gone: Vec<&Package> = before.difference(&after).copied().collect();
    // Summing from `0.0` (not `Iterator::sum`, which starts at -0.0) keeps `-0.00` out of output.
    let mut seconds = 0.0;
    for package in &gone {
        seconds += seconds_of(package);
    }
    Saving {
        seconds,
        crates: gone.len(),
    }
}

/// Every crate of `graph` that appears in several versions (or from several sources).
#[must_use]
pub fn find(graph: &DepGraph) -> Duplicates {
    let packages = graph.packages();
    let mut by_name: BTreeMap<&str, Vec<&Package>> = BTreeMap::new();
    for package in &packages {
        by_name.entry(&package.name).or_default().push(package);
    }
    by_name.retain(|_, versions| versions.len() > 1);
    if by_name.is_empty() {
        return Duplicates::default();
    }

    let mut parents: BTreeMap<&Package, Vec<&Package>> = BTreeMap::new();
    for package in &packages {
        for child in graph.children(package) {
            parents.entry(child).or_default().push(package);
        }
    }
    let came_from = shortest_paths(graph);

    let mut crates: Vec<DuplicateCrate> = by_name
        .into_iter()
        .map(|(name, mut versions)| {
            versions.sort_by(|a, b| compare(&a.version, &b.version).then_with(|| a.cmp(b)));
            let target = versions.last().map(|p| p.version.clone());
            let last = versions.len().saturating_sub(1);
            let versions = versions
                .into_iter()
                .enumerate()
                .map(|(index, package)| {
                    let unify = if index == last {
                        Unify::Target
                    } else if target
                        .as_deref()
                        .is_some_and(|t| compatible(&package.version, t))
                    {
                        Unify::Compatible
                    } else {
                        Unify::NeedsBump
                    };
                    VersionUse {
                        package: package.clone(),
                        parents: parents
                            .get(package)
                            .map(|found| found.iter().map(|p| (*p).clone()).collect())
                            .unwrap_or_default(),
                        path: path_to(&came_from, package),
                        unify,
                        time: None,
                    }
                })
                .collect();
            DuplicateCrate {
                name: name.to_owned(),
                versions,
                saving: None,
            }
        })
        .collect();
    crates.sort_by(|a, b| {
        b.versions
            .len()
            .cmp(&a.versions.len())
            .then_with(|| a.name.cmp(&b.name))
    });
    Duplicates {
        crates,
        saving: None,
    }
}

/// For every package, the package before it on a shortest path from a root (breadth first).
fn shortest_paths(graph: &DepGraph) -> BTreeMap<&Package, Option<&Package>> {
    let mut came_from: BTreeMap<&Package, Option<&Package>> = BTreeMap::new();
    let mut queue: VecDeque<&Package> = VecDeque::new();
    for root in graph.roots() {
        if came_from.insert(root, None).is_none() {
            queue.push_back(root);
        }
    }
    while let Some(package) = queue.pop_front() {
        for child in graph.children(package) {
            if !came_from.contains_key(child) {
                came_from.insert(child, Some(package));
                queue.push_back(child);
            }
        }
    }
    came_from
}

fn path_to(came_from: &BTreeMap<&Package, Option<&Package>>, package: &Package) -> Vec<Package> {
    let mut path = vec![package.clone()];
    let mut current = package;
    while let Some(Some(previous)) = came_from.get(current) {
        path.push((*previous).clone());
        current = previous;
    }
    path.reverse();
    path
}

/// `major.minor.patch[-pre][+build]`; cargo only resolves versions of this shape.
#[derive(Debug, PartialEq, Eq)]
struct Semver<'a> {
    core: (u64, u64, u64),
    pre: Option<&'a str>,
}

impl<'a> Semver<'a> {
    fn parse(version: &'a str) -> Option<Self> {
        let without_build = version.split('+').next()?;
        let (core, pre) = match without_build.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (without_build, None),
        };
        let mut numbers = core.split('.').map(|n| n.parse::<u64>().ok());
        let parsed = (numbers.next()??, numbers.next()??, numbers.next()??);
        numbers
            .next()
            .is_none()
            .then_some(Self { core: parsed, pre })
    }
}

impl Ord for Semver<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| {
            // A pre-release sorts before the release it leads up to.
            match (self.pre, other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            }
        })
    }
}

impl PartialOrd for Semver<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Orders versions; text that is not a version sorts first, by its text.
fn compare(a: &str, b: &str) -> Ordering {
    match (Semver::parse(a), Semver::parse(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => a.cmp(b),
    }
}

/// Cargo's caret rule: versions are compatible while the leftmost non-zero component is equal.
///
/// A pre-release never counts: whether one can be replaced depends on the requirement written
/// in a manifest, which is not visible here, so it is reported as needing a bump.
fn compatible(a: &str, b: &str) -> bool {
    let (Some(a), Some(b)) = (Semver::parse(a), Semver::parse(b)) else {
        return false;
    };
    if a.pre.is_some() || b.pre.is_some() {
        return false;
    }
    let ((a_major, a_minor, a_patch), (b_major, b_minor, b_patch)) = (a.core, b.core);
    if a_major != b_major {
        false
    } else if a_major > 0 {
        true
    } else if a_minor != b_minor {
        false
    } else {
        a_minor > 0 || a_patch == b_patch
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::dep_graph::parse;

    fn names(packages: &[Package]) -> Vec<String> {
        packages.iter().map(ToString::to_string).collect()
    }

    fn found(tree: &str) -> Duplicates {
        find(&parse(tree).unwrap())
    }

    #[test]
    fn a_graph_without_repeats_has_no_duplicates() {
        let result = found("0app v0.1.0\n1a v1.0.0\n1b v1.0.0\n2a v1.0.0 (*)\n");

        assert_eq!(result, Duplicates::default());
    }

    #[test]
    fn two_versions_list_each_with_its_direct_parent() {
        let result = found("0app v0.1.0\n1a v1.0.0\n2x v1.0.0\n1b v1.0.0\n2x v2.0.0\n");

        assert_eq!(result.crates.len(), 1);
        let x = result.crates.first().unwrap();
        assert_eq!(x.name, "x");
        let seen: Vec<_> = x
            .versions
            .iter()
            .map(|v| (v.package.to_string(), names(&v.parents), v.unify))
            .collect();
        assert_eq!(
            seen,
            vec![
                (
                    "x v1.0.0".to_owned(),
                    vec!["a v1.0.0".to_owned()],
                    Unify::NeedsBump
                ),
                (
                    "x v2.0.0".to_owned(),
                    vec!["b v1.0.0".to_owned()],
                    Unify::Target
                ),
            ]
        );
        assert_eq!(x.extra_versions(), 1);
        assert_eq!(x.target().unwrap().to_string(), "x v2.0.0");
    }

    #[test]
    fn a_version_reached_twice_lists_every_parent_once() {
        let tree =
            "0app v0.1.0\n1a v1.0.0\n2x v1.0.0\n1b v1.0.0\n2x v1.0.0 (*)\n1c v1.0.0\n2x v2.0.0\n";

        let result = found(tree);

        let old = result.crates.first().unwrap().versions.first().unwrap();
        assert_eq!(names(&old.parents), ["a v1.0.0", "b v1.0.0"]);
    }

    #[test]
    fn the_path_runs_from_a_root_through_the_shortest_chain() {
        let tree =
            "0app v0.1.0\n1a v1.0.0\n2m v1.0.0\n3x v1.0.0\n1x v1.0.0 (*)\n1b v1.0.0\n2x v2.0.0\n";

        let result = found(tree);

        let old = result.crates.first().unwrap().versions.first().unwrap();
        assert_eq!(names(&old.path), ["app v0.1.0", "x v1.0.0"]);
    }

    #[test]
    fn workspace_members_are_separate_roots() {
        let result = found("0m1 v0.1.0\n1x v1.0.0\n0m2 v0.1.0\n1x v1.1.0\n");

        let x = result.crates.first().unwrap();
        let paths: Vec<_> = x.versions.iter().map(|v| names(&v.path)).collect();
        assert_eq!(
            paths,
            vec![
                vec!["m1 v0.1.0".to_owned(), "x v1.0.0".to_owned()],
                vec!["m2 v0.1.0".to_owned(), "x v1.1.0".to_owned()],
            ]
        );
    }

    #[test]
    fn a_root_that_is_itself_repeated_has_no_parent() {
        let result = found("0x v1.0.0\n0app v0.1.0\n1x v2.0.0\n");

        let old = result.crates.first().unwrap().versions.first().unwrap();
        assert_eq!(names(&old.parents), Vec::<String>::new());
        assert_eq!(names(&old.path), ["x v1.0.0"]);
    }

    #[test]
    fn versions_are_ordered_by_semver_not_by_text() {
        let result = found("0app v0.1.0\n1x v1.10.0\n1x v1.9.0\n1x v1.2.0\n");

        let order: Vec<_> = result
            .crates
            .first()
            .unwrap()
            .versions
            .iter()
            .map(|v| v.package.version.clone())
            .collect();
        assert_eq!(order, ["1.2.0", "1.9.0", "1.10.0"]);
    }

    #[test]
    fn crates_with_more_versions_come_first_then_by_name() {
        let tree = "0app v0.1.0\n1b v1.0.0\n1b v2.0.0\n1a v1.0.0\n1a v2.0.0\n1c v1.0.0\n1c v2.0.0\n1c v3.0.0\n";

        let result = found(tree);

        let order: Vec<_> = result.crates.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(order, ["c", "a", "b"]);
        assert_eq!(result.extra_versions(), 4);
    }

    #[test]
    fn same_version_from_two_sources_is_still_reported() {
        let result = found("0app v0.1.0\n1x v1.0.0 (/p/a)\n1x v1.0.0 (/p/b)\n");

        let x = result.crates.first().unwrap();
        assert_eq!(x.versions.len(), 2);
        assert!(x.versions.iter().any(|v| v.unify == Unify::Compatible));
    }

    #[test]
    fn caret_compatibility() {
        let cases = [
            ("1.0.5", "1.0.9", true),
            ("1.2.0", "1.10.0", true),
            ("1.9.0", "2.0.0", false),
            ("0.3.1", "0.3.9", true),
            ("0.3.9", "0.4.0", false),
            // Below 0.1 even the patch number breaks compatibility.
            ("0.0.1", "0.0.2", false),
            ("0.0.2", "0.0.2", true),
            ("0.0.1", "0.1.0", false),
            ("1.0.0+a", "1.0.1+b", true),
            // Pre-releases depend on a requirement we cannot see: never claimed compatible.
            ("1.0.0-rc.1", "1.0.0", false),
            ("1.0.0-rc.1", "1.0.0-rc.2", false),
            ("1.0.0", "1.1.0-alpha", false),
            ("not-a-version", "1.0.0", false),
        ];
        for (a, b, expected) in cases {
            assert_eq!(compatible(a, b), expected, "{a} vs {b}");
        }
    }

    #[test]
    fn a_release_outranks_its_pre_release_and_becomes_the_target() {
        let result = found("0app v0.1.0\n1x v1.0.0-rc.1\n1x v1.0.0\n1x v0.9.0\n");

        let order: Vec<_> = result
            .crates
            .first()
            .unwrap()
            .versions
            .iter()
            .map(|v| (v.package.version.as_str(), v.unify))
            .collect();
        assert_eq!(
            order,
            [
                ("0.9.0", Unify::NeedsBump),
                ("1.0.0-rc.1", Unify::NeedsBump),
                ("1.0.0", Unify::Target),
            ]
        );
    }

    #[test]
    fn unparsable_versions_sort_first_and_need_a_bump() {
        let result = found("0app v0.1.0\n1x v1.0\n1x v1.0.0\n");

        let x = result.crates.first().unwrap();
        assert_eq!(x.versions.first().unwrap().unify, Unify::NeedsBump);
        assert_eq!(x.target().unwrap().version, "1.0.0");
    }

    #[test]
    fn compatible_versions_are_marked_unless_they_cross_a_boundary() {
        let result = found("0app v0.1.0\n1x v1.0.5\n1x v1.0.9\n1x v0.9.0\n");

        let seen: Vec<_> = result
            .crates
            .first()
            .unwrap()
            .versions
            .iter()
            .map(|v| (v.package.version.as_str(), v.unify))
            .collect();
        assert_eq!(
            seen,
            [
                ("0.9.0", Unify::NeedsBump),
                ("1.0.5", Unify::Compatible),
                ("1.0.9", Unify::Target),
            ]
        );
    }

    /// 1s per package, except where `Name:secs` says otherwise.
    fn timed(tree: &str, secs: &[(&str, f64)]) -> Duplicates {
        let graph = parse(tree).unwrap();
        let mut result = find(&graph);
        result.add_times(&graph, |p| {
            secs.iter()
                .find(|(name, _)| *name == p.to_string())
                .map_or(1.0, |(_, s)| *s)
        });
        result
    }

    fn saving_of(version: &VersionUse) -> Option<(f64, usize)> {
        version
            .time
            .and_then(|t| t.saving)
            .map(|s| (s.seconds, s.crates))
    }

    #[test]
    fn each_version_gets_its_own_time_and_the_target_saves_nothing() {
        let result = timed(
            "0app v0.1.0\n1a v1.0.0\n2x v1.0.0\n1b v1.0.0\n2x v2.0.0\n",
            &[("x v1.0.0", 2.5), ("x v2.0.0", 4.0)],
        );

        let versions = &result.crates.first().unwrap().versions;
        let seen: Vec<_> = versions.iter().map(|v| v.time.unwrap().seconds).collect();
        assert_eq!(seen, [2.5, 4.0]);
        assert_eq!(saving_of(versions.first().unwrap()), Some((2.5, 1)));
        assert_eq!(saving_of(versions.last().unwrap()), None);
    }

    #[test]
    fn dropping_a_version_also_drops_what_only_it_keeps_alive() {
        let tree = "0app v0.1.0\n1a v1.0.0\n2x v1.0.0\n3old v1.0.0\n3shared v1.0.0\n1b v1.0.0\n2x v2.0.0\n3shared v1.0.0 (*)\n";

        let result = timed(tree, &[("x v1.0.0", 2.0), ("old v1.0.0", 3.0)]);

        let old = result.crates.first().unwrap().versions.first().unwrap();
        // x (2s) and old (3s) go; shared is still used by the target.
        assert_eq!(saving_of(old), Some((5.0, 2)));
    }

    #[test]
    fn what_two_dropped_versions_share_is_counted_once_per_crate_and_overall() {
        let tree = "0app v0.1.0\n1a v1.0.0\n2x v1.0.0\n3only v1.0.0\n1b v1.0.0\n2x v1.1.0\n3only v1.0.0 (*)\n1c v1.0.0\n2x v2.0.0\n";

        let result = timed(tree, &[]);

        let x = result.crates.first().unwrap();
        // Alone, neither old version frees `only`: the other still uses it.
        assert_eq!(saving_of(x.versions.first().unwrap()), Some((1.0, 1)));
        assert_eq!(saving_of(x.versions.get(1).unwrap()), Some((1.0, 1)));
        // Together they free x 1.0, x 1.1 and `only`, once.
        let crate_saving = x.saving.unwrap();
        assert_eq!((crate_saving.seconds, crate_saving.crates), (3.0, 3));
        assert_eq!(result.saving, x.saving);
    }

    #[test]
    fn the_overall_saving_does_not_count_a_package_two_crates_share() {
        let tree = "0app v0.1.0\n1a v1.0.0\n2x v1.0.0\n3only v1.0.0\n2y v1.0.0\n3only v1.0.0 (*)\n1b v1.0.0\n2x v2.0.0\n2y v2.0.0\n";

        let result = timed(tree, &[]);

        for krate in &result.crates {
            assert_eq!(krate.saving.unwrap().crates, 1, "{}", krate.name);
        }
        // x 1.0, y 1.0 and, because both go, `only` too.
        assert_eq!(result.saving.unwrap().crates, 3);
    }

    #[test]
    fn the_biggest_saving_comes_first_once_times_are_known() {
        let tree = "0app v0.1.0\n1a v1.0.0\n1a v2.0.0\n1z v1.0.0\n1z v2.0.0\n";

        let result = timed(tree, &[("z v1.0.0", 9.0)]);

        let order: Vec<_> = result.crates.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(order, ["z", "a"]);
    }

    #[test]
    fn a_package_the_build_did_not_compile_costs_nothing_but_still_counts_as_a_crate() {
        let result = timed("0app v0.1.0\n1x v1.0.0\n1x v2.0.0\n", &[("x v1.0.0", 0.0)]);

        let old = result.crates.first().unwrap().versions.first().unwrap();
        assert_eq!(saving_of(old), Some((0.0, 1)));
    }

    #[test]
    fn nothing_is_timed_until_asked() {
        let result = found("0app v0.1.0\n1x v1.0.0\n1x v2.0.0\n");

        assert_eq!(result.saving, None);
        assert!(result.crates.iter().all(|c| c.saving.is_none()));
        assert!(
            result
                .crates
                .iter()
                .flat_map(|c| &c.versions)
                .all(|v| v.time.is_none())
        );
    }
}
