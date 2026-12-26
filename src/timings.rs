//! Reads the per-unit data that `cargo build --timings` embeds in its HTML report.

use std::fmt;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub index: usize,
    pub name: String,
    pub version: String,
    /// `build`-style compilation, or `run-custom-build` for a build script.
    pub mode: String,
    pub features: Vec<String>,
    /// What this unit builds, e.g. `build-script`, `build-script (run)` or `app "bin"`;
    /// empty for a plain library.
    pub target: String,
    /// Seconds since the build started.
    pub start: f64,
    /// Wall-clock seconds; units overlap, so these do not add up to the build time.
    pub duration: f64,
    /// Seconds spent in the compiler front end (parsing, type checking), when reported.
    pub frontend: Option<f64>,
    /// Compiler phases (e.g. `frontend`, `codegen`) in the order cargo reports them; empty
    /// for units that report none. Names come from cargo, so they are not interpreted here.
    pub sections: Vec<Section>,
    unblocks: Vec<usize>,
    unblocks_metadata: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub name: String,
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Timings {
    pub units: Vec<Unit>,
}

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("no `UNIT_DATA` found: not a `cargo build --timings` report?")]
    NoUnitData,
    #[error("unreadable `UNIT_DATA`: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Deserialize)]
struct RawSection {
    start: f64,
    end: f64,
}

#[derive(Deserialize)]
struct RawUnit {
    i: usize,
    name: String,
    version: String,
    mode: String,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    target: String,
    start: f64,
    duration: f64,
    #[serde(default)]
    unblocked_units: Vec<usize>,
    #[serde(default)]
    unblocked_rmeta_units: Vec<usize>,
    /// Absent or `null` for units that report no phases.
    sections: Option<Vec<(String, RawSection)>>,
}

impl RawUnit {
    fn section_len(&self, name: &str) -> Option<f64> {
        self.sections
            .iter()
            .flatten()
            .find(|(n, _)| n == name)
            .map(|(_, s)| s.end - s.start)
    }
}

impl From<RawUnit> for Unit {
    fn from(raw: RawUnit) -> Self {
        Self {
            frontend: raw.section_len("frontend"),
            sections: raw
                .sections
                .iter()
                .flatten()
                .map(|(name, s)| Section {
                    name: name.clone(),
                    seconds: s.end - s.start,
                })
                .collect(),
            target: raw.target.trim().to_owned(),
            index: raw.i,
            name: raw.name,
            version: raw.version,
            mode: raw.mode,
            features: raw.features,
            start: raw.start,
            duration: raw.duration,
            unblocks: raw.unblocked_units,
            unblocks_metadata: raw.unblocked_rmeta_units,
        }
    }
}

const MARKER: &str = "const UNIT_DATA = ";

/// Extracts the units from the HTML timing report.
///
/// # Errors
/// Fails when the report has no `UNIT_DATA` or it is not valid JSON.
pub fn parse(html: &str) -> Result<Timings, ParseError> {
    // The array is followed by more script text, so read one JSON value and stop.
    let (_, json) = html.split_once(MARKER).ok_or(ParseError::NoUnitData)?;
    let raw: Vec<RawUnit> = serde_json::Deserializer::from_str(json)
        .into_iter::<Vec<RawUnit>>()
        .next()
        .ok_or(ParseError::NoUnitData)??;
    Ok(Timings {
        units: raw.into_iter().map(Unit::from).collect(),
    })
}

/// How a unit releases one that was waiting for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Release {
    /// When the unit has finished.
    Done,
    /// When the unit's metadata is ready, i.e. its front end has finished.
    Metadata,
}

impl Unit {
    /// How this unit releases `target`, if `target` was waiting for it.
    pub(crate) fn release_of(&self, target: usize) -> Option<Release> {
        if self.unblocks.contains(&target) {
            Some(Release::Done)
        } else if self.unblocks_metadata.contains(&target) {
            Some(Release::Metadata)
        } else {
            None
        }
    }

    /// Seconds after the unit starts at which its metadata is ready.
    pub(crate) fn metadata_len(&self) -> f64 {
        self.frontend.unwrap_or(self.duration)
    }

    /// When `target` could start thanks to this unit, if it was waiting for it.
    fn ready_time_for(&self, target: usize) -> Option<f64> {
        self.release_of(target).map(|release| match release {
            Release::Done => self.end(),
            Release::Metadata => self.start + self.metadata_len(),
        })
    }

    pub(crate) fn end(&self) -> f64 {
        self.start + self.duration
    }
}

impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.target.is_empty() {
            write!(f, "{} v{}", self.name, self.version)
        } else {
            write!(f, "{} v{} @ {}", self.name, self.version, self.target)
        }
    }
}

impl Timings {
    /// The `top` slowest units, slowest first.
    #[must_use]
    pub fn slowest(&self, top: usize) -> Vec<&Unit> {
        let mut units: Vec<&Unit> = self.units.iter().collect();
        units.sort_by(|a, b| b.duration.total_cmp(&a.duration));
        units.truncate(top);
        units
    }

    /// The units on the critical path, first to last.
    #[must_use]
    pub fn critical_units(&self) -> Vec<&Unit> {
        self.critical_path()
            .iter()
            .filter_map(|i| self.unit(*i))
            .collect()
    }

    /// The unit with this report index.
    #[must_use]
    pub fn unit(&self, index: usize) -> Option<&Unit> {
        self.units.iter().find(|u| u.index == index)
    }

    /// How the units with these report indexes are shown, in order; unknown indexes are skipped.
    #[must_use]
    pub fn labels(&self, indexes: &[usize]) -> Vec<String> {
        indexes
            .iter()
            .filter_map(|i| self.unit(*i))
            .map(ToString::to_string)
            .collect()
    }

    /// Seconds from the start of the build until the last unit finished.
    #[must_use]
    pub fn total(&self) -> f64 {
        self.units.iter().map(Unit::end).fold(0.0, f64::max)
    }

    /// Indexes of the units on the longest dependency chain, first to last.
    ///
    /// Starts at the unit that finished last and repeatedly steps to the unit whose
    /// completion (or metadata) released the current one latest.
    #[must_use]
    pub fn critical_path(&self) -> Vec<usize> {
        let Some(last) = self.units.iter().max_by(|a, b| a.end().total_cmp(&b.end())) else {
            return Vec::new();
        };
        let mut path = vec![last.index];
        let mut current = last;
        while let Some(prev) = self
            .units
            .iter()
            .filter(|p| !path.contains(&p.index))
            .filter_map(|p| p.ready_time_for(current.index).map(|t| (t, p)))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, p)| p)
        {
            path.push(prev.index);
            current = prev;
        }
        path.reverse();
        path
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn report(units: &str) -> String {
        format!("<script>\nconst UNIT_DATA = [{units}];\nconst CONCURRENCY_DATA = [];\n</script>")
    }

    #[test]
    fn extracts_name_version_features_and_duration() {
        let html = report(
            r#"{"i":0,"name":"tokio","version":"1.55.0","mode":"todo","target":"",
                "features":["rt","net"],"start":0.5,"duration":2.25,
                "unblocked_units":[],"unblocked_rmeta_units":[],
                "sections":[["frontend",{"start":0.0,"end":1.5}],["codegen",{"start":1.5,"end":2.25}]]}"#,
        );

        let timings = parse(&html).unwrap();

        let unit = timings.units.first().unwrap();
        assert_eq!(unit.name, "tokio");
        assert_eq!(unit.version, "1.55.0");
        assert_eq!(unit.features, vec!["rt", "net"]);
        assert_eq!(unit.start.to_bits(), 0.5_f64.to_bits());
        assert_eq!(unit.duration.to_bits(), 2.25_f64.to_bits());
        assert_eq!(unit.frontend.unwrap().to_bits(), 1.5_f64.to_bits());
    }

    #[test]
    fn units_without_sections_are_accepted() {
        let html = report(
            r#"{"i":3,"name":"a","version":"0.1.0","mode":"run-custom-build","target":"",
                "features":[],"start":0.0,"duration":0.1,
                "unblocked_units":[],"unblocked_rmeta_units":[]}"#,
        );

        let timings = parse(&html).unwrap();

        let unit = timings.units.first().unwrap();
        assert_eq!(unit.index, 3);
        assert_eq!(unit.mode, "run-custom-build");
        assert!(unit.frontend.is_none());
    }

    #[test]
    fn null_sections_are_accepted() {
        // Real reports print `"sections": null` for some units (e.g. libc).
        let html = report(
            r#"{"i":0,"name":"libc","version":"0.2.0","mode":"todo","target":"","features":[],
                "start":0.0,"duration":0.1,"unblocked_units":[],"unblocked_rmeta_units":[],
                "sections":null}"#,
        );

        let timings = parse(&html).unwrap();

        assert!(timings.units.first().unwrap().frontend.is_none());
    }

    #[test]
    fn sections_keep_their_names_order_and_lengths() {
        let html = report(
            r#"{"i":0,"name":"a","version":"0.1.0","mode":"todo","target":"","features":[],
                "start":0.0,"duration":2.0,"unblocked_units":[],"unblocked_rmeta_units":[],
                "sections":[["frontend",{"start":0.0,"end":1.5}],["codegen",{"start":1.5,"end":2.0}]]}"#,
        );

        let unit = parse(&html).unwrap().units.remove(0);

        let names: Vec<&str> = unit.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["frontend", "codegen"]);
        assert_eq!(
            unit.sections.get(1).unwrap().seconds.to_bits(),
            0.5_f64.to_bits()
        );
    }

    #[test]
    fn null_or_absent_sections_give_an_empty_breakdown() {
        let html = report(
            r#"{"i":0,"name":"libc","version":"0.2.0","mode":"todo","target":"","features":[],
                "start":0.0,"duration":0.1,"unblocked_units":[],"unblocked_rmeta_units":[],"sections":null},
               {"i":1,"name":"b","version":"0.1.0","mode":"todo","target":"","features":[],
                "start":0.0,"duration":0.1,"unblocked_units":[],"unblocked_rmeta_units":[]}"#,
        );

        let timings = parse(&html).unwrap();

        assert!(timings.units.iter().all(|u| u.sections.is_empty()));
    }

    #[test]
    fn a_page_without_unit_data_is_rejected() {
        assert!(matches!(
            parse("<html></html>"),
            Err(ParseError::NoUnitData)
        ));
    }

    #[test]
    fn broken_json_is_rejected() {
        assert!(matches!(
            parse("const UNIT_DATA = [{;"),
            Err(ParseError::Json(_))
        ));
    }

    fn unit(
        i: usize,
        start: f64,
        duration: f64,
        unblocks: &[usize],
        rmeta: &[usize],
        frontend_end: f64,
    ) -> String {
        format!(
            r#"{{"i":{i},"name":"u{i}","version":"1.0.0","mode":"todo","target":"","features":[],
                "start":{start},"duration":{duration},
                "unblocked_units":{unblocks:?},"unblocked_rmeta_units":{rmeta:?},
                "sections":[["frontend",{{"start":0.0,"end":{frontend_end}}}]]}}"#
        )
    }

    #[test]
    fn critical_path_follows_the_latest_finishing_chain() {
        // 0 -> {1 (long), 2 (short)} -> 3 starts after 1 finishes.
        let units = [
            unit(0, 0.0, 1.0, &[1, 2], &[], 1.0),
            unit(1, 1.0, 2.0, &[3], &[], 2.0),
            unit(2, 1.0, 0.5, &[3], &[], 0.5),
            unit(3, 3.0, 1.0, &[], &[], 1.0),
        ]
        .join(",");

        let timings = parse(&report(&units)).unwrap();

        assert_eq!(timings.critical_path(), vec![0, 1, 3]);
    }

    #[test]
    fn metadata_pipelining_counts_from_the_end_of_the_front_end() {
        // 1 starts once 0's metadata is ready (front end done at 0.5) and ends last.
        let units = [
            unit(0, 0.0, 1.0, &[], &[1], 0.5),
            unit(1, 0.5, 2.0, &[], &[], 2.0),
        ]
        .join(",");

        let timings = parse(&report(&units)).unwrap();

        assert_eq!(timings.critical_path(), vec![0, 1]);
    }

    #[test]
    fn a_unit_waited_on_by_nobody_is_a_path_of_its_own() {
        let timings = parse(&report(&unit(7, 0.0, 1.0, &[], &[], 1.0))).unwrap();

        assert_eq!(timings.critical_path(), vec![7]);
    }

    fn unit_json(
        i: usize,
        name: &str,
        target: &str,
        start: f64,
        duration: f64,
        unblocks: &str,
    ) -> String {
        format!(
            r#"{{"i":{i},"name":"{name}","version":"1.0.0","mode":"todo","target":"{target}","features":[],"start":{start},"duration":{duration},"unblocked_units":[{unblocks}],"unblocked_rmeta_units":[],"sections":null}}"#
        )
    }

    #[test]
    fn slowest_sorts_descending_and_truncates() {
        let timings = parse(&report(
            &[
                unit_json(0, "a", "", 0.0, 1.0, ""),
                unit_json(1, "b", "", 0.0, 3.0, ""),
                unit_json(2, "c", "", 0.0, 2.0, ""),
            ]
            .join(","),
        ))
        .unwrap();

        let names: Vec<&str> = timings.slowest(2).iter().map(|u| u.name.as_str()).collect();

        assert_eq!(names, ["b", "c"]);
    }

    #[test]
    fn unit_display_has_target_only_when_present() {
        let timings = parse(&report(
            &[
                unit_json(0, "lib", "", 0.0, 1.0, ""),
                unit_json(1, "app", "app \\\"bin\\\"", 0.0, 1.0, ""),
            ]
            .join(","),
        ))
        .unwrap();

        let labels: Vec<String> = timings.units.iter().map(ToString::to_string).collect();

        assert_eq!(labels, ["lib v1.0.0", "app v1.0.0 @ app \"bin\""]);
    }

    #[test]
    fn critical_units_follow_path_order() {
        let timings = parse(&report(
            &[
                unit_json(0, "first", "", 0.0, 1.0, "1"),
                unit_json(1, "second", "", 1.0, 1.0, "2"),
                unit_json(2, "third", "", 2.0, 1.0, ""),
                unit_json(3, "side", "", 0.0, 0.5, ""),
            ]
            .join(","),
        ))
        .unwrap();

        let names: Vec<&str> = timings
            .critical_units()
            .iter()
            .map(|u| u.name.as_str())
            .collect();

        assert_eq!(names, ["first", "second", "third"]);
    }
}
