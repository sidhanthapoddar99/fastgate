//! How long a command's start waited until the machine had room for it. The command does not run in
//! that time, so neither its own time nor its time limit holds the wait.

use super::left::{WORTH_SAYING, waited_for};
use super::owned::WorkPhase;
use fastgate_base::sync::lock;
use fastgate_base::time::millis;
use fastgate_diag::room::{ROOM, Room};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The queue's check of a held share, as every start takes it.
type Check<'a> = dyn Fn(
        WorkPhase,
        Option<Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>
    + 'a;

/// Waits until the machine has room for a start, until `until` at most. Whoever starts a command
/// calls this first and only then begins its time and its limit, so the wait is part of neither.
pub fn wait_for_room(
    check: Option<&Check<'_>>,
    until: Option<Instant>,
) -> fastgate_diag::Result<()> {
    check.map_or(Ok(()), |check| {
        check(WorkPhase::Preflight, until, &mut || Ok(()))
    })
}

/// The wait in one line.
pub fn said(room: &Room) -> String {
    waited_for(room.waited_ms, &format!("{ROOM}: {}", room.why))
}

/// What a start tells whoever shows the run.
#[derive(Debug, Clone, Copy)]
pub enum Told<'a> {
    /// A look found no room, so the wait began then. It is too short to show.
    Began(Instant),
    /// It waits, because the machine lacks this.
    Waits(&'a str),
    /// It waits no longer since then, whether or not the command starts now.
    Ended(Instant),
    /// The wait that ended was long enough to show.
    Over(&'a Room),
}

/// The wait of one start, which `tell` hears of. A start that finds room at once has none.
pub struct Wait<'a> {
    tell: &'a dyn Fn(Told<'_>),
    began: Option<Instant>,
    told: bool,
    why: String,
}

impl<'a> Wait<'a> {
    pub fn new(tell: &'a dyn Fn(Told<'_>)) -> Self {
        Self {
            tell,
            began: None,
            told: false,
            why: String::new(),
        }
    }

    /// One look found that the machine lacks `why`.
    pub fn lacks(&mut self, why: &str) {
        let began = *self.began.get_or_insert_with(|| {
            let now = Instant::now();
            (self.tell)(Told::Began(now));
            now
        });
        why.clone_into(&mut self.why);
        if !self.told && began.elapsed() >= WORTH_SAYING {
            self.told = true;
            (self.tell)(Told::Waits(why));
        }
    }
}

/// The start waits no longer, whether or not the command starts now.
impl Drop for Wait<'_> {
    fn drop(&mut self) {
        let Some(began) = self.began else { return };
        let now = Instant::now();
        (self.tell)(Told::Ended(now));
        let waited = now.duration_since(began);
        if waited >= WORTH_SAYING {
            (self.tell)(Told::Over(&Room {
                waited_ms: millis(waited),
                why: std::mem::take(&mut self.why),
            }));
        }
    }
}

/// The waits of one target's or one check's starts as one: a moment in which several waited counts
/// once, and the longest says why.
#[derive(Debug, Default)]
pub struct Waits(Mutex<Waited>);

#[derive(Debug, Default)]
struct Waited {
    waiting: usize,
    /// When the first of those that wait now began.
    since: Option<Instant>,
    before: Duration,
    longest: Option<Room>,
}

impl Waited {
    fn total(&self) -> Duration {
        self.before + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }
}

impl Waits {
    /// Until when a start may wait that could wait until `until` if it was the first. All of them
    /// share that limit, so it gets what the others left of it.
    pub fn left(&self, until: Option<Instant>) -> Option<Instant> {
        until.map(|until| until.checked_sub(self.total()).unwrap_or(until))
    }

    /// Hears what a start tells of its wait.
    pub fn hear(&self, told: Told<'_>) {
        let mut waited = lock(&self.0);
        match told {
            Told::Began(at) => {
                waited.waiting += 1;
                waited.since.get_or_insert(at);
            }
            Told::Ended(at) => {
                waited.waiting -= 1;
                if waited.waiting == 0
                    && let Some(since) = waited.since.take()
                {
                    waited.before += at.saturating_duration_since(since);
                }
            }
            Told::Over(room) => {
                let longest = waited.longest.as_ref().map_or(0, |room| room.waited_ms);
                if room.waited_ms > longest {
                    waited.longest = Some(room.clone());
                }
            }
            Told::Waits(_) => {}
        }
    }

    /// How long they have waited so far.
    pub fn total(&self) -> Duration {
        lock(&self.0).total()
    }

    /// All of them, when one was long enough to tell.
    pub fn whole(&self) -> Option<Room> {
        let waited = lock(&self.0);
        let why = waited.longest.as_ref()?.why.clone();
        let waited_ms = millis(waited.total());
        Some(Room { waited_ms, why })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Waits at the same time count once, short ones too.
    #[test]
    fn overlapping_waits_are_one_wait_with_the_reason_of_the_longest() {
        let waits = Waits::default();
        let began = Instant::now();
        let at = |ms| began + Duration::from_millis(ms);
        let over = |waited_ms, why: &str| {
            let why = why.to_owned();
            waits.hear(Told::Over(&Room { waited_ms, why }));
        };
        waits.hear(Told::Began(at(0)));
        waits.hear(Told::Began(at(60)));
        waits.hear(Told::Ended(at(90)));
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            waits.total() >= Duration::from_millis(100),
            "the first goes on"
        );
        waits.hear(Told::Ended(at(120)));
        assert_eq!(waits.whole(), None, "nothing was long enough to tell");
        assert_eq!(waits.total(), Duration::from_millis(120), "nothing waits");
        waits.hear(Told::Waits("a look"));
        over(5_000, "memory");
        over(2_000, "short");
        let whole = waits.whole().expect("a wait");
        assert_eq!((whole.waited_ms, whole.why.as_str()), (120, "memory"));
    }

    /// A target or a unit with many commands could else wait as long as its limit before each.
    #[test]
    fn all_waits_together_last_no_longer_than_one_may() {
        let waits = Waits::default();
        let now = Instant::now();
        let limit = Some(now + Duration::from_secs(60));
        for waited in 0..3 {
            let left = Some(now + Duration::from_secs(60 - waited));
            assert_eq!(waits.left(limit), left);
            waits.hear(Told::Began(now));
            waits.hear(Told::Ended(now + Duration::from_secs(1)));
        }
        assert_eq!(waits.left(None), None);
    }

    /// The looks at the machine take time too. With a start for each of many files they would add up
    /// to a wait that never was.
    #[test]
    fn a_wait_counts_from_the_look_that_found_no_room_and_as_long_as_it_is_told() {
        let waits = Waits::default();
        let told = RefCell::new(None);
        let tell = |what: Told<'_>| {
            waits.hear(what);
            if let Told::Over(room) = what {
                *told.borrow_mut() = Some(room.clone());
            }
        };
        let look = || std::thread::sleep(Duration::from_millis(20));
        let finds_room = || {
            let _wait = Wait::new(&tell);
            look();
        };
        finds_room();
        assert_eq!(waits.total(), Duration::ZERO);
        let mut wait = Wait::new(&tell);
        look();
        wait.lacks("memory");
        std::thread::sleep(WORTH_SAYING);
        drop(wait);
        finds_room();
        assert_eq!(waits.whole(), told.take(), "one wait has one number");
    }

    /// Whoever shows the run hears of a long wait once while it lasts, with what is lacking, and
    /// once at its end, and hears nothing of a short one.
    #[test]
    fn a_wait_is_told_once_it_is_long_and_again_when_it_is_over() {
        let told = RefCell::new(Vec::new());
        let tell = |what: Told<'_>| {
            told.borrow_mut().push(match what {
                Told::Waits(why) => why.to_owned(),
                Told::Over(room) => said(room),
                Told::Began(_) | Told::Ended(_) => return,
            });
        };
        let mut short = Wait::new(&tell);
        short.lacks("one");
        drop(short);
        drop(Wait::new(&tell));
        assert!(told.borrow().is_empty());

        let mut long = Wait::new(&tell);
        long.lacks("one");
        std::thread::sleep(WORTH_SAYING);
        long.lacks("two");
        long.lacks("three");
        assert_eq!(*told.borrow(), ["two"]);
        // A start that is given up tells the end of its wait too.
        drop(long);
        let end = told.borrow()[1].clone();
        assert!(end.starts_with("fastgate waited 1."), "{end}");
        assert!(
            end.ends_with(" for room to start a command: three"),
            "{end}"
        );
        assert_eq!(told.borrow().len(), 2);
        assert!(WORTH_SAYING < Duration::from_secs(2));
    }
}
