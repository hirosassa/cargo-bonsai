//! How many units were compiling at once, from the units' start times and durations.
//!
//! Pure: the thread count is an argument, so results do not depend on the machine.

use crate::timings::Timings;

/// At or above this share of the threads kept busy on average, more threads would not help
/// much: the build is limited by CPU rather than by the dependency chain.
const CPU_BOUND_UTILIZATION: f64 = 0.8;

/// Times closer than this are the same instant: cargo prints start and duration rounded, so a
/// unit that ended exactly when the next began can differ from it by a float rounding error.
const SAME_INSTANT: f64 = 1e-6;

/// A stretch of the build during which the same number of units was running.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub from: f64,
    pub to: f64,
    pub running: usize,
}

impl Segment {
    #[must_use]
    pub fn seconds(&self) -> f64 {
        self.to - self.from
    }
}

/// A stretch with at most one unit running: the build was waiting on a chain.
#[derive(Debug, Clone, PartialEq)]
pub struct Idle {
    pub from: f64,
    pub to: f64,
    /// Indexes of the units that ran during it (none when nothing did), by start time.
    pub units: Vec<usize>,
}

impl Idle {
    #[must_use]
    pub fn seconds(&self) -> f64 {
        self.to - self.from
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// Most threads were busy most of the time.
    Cpu,
    /// Threads were often idle: units were waiting on dependencies.
    DependencyChain,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Parallelism {
    pub build_seconds: f64,
    pub threads: usize,
    /// Consecutive stretches, first to last, with the number of units running in each.
    pub segments: Vec<Segment>,
    /// Sum of the units' durations over the build time.
    pub average: f64,
    pub peak: usize,
    /// `average` as a share of `threads` (0 to 1, or a bit more when reports overlap oddly).
    pub utilization: f64,
    /// The longest stretches with at most one unit running, longest first.
    pub idle: Vec<Idle>,
    pub limit: Limit,
}

impl Parallelism {
    /// Seconds spent with exactly `running` units running, for each level that occurred,
    /// fewest running first.
    #[must_use]
    pub fn seconds_by_level(&self) -> Vec<(usize, f64)> {
        let mut levels: Vec<(usize, f64)> = Vec::new();
        for segment in &self.segments {
            match levels.iter_mut().find(|(r, _)| *r == segment.running) {
                Some((_, seconds)) => *seconds += segment.seconds(),
                None => levels.push((segment.running, segment.seconds())),
            }
        }
        levels.sort_by_key(|(running, _)| *running);
        levels
    }
}

fn to_f64(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Measures the concurrency over the whole build; `None` when no unit took any time.
/// `threads` is what the build could use (`-j`, or the machine's parallelism); 0 counts as 1.
/// The `top_idle` longest idle stretches are kept.
#[must_use]
pub fn measure(timings: &Timings, threads: usize, top_idle: usize) -> Option<Parallelism> {
    let threads = threads.max(1);
    let timed: Vec<_> = timings.units.iter().filter(|u| u.duration > 0.0).collect();
    let build_seconds = timings.total();
    if timed.is_empty() || build_seconds <= 0.0 {
        return None;
    }

    let mut bounds: Vec<f64> = vec![0.0, build_seconds];
    for u in &timed {
        bounds.push(u.start);
        bounds.push(u.end());
    }
    bounds.retain(|t| (0.0..=build_seconds).contains(t));
    bounds.sort_by(f64::total_cmp);
    bounds.dedup_by(|later, earlier| *later - *earlier < SAME_INSTANT);

    let mut segments: Vec<Segment> = Vec::new();
    for pair in bounds.windows(2) {
        let [from, to] = *pair else { continue };
        let running = timed
            .iter()
            .filter(|u| u.start <= from + SAME_INSTANT && u.end() + SAME_INSTANT >= to)
            .count();
        match segments.last_mut() {
            Some(last) if last.running == running => last.to = to,
            _ => segments.push(Segment { from, to, running }),
        }
    }

    let busy: f64 = timed.iter().map(|u| u.duration).sum();
    let average = busy / build_seconds;
    let utilization = average / to_f64(threads);
    let limit = if utilization >= CPU_BOUND_UTILIZATION {
        Limit::Cpu
    } else {
        Limit::DependencyChain
    };
    let mut idle = idle_stretches(&segments, timings);
    idle.sort_by(|a, b| b.seconds().total_cmp(&a.seconds()));
    idle.truncate(top_idle);

    Some(Parallelism {
        build_seconds,
        threads,
        peak: segments.iter().map(|s| s.running).max().unwrap_or(0),
        segments,
        average,
        utilization,
        idle,
        limit,
    })
}

/// Runs of consecutive segments with at most one unit running, in time order.
fn idle_stretches(segments: &[Segment], timings: &Timings) -> Vec<Idle> {
    let mut stretches: Vec<Idle> = Vec::new();
    let mut open = false;
    for segment in segments {
        if segment.running > 1 {
            open = false;
            continue;
        }
        match stretches.last_mut() {
            Some(last) if open => last.to = segment.to,
            _ => stretches.push(Idle {
                from: segment.from,
                to: segment.to,
                units: Vec::new(),
            }),
        }
        open = true;
    }
    for stretch in &mut stretches {
        let mut running: Vec<_> = timings
            .units
            .iter()
            .filter(|u| {
                u.duration > 0.0
                    && u.start + SAME_INSTANT < stretch.to
                    && u.end() > stretch.from + SAME_INSTANT
            })
            .collect();
        running.sort_by(|a, b| a.start.total_cmp(&b.start));
        stretch.units = running.into_iter().map(|u| u.index).collect();
    }
    stretches
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_support::timings_of;

    fn unit(i: usize, start: f64, duration: f64) -> String {
        format!(
            r#"{{"i":{i},"name":"u{i}","version":"1.0.0","mode":"todo","target":"","features":[],
                "start":{start},"duration":{duration},
                "unblocked_units":[],"unblocked_rmeta_units":[],"sections":null}}"#
        )
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn of(units: &[String], threads: usize) -> Parallelism {
        measure(&timings_of(&units.join(",")), threads, 5).unwrap()
    }

    #[test]
    fn counts_the_units_running_over_time() {
        // 0..4 one unit, 1..3 a second one: 1 running, then 2, then 1.
        let result = of(&[unit(0, 0.0, 4.0), unit(1, 1.0, 2.0)], 4);

        let shape: Vec<(f64, f64, usize)> = result
            .segments
            .iter()
            .map(|s| (s.from, s.to, s.running))
            .collect();
        assert_eq!(shape, [(0.0, 1.0, 1), (1.0, 3.0, 2), (3.0, 4.0, 1)]);
        assert_eq!(result.peak, 2);
    }

    #[test]
    fn average_is_unit_time_over_build_time_and_utilization_is_per_thread() {
        let result = of(&[unit(0, 0.0, 4.0), unit(1, 1.0, 2.0)], 4);

        assert!(near(result.average, 1.5));
        assert!(near(result.utilization, 0.375));
        assert_eq!(result.threads, 4);
    }

    #[test]
    fn utilization_depends_on_the_thread_count_argument() {
        let units = [unit(0, 0.0, 4.0), unit(1, 1.0, 2.0)];

        assert!(near(of(&units, 2).utilization, 0.75));
        assert!(
            near(of(&units, 0).utilization, 1.5),
            "0 threads counts as 1"
        );
    }

    #[test]
    fn time_at_each_level_adds_up_to_the_build() {
        let result = of(&[unit(0, 0.0, 4.0), unit(1, 1.0, 2.0)], 4);

        let levels = result.seconds_by_level();

        assert_eq!(levels.len(), 2);
        let (one, two) = (levels.first().unwrap(), levels.get(1).unwrap());
        assert_eq!(one.0, 1);
        assert!(near(one.1, 2.0));
        assert_eq!(two.0, 2);
        assert!(near(two.1, 2.0));
    }

    #[test]
    fn idle_stretches_are_runs_of_at_most_one_unit_longest_first() {
        // 0..1 alone, 1..2 three at once, then unit 3 (2..5) and unit 4 (5..5.5) one at a time.
        let result = of(
            &[
                unit(0, 0.0, 2.0),
                unit(1, 1.0, 1.0),
                unit(2, 1.0, 1.0),
                unit(3, 2.0, 3.0),
                unit(4, 5.0, 0.5),
            ],
            8,
        );

        let idle: Vec<(f64, f64, Vec<usize>)> = result
            .idle
            .iter()
            .map(|i| (i.from, i.to, i.units.clone()))
            .collect();
        // 2..5.5 is one stretch (unit 3 then unit 4); 0..1 is shorter.
        assert_eq!(idle, [(2.0, 5.5, vec![3, 4]), (0.0, 1.0, vec![0])]);
    }

    #[test]
    fn only_the_requested_number_of_idle_stretches_is_kept() {
        let timings =
            timings_of(&[unit(0, 0.0, 1.0), unit(1, 2.0, 1.0), unit(2, 4.0, 1.0)].join(","));

        let result = measure(&timings, 4, 1).unwrap();

        assert_eq!(result.idle.len(), 1);
    }

    #[test]
    fn a_gap_with_nothing_running_is_idle_too() {
        let result = of(&[unit(0, 0.0, 1.0), unit(1, 3.0, 1.0)], 2);

        let longest = result.idle.first().unwrap();
        assert!(near(longest.seconds(), 4.0));
    }

    #[test]
    fn busy_threads_are_cpu_bound_and_idle_ones_wait_on_the_chain() {
        let busy = [unit(0, 0.0, 4.0), unit(1, 0.0, 4.0)];
        let chain = [unit(0, 0.0, 2.0), unit(1, 2.0, 2.0)];

        assert_eq!(of(&busy, 2).limit, Limit::Cpu);
        assert_eq!(of(&chain, 4).limit, Limit::DependencyChain);
    }

    #[test]
    fn utilization_exactly_at_the_threshold_counts_as_cpu_bound() {
        // 5s of unit time over a 5s build: fully busy on 1 thread, half busy on 2.
        let at = of(&[unit(0, 0.0, 4.0), unit(1, 4.0, 1.0)], 1);
        let below = of(&[unit(0, 0.0, 4.0), unit(1, 4.0, 1.0)], 2);

        assert!(near(at.utilization, 1.0));
        assert_eq!(at.limit, Limit::Cpu);
        assert!(near(below.utilization, 0.5));
        assert_eq!(below.limit, Limit::DependencyChain);
    }

    #[test]
    fn a_unit_ending_when_the_next_starts_is_not_counted_as_overlapping_it() {
        // 0.1 + 0.2 is 0.30000000000000004 in floating point, not 0.3.
        let result = of(&[unit(0, 0.1, 0.2), unit(1, 0.3, 0.3)], 4);

        assert_eq!(result.peak, 1);
        assert_eq!(result.idle.iter().filter(|i| i.units == [0, 1]).count(), 1);
    }

    #[test]
    fn a_build_without_timed_units_has_no_measurement() {
        assert!(measure(&timings_of(&unit(0, 0.0, 0.0)), 4, 5).is_none());
        assert!(measure(&timings_of(""), 4, 5).is_none());
    }
}
