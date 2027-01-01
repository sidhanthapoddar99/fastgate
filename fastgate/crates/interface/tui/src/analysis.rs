//! What `fastgate analyze` and `fastgate improve` say, for Analytics, Code quality and Improve. The
//! program answers with the functions behind those commands, so a page and its command cannot
//! disagree, and the view adds nothing up by itself. One answer reads every kept run of its days, so
//! it is made on a thread of its own while the page already shows.

use crate::cx::Gap;
use fastgate_analyze::{
    Comparison, Cost, Failures, Finding, Machine, NoTime, Read, Reuse, Summary,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

/// What a page asks of the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// What `fastgate analyze` says with these words after it.
    Analyze(Vec<String>),
    /// Git history belongs to a checkout, even when two projects ask with the same words.
    Code { folder: PathBuf, words: Vec<String> },
    /// What to change in one project, or in every one: the findings of `fastgate analyze` over the
    /// last 7 days, and the time that each suggestion of `fastgate improve` can win.
    Improve { project: Option<String> },
}

#[derive(Debug)]
pub enum Answer {
    Analyzed(Box<Analyzed>),
    Improved(Box<Improved>),
}

/// From the first of these milliseconds on, and before the second.
pub type Period = (i64, i64);

#[derive(Debug)]
pub struct Analyzed {
    pub says: Says,
    /// The tables and columns of an export that this fastgate does not know.
    pub skipped: Vec<String>,
    pub others: Others,
}

#[derive(Debug)]
pub enum Says {
    Code {
        period: Period,
        code: fastgate_quality::Code,
        waits: BTreeMap<String, u64>,
    },
    Summary {
        period: Period,
        read: Read,
        summary: Box<Summary>,
        worth: Worth,
    },
    Compare {
        before: Side,
        after: Side,
        found: Box<Comparison>,
    },
    Machine {
        read: Read,
        machine: Machine,
    },
    Reuse {
        read: Read,
        reuse: Reuse,
    },
    Failures {
        read: Read,
        failures: Failures,
    },
}

/// The runs of one side of a comparison.
#[derive(Debug)]
pub struct Side {
    pub period: Period,
    /// `None` when the period alone parts the sides.
    pub fastgate: Option<String>,
    pub read: Read,
}

/// What else can be asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Others {
    /// The export that these are of. `None`: the runs of this machine.
    pub export: Option<PathBuf>,
    /// The projects with kept runs.
    pub projects: Vec<String>,
    /// The versions of fastgate that made the kept runs, the newest first.
    pub versions: Vec<String>,
    /// The zips of `fastgate export` in Downloads, the newest first.
    pub exports: Vec<PathBuf>,
}

/// What is worth doing about the time of the runs.
#[derive(Debug, Default)]
pub struct Worth {
    /// Each with the command that shows more of it, the one with the most hours first.
    pub first: Vec<(Finding, Vec<String>)>,
    /// How many more there are, each with fewer hours.
    pub more: usize,
    /// The projects in folders for temporary files, which no finding is about. `None` where that is
    /// not known or not asked.
    pub temporary: Option<Temporary>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Temporary {
    pub projects: usize,
    pub runs: usize,
    pub time_ms: u64,
}

#[derive(Debug)]
pub struct Improved {
    pub writes: Vec<fastgate_analyze::WriteAdvice>,
    pub rebuilds: Vec<fastgate_analyze::RebuildAdvice>,
    pub misses: Vec<fastgate_analyze::MissAdvice>,
    pub ram: Vec<fastgate_analyze::RamAdvice>,
    pub read: Read,
    pub cost: Cost,
    /// Every finding.
    pub worth: Worth,
    /// What each followed suggestion can win, by its project and its key, or why that is not known.
    pub wins: BTreeMap<(String, String), Result<u64, NoTime>>,
}

/// So many answers are kept, so a person can turn between the tabs and the days without a wait.
const KEPT: usize = 12;
/// While runs come in, an answer in view is made again no more often than this.
const EVERY_MS: u64 = 30_000;

/// One answer, with what it was made from.
struct Kept {
    ask: Ask,
    read: Result<Rc<Answer>, String>,
    /// How many runs the store kept when it was asked for, and when that was by the steady clock.
    /// `None`: it is to be made again.
    of: Option<(u64, u64)>,
}

/// The answers the view has, and the one it waits for.
#[derive(Default)]
pub(crate) struct Analyses {
    /// The one that was asked for last is last.
    kept: Vec<Kept>,
    /// Asked for and not answered, with [`Kept::of`].
    waits: Option<(Ask, (u64, u64))>,
    /// What the last answer said.
    others: Others,
}

/// What is there for a page now.
pub(crate) struct Found {
    /// `None`: there is none yet.
    pub(crate) read: Option<Result<Rc<Answer>, String>>,
    /// A newer one is being made.
    pub(crate) reading: bool,
}

impl Analyses {
    pub(crate) fn find(&self, ask: &Ask) -> Found {
        let kept = self.kept.iter().find(|kept| kept.ask == *ask);
        Found {
            read: kept.map(|kept| kept.read.clone()),
            reading: self.waits.as_ref().is_some_and(|(waits, _)| waits == ask),
        }
    }

    /// The answer to show for `ask`, or why there is none.
    pub(crate) fn answer(&self, ask: &Ask) -> Result<Rc<Answer>, Gap> {
        match self.find(ask).read {
            None => Err(Gap::Reading),
            Some(Err(why)) => Err(Gap::Unknown(why)),
            Some(Ok(answer)) => Ok(answer),
        }
    }

    /// Whether `ask` must go to the program now: there is no answer yet, it failed, or the store has
    /// other runs since. It then counts as asked for. `runs`: how many the store keeps.
    pub(crate) fn asks(&mut self, ask: &Ask, runs: u64, now_ms: u64) -> bool {
        if self.waits.as_ref().is_some_and(|(waits, _)| waits == ask) {
            return false;
        }
        let fresh = |kept: &Kept| {
            let of = kept.of?;
            let young = now_ms.saturating_sub(of.1) < EVERY_MS;
            Some(young || ask.is_fixed() || (kept.read.is_ok() && of.0 == runs))
        };
        let kept = self.kept.iter().find(|kept| kept.ask == *ask);
        let fresh = kept.and_then(fresh).unwrap_or(false);
        if !fresh {
            self.waits = Some((ask.clone(), (runs, now_ms)));
        }
        !fresh
    }

    pub(crate) fn came(&mut self, ask: Ask, read: Result<Answer, String>) {
        // An answer that nobody waits for any more is as good for the next time, and older.
        let of = self.waits.take_if(|(waits, _)| *waits == ask);
        if let Ask::Analyze(_) = &ask
            && let Ok(Answer::Analyzed(analyzed)) = &read
        {
            self.others.clone_from(&analyzed.others);
        }
        self.kept.retain(|kept| kept.ask != ask);
        self.kept.push(Kept {
            ask,
            read: read.map(Rc::new),
            of: of.map(|(_, of)| of),
        });
        if self.kept.len() > KEPT {
            self.kept.remove(0);
        }
    }

    /// The exports that were found last.
    pub(crate) fn exports(&self) -> &[PathBuf] {
        &self.others.exports
    }

    /// What can be asked for of these runs. `None`: no answer about them came last.
    pub(crate) fn others(&self, export: Option<&PathBuf>) -> Option<&Others> {
        let known = !self.kept.is_empty() && self.others.export.as_ref() == export;
        known.then_some(&self.others)
    }

    /// Every answer is made again when a page next needs it.
    pub(crate) fn refresh(&mut self) {
        self.kept.iter_mut().for_each(|kept| kept.of = None);
    }
}

impl Ask {
    /// Whether the answer stays the same whatever runs here: it is about an export.
    fn is_fixed(&self) -> bool {
        matches!(self, Self::Analyze(words) if words.iter().any(|word| word == "--from"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(word: &str) -> Ask {
        Ask::Analyze(vec![word.into()])
    }

    fn failed() -> Result<Answer, String> {
        Err("no".into())
    }

    fn some() -> Result<Answer, String> {
        crate::testing::analyses::Runs::default().answer(&Ask::Improve { project: None })
    }

    #[test]
    fn an_answer_is_made_again_only_for_other_runs_and_not_too_often() {
        let mut all = Analyses::default();
        assert!(all.asks(&ask("a"), 5, 0));
        assert!(!all.asks(&ask("a"), 5, 1), "it is being made");
        assert!(all.find(&ask("a")).reading && all.find(&ask("a")).read.is_none());
        all.came(ask("a"), some());
        assert!(!all.find(&ask("a")).reading && all.find(&ask("a")).read.is_some());
        assert!(!all.asks(&ask("a"), 5, 10 * EVERY_MS), "no other run came");
        assert!(!all.asks(&ask("a"), 6, EVERY_MS - 1), "it is young");
        assert!(all.asks(&ask("a"), 6, EVERY_MS));
        assert!(
            all.find(&ask("a")).read.is_some(),
            "the old one still shows"
        );
        let export = Ask::Analyze(vec!["--from".into(), "a.zip".into()]);
        assert!(all.asks(&export, 6, 0));
        all.came(export.clone(), failed());
        assert!(!all.asks(&export, 9, 10 * EVERY_MS), "no run adds to a zip");
        all.refresh();
        assert!(all.asks(&export, 9, 0));
    }

    #[test]
    fn a_read_that_failed_is_tried_again_though_no_run_came() {
        let mut all = Analyses::default();
        assert!(all.asks(&ask("a"), 5, 0));
        all.came(ask("a"), failed());
        assert!(!all.asks(&ask("a"), 5, EVERY_MS - 1));
        assert!(all.asks(&ask("a"), 5, EVERY_MS));
    }

    #[test]
    fn an_answer_nobody_waits_for_is_kept_and_the_oldest_ones_go() {
        let mut all = Analyses::default();
        assert!(all.asks(&ask("a"), 5, 0) && all.asks(&ask("b"), 5, 0));
        all.came(ask("a"), failed());
        assert!(all.find(&ask("b")).reading);
        assert!(all.find(&ask("a")).read.is_some());
        for n in 0..KEPT {
            all.came(ask(&n.to_string()), failed());
        }
        assert!(all.find(&ask("a")).read.is_none());
    }
}
