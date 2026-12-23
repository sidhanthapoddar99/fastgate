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
    /// It waits, because the machine lacks this.
    Waits(&'a str),
    /// The wait is over, whether or not the command starts now.
    Over(&'a Room),
}

/// The wait of one start, which `tell` hears of once it is long enough.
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
        let began = *self.began.get_or_insert_with(Instant::now);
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
        let waited = self.began.map_or(Duration::ZERO, |began| began.elapsed());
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
    /// Runs `wait`, which may last until `until` when it is the first of them, and counts its time.
    /// All of them share that limit, so `wait` gets what the others left of it.
    pub fn within<T>(&self, until: Option<Instant>, wait: impl FnOnce(Option<Instant>) -> T) -> T {
        let left = until.map(|until| until.checked_sub(self.total()).unwrap_or(until));
        self.during(|| wait(left))
    }

    /// Counts the time that `wait` takes.
    fn during<T>(&self, wait: impl FnOnce() -> T) -> T {
        let mut waited = lock(&self.0);
        waited.waiting += 1;
        waited.since.get_or_insert_with(Instant::now);
        drop(waited);
        let out = wait();
        let mut waited = lock(&self.0);
        waited.waiting -= 1;
        if waited.waiting == 0 {
            waited.before = waited.total();
            waited.since = None;
        }
        out
    }

    /// Hears what a start tells of its wait.
    pub fn hear(&self, told: Told<'_>) {
        let mut waited = lock(&self.0);
        let longest = waited.longest.as_ref().map_or(0, |room| room.waited_ms);
        if let Told::Over(room) = told
            && room.waited_ms > longest
        {
            waited.longest = Some(room.clone());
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
        let ms = Duration::from_millis;
        let over = |waited_ms, why: &str| {
            let why = why.to_owned();
            waits.hear(Told::Over(&Room { waited_ms, why }));
        };
        waits.during(|| {
            std::thread::sleep(ms(60));
            waits.during(|| std::thread::sleep(ms(30)));
            assert!(waits.total() >= ms(90), "the first goes on");
        });
        assert_eq!(waits.whole(), None, "nothing was long enough to tell");
        let one = waits.total();
        std::thread::sleep(ms(200));
        assert_eq!(waits.total(), one, "nothing waits");
        assert!(one < ms(200), "{one:?}");
        waits.hear(Told::Waits("a look"));
        over(5_000, "memory");
        over(2_000, "short");
        let whole = waits.whole().expect("a wait");
        assert_eq!(
            (whole.waited_ms, whole.why.as_str()),
            (millis(one), "memory")
        );
    }

    /// A target or a unit with many commands could else wait as long as its limit before each.
    #[test]
    fn all_waits_together_last_no_longer_than_one_may() {
        let waits = Waits::default();
        let (limit, each) = (Duration::from_secs(60), Duration::from_millis(40));
        let mut left = Vec::new();
        for _ in 0..3 {
            let now = Instant::now();
            waits.within(Some(now + limit), |until| {
                left.push(until.expect("a limit").duration_since(now));
                std::thread::sleep(each);
            });
        }
        assert_eq!(left[0], limit);
        assert!(left[1] <= limit - each, "{left:?}");
        assert!(left[2] <= limit - 2 * each, "{left:?}");
        waits.within(None, |until| assert_eq!(until, None));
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
