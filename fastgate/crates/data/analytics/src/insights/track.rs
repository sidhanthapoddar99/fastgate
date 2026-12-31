//! Each suggestion followed over time: after which commands a look first and last held it and by
//! which version of fastgate, how many looks held it, and where it stands. The store keeps it, one
//! row per project and key, because a person's status is a choice no later refresh could make again.

mod rows;

pub(crate) use rows::{observed, set_in};
pub use rows::{read, read_all};

use super::{Insight, UnitKind, to_do};
use crate::commands::ShownBy;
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
    Dropped,
}

impl Status {
    /// The word a person types and a document carries.
    pub fn word(self) -> &'static str {
        match self {
            Self::NotStarted => "not-started",
            Self::InProgress => "in-progress",
            Self::Fixed => "fixed",
            Self::Dropped => "dropped",
        }
    }

    /// The status a person may set by this word.
    pub fn of_word(word: &str) -> Option<Self> {
        [
            Self::NotStarted,
            Self::InProgress,
            Self::Fixed,
            Self::Dropped,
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
}

/// What happened to a suggestion.
#[derive(Debug)]
pub enum Event<'a> {
    /// A refresh held it.
    Seen(&'a Refresh),
    /// A refresh missed it.
    Missed(&'a Refresh),
    /// A person set its status at this time with this version of fastgate.
    Set(Status, u64, &'a str),
}

impl Tracked {
    fn new(key: String, now: u64) -> Self {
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
            Event::Set(status, at_ms, fastgate) => {
                self.status = status;
                self.set = Some(Set {
                    by: SetBy::Person,
                    at_ms,
                    fastgate: Some(fastgate.to_owned()),
                });
            }
        }
        self
    }

    /// The status as people read it. A suggestion a person called fixed that a refresh held since
    /// is `not-addressed`, because the change did not end it. What the person set stays. One that
    /// stopped is [`GONE`] when the version that looked last is another than the one that last
    /// held it.
    pub fn shown(&self) -> &'static str {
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

/// Whether this fastgate makes a suggestion with this key: a code that has words, then the unit's
/// word. Another version can have left one that it does not make: every reader takes that as absent,
/// and the next write forgets it. An export shows a key only when this holds.
pub fn made(key: &str) -> bool {
    parts(key).is_some_and(|parts| {
        matches!(parts.kind, "test" | "lint" | "typecheck" | GATE)
            && to_do(parts.code, parts.subject).is_some()
    })
}

/// Eight hex digits of the key's hash: short to type, and the same in every refresh.
pub fn id(key: &str) -> String {
    let hash = Sha256::digest(key.as_bytes());
    hash[..4].iter().map(|b| format!("{b:02x}")).collect()
}

/// `tracked` after a refresh that held `suggestions`, with old entries forgotten, the most
/// recently seen or set first.
pub(super) fn observe(tracked: &mut Vec<Tracked>, suggestions: &[Insight], refresh: &Refresh) {
    let now = refresh.at_ms;
    let mut held: Vec<String> = suggestions.iter().map(key).collect();
    held.sort_unstable();
    held.dedup();
    for entry in std::mem::take(tracked) {
        let event = match held.iter().position(|key| *key == entry.key) {
            Some(at) => {
                held.swap_remove(at);
                Event::Seen(refresh)
            }
            None => Event::Missed(refresh),
        };
        tracked.push(entry.moved(event));
    }
    for key in held {
        tracked.push(Tracked::new(key, now).moved(Event::Seen(refresh)));
    }
    tracked.retain(|entry| now.saturating_sub(entry.touched()) <= FORGET_MS);
    tracked.sort_by_key(|entry| std::cmp::Reverse(entry.touched()));
}

/// Which entry a person names: by its key, which may be new, or by its short id, which must be
/// known.
#[derive(Debug, Clone, Copy)]
pub enum Named<'a> {
    Key(&'a str),
    Id(&'a str),
}

/// `tracked` with `named` set to `status` by a person at `now` with the version `fastgate`; the
/// entry it set, or `None` when no entry has that id.
fn set(
    tracked: &mut Vec<Tracked>,
    named: Named<'_>,
    status: Status,
    (now, fastgate): (u64, &str),
) -> Option<Tracked> {
    let at = tracked.iter().position(|entry| match named {
        Named::Key(key) => entry.key == key,
        Named::Id(id) => entry.id() == id,
    });
    let entry = match (at, named) {
        (Some(at), _) => tracked.remove(at),
        (None, Named::Key(key)) => Tracked::new(key.to_owned(), now),
        (None, Named::Id(_)) => return None,
    };
    let entry = entry.moved(Event::Set(status, now, fastgate));
    tracked.insert(0, entry.clone());
    Some(entry)
}

#[cfg(test)]
mod tests;
