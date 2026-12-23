//! How long a command's start waited until the machine had room for it. The command does not run in
//! that time, so neither its own time nor its time limit holds the wait.

use super::capture::WorkCheck;
use super::left::{WORTH_SAYING, waited_for};
use super::owned::{Allow, WorkPhase};
use fastgate_base::sync::lock;
use fastgate_base::time::millis;
use fastgate_diag::Diagnostic;
use fastgate_diag::room::{ROOM, Room};
use std::sync::Mutex;
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// What a check of a start gives: its wait, when that was long enough to tell.
pub type Checked = Result<Option<Room>, Box<Diagnostic>>;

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

    /// The start waits no longer.
    pub fn over(&mut self) -> Option<Room> {
        let waited = self.began.take()?.elapsed();
        let room = (waited >= WORTH_SAYING).then(|| Room {
            waited_ms: millis(waited),
            why: std::mem::take(&mut self.why),
        })?;
        (self.tell)(Told::Over(&room));
        Some(room)
    }
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        self.over();
    }
}

/// The waits of one target's or one check's starts, which can overlap when several threads start
/// commands.
#[derive(Debug, Default)]
pub struct Waits(Mutex<Vec<Span>>);

#[derive(Debug)]
struct Span {
    thread: ThreadId,
    from: Instant,
    to: Instant,
    why: String,
}

impl Waits {
    /// Adds a wait of this thread that is just over.
    pub fn add(&self, room: Room) {
        let to = Instant::now();
        let waited = Duration::from_millis(room.waited_ms);
        self.span(to.checked_sub(waited).unwrap_or(to), to, room.why);
    }

    fn span(&self, from: Instant, to: Instant, why: String) {
        let thread = std::thread::current().id();
        lock(&self.0).push(Span {
            thread,
            from,
            to,
            why,
        });
    }

    /// `check`, with each of its waits added here.
    pub fn counting<'a>(
        &'a self,
        check: WorkCheck<'a>,
    ) -> impl Fn(WorkPhase, Option<Instant>, Allow<'_>) -> Checked + Sync + 'a {
        move |phase, until, allow| {
            let room = check(phase, until, allow)?;
            room.iter().cloned().for_each(|room| self.add(room));
            Ok(room)
        }
    }

    /// How long starts on this thread have waited since `from`.
    pub fn here_since(&self, from: Instant) -> Duration {
        let here = std::thread::current().id();
        let spans = lock(&self.0);
        let own = spans.iter().filter(|s| s.thread == here && s.from >= from);
        own.map(|s| s.to.saturating_duration_since(s.from)).sum()
    }

    /// All of them as one: a moment in which several waited counts once, and the longest says why.
    pub fn whole(&self) -> Option<Room> {
        let mut spans = lock(&self.0);
        spans.sort_by_key(|s| s.from);
        let longest = spans
            .iter()
            .max_by_key(|s| s.to.saturating_duration_since(s.from))?;
        let why = longest.why.clone();
        let mut told = spans.first()?.from;
        let mut waited = Duration::ZERO;
        for s in spans.iter() {
            waited += s.to.saturating_duration_since(s.from.max(told));
            told = told.max(s.to);
        }
        Some(Room {
            waited_ms: millis(waited),
            why,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Waits at the same time count once, and a thread is told only its own.
    #[test]
    fn overlapping_waits_are_one_wait_with_the_reason_of_the_longest() {
        let waits = Waits::default();
        assert_eq!(waits.whole(), None);
        let now = Instant::now();
        let at = |s: u64| now + Duration::from_secs(s);
        let span = |from: u64, to: u64, why: &str| waits.span(at(from), at(to), why.to_owned());
        // The second lies in the first, and the third begins before the first is over.
        span(0, 5, "memory");
        std::thread::scope(|s| s.spawn(|| span(1, 2, "short")).join()).unwrap();
        span(4, 7, "pressure");
        let whole = waits.whole().expect("a wait");
        assert_eq!((whole.waited_ms, whole.why.as_str()), (7_000, "memory"));
        assert_eq!(waits.here_since(now), Duration::from_secs(8));
        assert_eq!(waits.here_since(at(3)), Duration::from_secs(3));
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
        assert_eq!(short.over(), None);
        assert_eq!(Wait::new(&tell).over(), None, "it never waited");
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
