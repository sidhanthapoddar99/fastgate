//! Each suggestion followed over time: when it was first and last seen, how many refreshes held
//! it, and where it stands. The list lives in the project's snapshot file beside its observations,
//! so it outlives the trim of old runs and is read with the suggestions it follows.

use super::{Insight, UnitKind};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// How many refreshes in a row must miss a suggestion before fastgate calls it fixed. A refresh
/// reads the project's recent history, so one quiet run is not enough.
pub const FIXED_AFTER: u32 = 10;
/// Entries kept for one project: those seen or set most recently.
const MAX_TRACKED: usize = 128;
/// An entry neither seen nor set for this long is forgotten, as old runs are.
const FORGET_MS: u64 = 92 * 24 * 60 * 60 * 1_000;

/// Where a suggestion stands, as a person set it, or fastgate when it stopped or came back.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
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
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SetBy {
    Person,
    Fastgate,
}

/// One suggestion's history.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Tracked {
    /// [`key`] of the suggestion, or a key the live view made for a suggestion of its own.
    pub key: String,
    pub first_ms: u64,
    /// When a refresh last held it. `None` for a key only a person set.
    pub last_seen_ms: Option<u64>,
    /// How many refreshes held it.
    pub seen: u64,
    /// How many refreshes in a row missed it since it was last seen.
    pub missing: u32,
    pub status: Status,
    /// Who set the status, and when. `None` when nobody set it.
    pub set: Option<(SetBy, u64)>,
    /// The suggestion as it was last seen, so one that stopped can still be told.
    pub last: Option<Insight>,
}

/// What happened to a suggestion.
#[derive(Debug)]
pub enum Event {
    /// A refresh at this time held it.
    Seen(u64, Insight),
    /// A refresh at this time missed it.
    Missed(u64),
    /// A person set its status at this time.
    Set(Status, u64),
}

impl Tracked {
    fn new(key: String, now: u64) -> Self {
        Self {
            key,
            first_ms: now,
            last_seen_ms: None,
            seen: 0,
            missing: 0,
            status: Status::NotStarted,
            set: None,
            last: None,
        }
    }

    /// The one move of a suggestion's history. A refresh never changes what a person set, except
    /// that fastgate calls a suggestion fixed when it stops while nobody or a person working on it
    /// set its status. One that fastgate called fixed and that comes back starts again.
    pub fn moved(mut self, event: Event) -> Self {
        match event {
            Event::Seen(now, insight) => {
                self.seen += 1;
                self.last_seen_ms = Some(now);
                self.missing = 0;
                self.last = Some(insight);
                if matches!(self.set, Some((SetBy::Fastgate, _))) {
                    (self.status, self.set) = (Status::NotStarted, None);
                }
            }
            Event::Missed(now) if self.last_seen_ms.is_some() => {
                self.missing = self.missing.saturating_add(1);
                let open = matches!(self.status, Status::NotStarted | Status::InProgress);
                if open && self.missing >= FIXED_AFTER {
                    (self.status, self.set) = (Status::Fixed, Some((SetBy::Fastgate, now)));
                }
            }
            Event::Missed(_) => {}
            Event::Set(status, now) => {
                (self.status, self.set) = (status, Some((SetBy::Person, now)))
            }
        }
        self
    }

    /// The status as people read it: a suggestion a person called fixed that a refresh held since
    /// is `not-addressed`, because the change did not end it. What the person set stays.
    pub fn shown(&self) -> &'static str {
        match (self.status, self.set, self.last_seen_ms) {
            (Status::Fixed, Some((SetBy::Person, at)), Some(seen)) if seen > at => "not-addressed",
            (status, _, _) => status.word(),
        }
    }

    /// The short name a person can type for it.
    pub fn id(&self) -> String {
        id(&self.key)
    }

    fn touched(&self) -> u64 {
        let set = self.set.map_or(0, |(_, at)| at);
        self.last_seen_ms.unwrap_or(self.first_ms).max(set)
    }
}

/// The key that names one suggestion across refreshes: its detector, the unit it is about and its
/// subject. The project is the file it is kept in.
pub fn key(insight: &Insight) -> String {
    let kind = match insight.kind {
        UnitKind::Test => "test",
        UnitKind::Lint => "lint",
        UnitKind::Typecheck => "typecheck",
        UnitKind::Gate => "gate",
    };
    let subject = insight.subject.as_deref().unwrap_or("");
    format!("{}:{kind}:{}:{subject}", insight.code, insight.target)
}

/// Eight hex digits of the key's hash: short to type, and the same in every refresh.
pub fn id(key: &str) -> String {
    let hash = Sha256::digest(key.as_bytes());
    hash[..4].iter().map(|b| format!("{b:02x}")).collect()
}

/// `tracked` after a refresh at `now` that held `suggestions`, with old entries forgotten.
pub(super) fn observe(tracked: &mut Vec<Tracked>, suggestions: &[Insight], now: u64) {
    let mut held: Vec<(String, &Insight)> = suggestions.iter().map(|s| (key(s), s)).collect();
    for entry in std::mem::take(tracked) {
        let event = match held.iter().position(|(key, _)| *key == entry.key) {
            Some(at) => Event::Seen(now, held.swap_remove(at).1.clone()),
            None => Event::Missed(now),
        };
        tracked.push(entry.moved(event));
    }
    for (key, insight) in held {
        tracked.push(Tracked::new(key, now).moved(Event::Seen(now, insight.clone())));
    }
    tracked.retain(|entry| now.saturating_sub(entry.touched()) <= FORGET_MS);
    tracked.sort_by_key(|entry| std::cmp::Reverse(entry.touched()));
    tracked.truncate(MAX_TRACKED);
}

/// Which entry a person names: by its key, which may be new, or by its short id, which must be
/// known.
#[derive(Debug, Clone, Copy)]
pub enum Named<'a> {
    Key(&'a str),
    Id(&'a str),
}

/// `tracked` with `named` set to `status` by a person at `now`; the entry it set, or `None` when
/// no entry has that id.
pub(super) fn set(
    tracked: &mut Vec<Tracked>,
    named: Named<'_>,
    status: Status,
    now: u64,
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
    let entry = entry.moved(Event::Set(status, now));
    tracked.insert(0, entry.clone());
    tracked.truncate(MAX_TRACKED);
    Some(entry)
}

#[cfg(test)]
mod tests;
