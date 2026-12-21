//! Reads the per-unit data that `cargo build --timings` embeds in its HTML report.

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
    unblocks: Vec<usize>,
    unblocks_metadata: Vec<usize>,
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

impl Unit {
    /// When `target` could start thanks to this unit, if it was waiting for it.
    fn ready_time_for(&self, target: usize) -> Option<f64> {
        if self.unblocks.contains(&target) {
            Some(self.end())
        } else if self.unblocks_metadata.contains(&target) {
            Some(self.start + self.frontend.unwrap_or(self.duration))
        } else {
            None
        }
    }

    fn end(&self) -> f64 {
        self.start + self.duration
    }
}

impl Timings {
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
}
