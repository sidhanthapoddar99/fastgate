//! Each suggestion and each warning followed over time: after which commands a look first and last
//! held it and by which version of fastgate, how many looks held it, and where it stands. The store
//! keeps it, one row per project and key, because a person's status is a choice no later refresh
//! could make again.

mod rows;
mod told;

pub(crate) use rows::{found, observed, said, set_in};
pub use rows::{read, read_all};
pub use told::{CODE, FINDING, Held, Source, Told, WARNING, Warned, ignored_code, source};

use super::{Insight, UnitKind};
use crate::commands::{Command, ShownBy};
use fastgate_diag::level::{self, Level};
use fastgate_diag::{Cost, Ignored};
use sha2::{Digest, Sha256};

/// The word for one that stopped after another version of fastgate looked. That version may not
/// look for it any more, so nothing says that the project changed.
pub const GONE: &str = "gone";
/// The word of the unit that a whole gate suggests something about. Its name can be that of a test
/// target, a lint unit or a type check, which the gate does not say.
pub const GATE: &str = "gate";
/// How many runs in a row must end without a suggestion before fastgate calls it fixed. A refresh
/// reads the project's recent history, so one quiet run is not enough.
pub const FIXED_AFTER: u32 = 10;
/// An entry neither seen nor set for this long is forgotten, as old runs are.
const FORGET_MS: u64 = 92 * 24 * 60 * 60 * 1_000;

/// Where a suggestion stands, as a person set it, or fastgate when it stopped or came back.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Status {
    #[default]
    NotStarted,
    InProgress,
    Fixed,
    Ignored,
}

impl Status {
    /// The word a person types and a document carries.
    pub fn word(self) -> &'static str {
        match self {
            Self::NotStarted => "not-started",
            Self::InProgress => "in-progress",
            Self::Fixed => "fixed",
            Self::Ignored => "ignored",
        }
    }

    /// The status a person may set by this word.
    pub fn of_word(word: &str) -> Option<Self> {
        [
            Self::NotStarted,
            Self::InProgress,
            Self::Fixed,
            Self::Ignored,
        ]
        .into_iter()
        .find(|status| status.word() == word)
    }
}

/// Who set a status.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetBy {
    Person,
    Fastgate,
}

impl SetBy {
    /// The word the store and a document carry.
    pub fn word(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Fastgate => "fastgate",
        }
    }
}

/// One look for suggestions, which reads the history up to the end of the project's newest command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refresh {
    /// When that command ended.
    pub at_ms: u64,
    /// That command, and the version of fastgate that looked.
    pub by: ShownBy,
    /// How many runs and gates ended since the look before it, that command with them.
    pub runs: u32,
}

impl Refresh {
    /// The look that a run or a gate was for the warnings of its project.
    pub fn of(command: &Command) -> Self {
        let took = command.whole.as_millis();
        let started = u64::try_from(command.started_ms).unwrap_or(0);
        Self {
            at_ms: started + u64::try_from(took).unwrap_or(0),
            by: ShownBy {
                command: command.id.clone(),
                fastgate: command.fastgate.clone(),
                short_id: None,
            },
            runs: 1,
        }
    }
}

/// How a suggestion got the status it has.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Set {
    pub by: SetBy,
    pub at_ms: u64,
    /// The version of fastgate that wrote it. `None` when that is not known.
    pub fastgate: Option<String>,
}

/// One suggestion's history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tracked {
    /// [`key`] of the suggestion, or a key the live view made for a suggestion of its own.
    pub key: String,
    pub first_ms: u64,
    /// When a refresh last held it. `None` for a key only a person set.
    pub last_seen_ms: Option<u64>,
    /// The command that first held it. `None` when that is not known.
    pub first: Option<ShownBy>,
    /// The command that last held it. `None` when that is not known.
    pub last: Option<ShownBy>,
    /// How many refreshes held it.
    pub seen: u64,
    /// How many runs ended since it was last seen.
    pub missing: u32,
    pub status: Status,
    /// Who set the status, when and with which version. `None` when nobody set it.
    pub set: Option<Set>,
    /// Why it is ignored. `None` when it is not, and when that was said before reasons were kept.
    pub ignored: Option<Ignored>,
    /// What it said when it was last seen. `None` for a suggestion that each look works out anew.
    pub told: Option<Told>,
}

/// What happened to a suggestion.
#[derive(Debug)]
pub enum Event<'a> {
    /// A refresh held it.
    Seen(&'a Refresh),
    /// A refresh missed it.
    Missed(&'a Refresh),
    /// A person set its status.
    Set(Choice<'a>),
}

/// The status that a person gives an entry.
#[derive(Debug, Clone)]
pub struct Choice<'a> {
    pub status: Status,
    /// Why, for [`Status::Ignored`].
    pub ignored: Option<Ignored>,
    pub at_ms: u64,
    /// The version of fastgate that the person used.
    pub fastgate: &'a str,
}

impl Tracked {
    /// A whole kind of entry, which somebody ignores by its FG code.
    pub fn kind(code: &str, ignored: Ignored) -> Self {
        Self::new(ignored_code(code), 0).ignored_by(ignored)
    }

    /// How serious it is.
    pub fn level(&self) -> Level {
        match source(&self.key) {
            Some(Source::Run | Source::Code) => Level::Warning,
            Some(Source::Finding) => {
                parts(&self.key).map_or(Level::Suggestion, |parts| level::of_finding(parts.code))
            }
            Some(Source::Insight) | None => Level::Suggestion,
        }
    }

    /// An entry that nobody has seen or set yet.
    pub fn new(key: String, now: u64) -> Self {
        Self {
            key,
            first_ms: now,
            last_seen_ms: None,
            first: None,
            last: None,
            seen: 0,
            missing: 0,
            status: Status::NotStarted,
            set: None,
            ignored: None,
            told: None,
        }
    }

    /// The one move of a suggestion's history. A refresh never changes what a person set, except
    /// that fastgate calls a suggestion fixed when it stops while nobody or a person working on it
    /// set its status. One that fastgate called fixed and that comes back starts again.
    pub fn moved(mut self, event: Event<'_>) -> Self {
        match event {
            Event::Seen(refresh) => {
                let last = self.last.replace(refresh.by.clone());
                if self.seen == 0 {
                    self.first.clone_from(&self.last);
                }
                // A look at the same history again says nothing new.
                if last.is_none_or(|last| last.command != refresh.by.command) {
                    self.seen += 1;
                }
                self.last_seen_ms = Some(refresh.at_ms);
                self.missing = 0;
                if self.set_by() == Some(SetBy::Fastgate) {
                    (self.status, self.set) = (Status::NotStarted, None);
                }
            }
            Event::Missed(refresh) if self.last_seen_ms.is_some() => {
                self.missing = self.missing.saturating_add(refresh.runs);
                let open = matches!(self.status, Status::NotStarted | Status::InProgress);
                if open && self.missing >= FIXED_AFTER {
                    self.status = Status::Fixed;
                    self.set = Some(Set {
                        by: SetBy::Fastgate,
                        at_ms: refresh.at_ms,
                        fastgate: Some(refresh.by.fastgate.clone()),
                    });
                }
            }
            Event::Missed(_) => {}
            Event::Set(choice) => {
                self.status = choice.status;
                self.ignored = choice.ignored;
                self.set = Some(Set {
                    by: SetBy::Person,
                    at_ms: choice.at_ms,
                    fastgate: Some(choice.fastgate.to_owned()),
                });
            }
        }
        self
    }

    /// The status as people read it. A suggestion a person called fixed that a refresh held since
    /// is `not-addressed`, because the change did not end it. What the person set stays. One that
    /// stopped is [`GONE`] when the version that looked last is another than the one that last
    /// held it. An ignored one that costs twice as much by now has not been started.
    pub fn shown(&self) -> &'static str {
        if self.outgrown().is_some() {
            return Status::NotStarted.word();
        }
        let (Status::Fixed, Some(set)) = (self.status, &self.set) else {
            return self.status.word();
        };
        let held = self.last.as_ref().map(|last| last.fastgate.as_str());
        match set.by {
            SetBy::Person if self.last_seen_ms.is_some_and(|seen| seen > set.at_ms) => {
                "not-addressed"
            }
            SetBy::Fastgate
                if set
                    .fastgate
                    .as_deref()
                    .zip(held)
                    .is_some_and(|(a, b)| a != b) =>
            {
                GONE
            }
            _ => self.status.word(),
        }
    }

    /// What it cost when somebody ignored it and what it costs now, when that is at least twice as
    /// much, which opens it again.
    pub fn outgrown(&self) -> Option<(Cost, Cost)> {
        let ignored = self.ignored.as_ref().filter(|_| self.is_set_aside())?;
        ignored.outgrown(self.told.as_ref()?.cost)
    }

    fn is_set_aside(&self) -> bool {
        self.status == Status::Ignored
    }

    /// Whether it still asks for something.
    pub fn open(&self) -> bool {
        !matches!(self.shown(), "fixed" | "ignored" | GONE)
    }

    /// As it stands when the project's own file ignores it for this reason.
    pub fn ignored_by(mut self, ignored: Ignored) -> Self {
        (self.status, self.ignored) = (Status::Ignored, Some(ignored));
        self
    }

    fn set_by(&self) -> Option<SetBy> {
        self.set.as_ref().map(|set| set.by)
    }

    /// The short name a person can type for it.
    pub fn id(&self) -> String {
        id(&self.key)
    }

    fn touched(&self) -> u64 {
        let set = self.set.as_ref().map_or(0, |set| set.at_ms);
        self.last_seen_ms.unwrap_or(self.first_ms).max(set)
    }
}

/// The key that names one suggestion of a project across refreshes: its detector, the unit it is
/// about and its subject.
pub fn key(insight: &Insight) -> String {
    let kind = match insight.kind {
        UnitKind::Test => "test",
        UnitKind::Lint => "lint",
        UnitKind::Typecheck => "typecheck",
        UnitKind::Gate => GATE,
    };
    key_of(
        &insight.code,
        kind,
        &insight.target,
        insight.subject.as_deref(),
    )
}

/// [`key`] from its parts, for a reader that holds a copy of the suggestion. `kind` is the unit's
/// word as documents carry it, such as `test`.
pub fn key_of(code: &str, kind: &str, target: &str, subject: Option<&str>) -> String {
    format!("{code}:{kind}:{target}:{}", subject.unwrap_or(""))
}

/// What a key was made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts<'a> {
    pub code: &'a str,
    /// The unit's word, because a lint unit and a test target can have one name.
    pub kind: &'a str,
    pub target: &'a str,
    pub subject: Option<&'a str>,
}

/// `None` for a text that is no key.
pub fn parts(key: &str) -> Option<Parts<'_>> {
    let mut parts = key.splitn(4, ':');
    Some(Parts {
        code: parts.next()?,
        kind: parts.next()?,
        target: parts.next()?,
        subject: parts.next().filter(|subject| !subject.is_empty()),
    })
}

/// Whether this fastgate makes an entry with this key. Another version can have left one that it
/// does not make: every reader takes that as absent, and the next write forgets it. An export shows
/// a key only when this holds.
pub fn made(key: &str) -> bool {
    source(key).is_some()
}

/// Eight hex digits of the key's hash: short to type, and the same in every refresh.
pub fn id(key: &str) -> String {
    let hash = Sha256::digest(key.as_bytes());
    hash[..4].iter().map(|b| format!("{b:02x}")).collect()
}

/// `tracked` after a refresh that held `suggestions`, with old entries forgotten, the most
/// recently seen or set first.
pub(super) fn observe(tracked: &mut Vec<Tracked>, suggestions: &[Insight], refresh: &Refresh) {
    let held = suggestions.iter().map(|one| Held {
        key: key(one),
        told: None,
    });
    let mine = |entry: &Tracked| source(&entry.key) == Some(Source::Insight);
    observe_held(tracked, held.collect(), refresh, &mine);
}

/// As [`observe`], of entries that say something themselves. An entry that is not held was missed
/// only when this look could have held it, which `looked_for` says.
fn observe_held(
    tracked: &mut Vec<Tracked>,
    mut held: Vec<Held>,
    refresh: &Refresh,
    looked_for: &dyn Fn(&Tracked) -> bool,
) {
    let now = refresh.at_ms;
    held.sort_by(|a, b| a.key.cmp(&b.key));
    held.dedup_by(|a, b| a.key == b.key);
    for mut entry in std::mem::take(tracked) {
        let found = held.iter().position(|one| one.key == entry.key);
        tracked.push(match found.map(|at| held.swap_remove(at)) {
            Some(one) => {
                entry.told = one.told;
                entry.moved(Event::Seen(refresh))
            }
            None if looked_for(&entry) => entry.moved(Event::Missed(refresh)),
            None => entry,
        });
    }
    for one in held {
        let mut entry = Tracked::new(one.key, now);
        entry.told = one.told;
        tracked.push(entry.moved(Event::Seen(refresh)));
    }
    // A whole kind that a person ignores is never seen, so nothing but the person ends it.
    let kept = |entry: &Tracked| {
        source(&entry.key) == Some(Source::Code) && entry.status == Status::Ignored
    };
    tracked.retain(|entry| kept(entry) || now.saturating_sub(entry.touched()) <= FORGET_MS);
    tracked.sort_by_key(|entry| std::cmp::Reverse(entry.touched()));
}

/// `tracked` after a run that gave these warnings. The run misses those that it could have given and
/// did not: a warning of a check only when it started that check, and any other one. A finding that
/// it disproved has ended.
pub fn after_run(tracked: &mut Vec<Tracked>, warned: &Warned, refresh: &Refresh) {
    let mine = |entry: &Tracked| {
        let check = entry.told.as_ref().and_then(|told| told.check.as_ref());
        let started = check.is_none_or(|check| warned.ran.contains(check));
        source(&entry.key) == Some(Source::Run) && started
    };
    observe_held(tracked, warned.held.clone(), refresh, &mine);
    let ended = Refresh {
        runs: FIXED_AFTER,
        ..refresh.clone()
    };
    for entry in tracked {
        if warned.ended.contains(&entry.key) {
            *entry = entry.clone().moved(Event::Missed(&ended));
        }
    }
}

/// Which entry a person names: by its key, which may be new, or by its short id, which must be
/// known.
#[derive(Debug, Clone, Copy)]
pub enum Named<'a> {
    Key(&'a str),
    Id(&'a str),
}

/// `tracked` with `named` set as a person chose; the entry it set, or `None` when no entry has
/// that id.
fn set(tracked: &mut Vec<Tracked>, named: Named<'_>, choice: Choice<'_>) -> Option<Tracked> {
    let at = tracked.iter().position(|entry| match named {
        Named::Key(key) => entry.key == key,
        Named::Id(id) => entry.id() == id,
    });
    let entry = match (at, named) {
        (Some(at), _) => tracked.remove(at),
        (None, Named::Key(key)) => Tracked::new(key.to_owned(), choice.at_ms),
        (None, Named::Id(_)) => return None,
    };
    let entry = entry.moved(Event::Set(choice));
    tracked.insert(0, entry.clone());
    Some(entry)
}

#[cfg(test)]
mod tests;
