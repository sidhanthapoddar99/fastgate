//! What a run held of the machine from its first wait to its end: each number of threads that it had,
//! since when, and what the queue counted of the machine's cores when it decided on it.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Bound repeated lending and returns, since every queue look reads the record.
/// A continuous climb is already bounded by the machine's thread count.
const MOST: usize = 100;

/// The changes in the order in which they came.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Widths {
    pub entries: Vec<Width>,
    /// How many later changes had no room.
    pub left_out: u32,
    /// A service used a container engine whose CPU can be outside this grant.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub container_service: bool,
}

/// What a run held from one moment on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Width {
    pub kind: Kind,
    /// When, in milliseconds: on the boot clock while the run goes, and since the command began once
    /// [`Widths::since`] was asked.
    pub at_ms: u64,
    pub threads: u32,
    pub memory_bytes: u64,
    /// Present together for grants split between the runner and external services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_memory_bytes: Option<u64>,
    /// `None` where the queue was not looked at, as when a run gives threads back.
    pub queue_saw: Option<Saw>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// It waits in the queue from here, and what the queue saw is the average over that wait.
    Waited,
    Started,
    /// Its threads became more or fewer while it ran.
    Changed,
    /// One that a newer fastgate wrote.
    #[serde(other)]
    Unknown,
}

/// What the queue counted of the machine's cores beside the run. `None`: no time was measured, as on
/// the first look after a while, or a run beside it has no counter of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saw {
    /// The threads that the other runs hold.
    pub granted: Cores,
    /// The cores that those runs keep busy.
    pub busy: Option<Cores>,
    /// The threads that count in full although nobody uses them yet, because a run has just begun.
    pub starting: Option<Cores>,
    /// The cores that programs outside fastgate keep busy.
    pub others: Option<Cores>,
}

/// A number of cores to two decimals.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cores(u32);

impl Cores {
    pub fn of(cores: f64) -> Self {
        // A number that is too large, or none, ends at the nearest that fits.
        Self((cores * 100.0).round() as u32)
    }

    pub fn number(self) -> f64 {
        f64::from(self.0) / 100.0
    }
}

impl Serialize for Cores {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_f64(self.number())
    }
}

impl<'de> Deserialize<'de> for Cores {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        f64::deserialize(from).map(Self::of)
    }
}

impl Widths {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Adds what the run holds now.
    pub fn push(&mut self, width: Width) {
        let climbing = self.left_out == 0
            && width.kind == Kind::Changed
            && self
                .entries
                .last()
                .is_some_and(|last| last.threads < width.threads);
        match self.entries.len() < MOST || climbing {
            true => self.entries.push(width),
            false => self.left_out = self.left_out.saturating_add(1),
        }
    }

    /// When the last change took threads away, on the clock of the entries. `None` when it gave some,
    /// or when nobody can tell because there was no room for it.
    pub fn narrowed_at(&self) -> Option<u64> {
        let (last, before) = self.entries.split_last()?;
        let fewer = last.threads < before.last()?.threads;
        (fewer && self.left_out == 0).then_some(last.at_ms)
    }

    /// Adds what a later grant of the same command held.
    pub fn join(&mut self, later: Self) {
        self.container_service |= later.container_service;
        later.entries.into_iter().for_each(|width| self.push(width));
        self.left_out = self.left_out.saturating_add(later.left_out);
    }

    /// The same with each time counted from `began_ms` on the clock that they were taken on.
    pub fn since(mut self, began_ms: u64) -> Self {
        for width in &mut self.entries {
            width.at_ms = width.at_ms.saturating_sub(began_ms);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn width(at_ms: u64) -> Width {
        Width {
            kind: Kind::Changed,
            at_ms,
            threads: 3,
            memory_bytes: 4096,
            runner_memory_bytes: None,
            service_memory_bytes: None,
            queue_saw: Some(Saw {
                granted: Cores::of(5.0),
                busy: Some(Cores::of(2.346)),
                starting: Some(Cores::of(0.0)),
                others: None,
            }),
        }
    }

    #[test]
    fn cores_have_two_decimals_and_what_is_unknown_is_null() {
        let told = serde_json::to_value(width(7)).expect("it serializes");
        let expected = serde_json::json!({
            "kind": "changed", "at_ms": 7, "threads": 3, "memory_bytes": 4096,
            "queue_saw": {"granted": 5.0, "busy": 2.35, "starting": 0.0, "others": null},
        });
        assert_eq!(told, expected);
        let read: Width = serde_json::from_value(told).expect("it reads");
        assert_eq!(read, width(7));
        let newer = serde_json::from_str::<Kind>("\"of-a-later-version\"");
        assert_eq!(newer.expect("it reads"), Kind::Unknown);
    }

    #[test]
    fn a_run_that_changes_without_end_keeps_the_first_and_counts_the_rest() {
        let mut widths = Widths::default();
        (0..MOST as u64 + 5).for_each(|at| widths.push(width(at)));
        assert_eq!((widths.entries.len(), widths.left_out), (MOST, 5));
        assert_eq!(widths.entries.last().expect("the last").at_ms, 99);
        let mut two = Widths::default();
        two.push(width(3));
        two.join(widths);
        let ends = [&two.entries[0], &two.entries[1], &two.entries[MOST - 1]];
        assert_eq!(ends.map(|width| width.at_ms), [3, 0, 98]);
        assert_eq!((two.entries.len(), two.left_out), (MOST, 6));
    }

    #[test]
    fn a_wide_machine_keeps_the_whole_climb_one_thread_at_a_time() {
        let mut widths = Widths::default();
        for threads in 1..=256 {
            widths.push(Width {
                threads,
                ..width(u64::from(threads))
            });
        }
        let mut joined = Widths::default();
        joined.join(widths);
        assert_eq!(joined.left_out, 0);
        assert!(joined.entries.iter().map(|w| w.threads).eq(1..=256));
    }

    #[test]
    fn times_count_from_the_begin_of_the_command() {
        let mut widths = Widths::default();
        [90, 100, 350]
            .into_iter()
            .for_each(|at| widths.push(width(at)));
        let at = |widths: Widths| widths.entries.iter().map(|w| w.at_ms).collect::<Vec<_>>();
        assert_eq!(at(widths.since(100)), [0, 0, 250]);
    }
}
