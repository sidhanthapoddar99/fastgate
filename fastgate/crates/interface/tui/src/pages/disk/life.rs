//! The disk behind fastgate's home, and what reached it. What fastgate wrote is compared with it
//! only when that one disk took all of it.

use crate::cx::{Cx, disks_of};
use crate::model::sum::Sum;
use crate::model::time::Time;
use crate::model::totals::{Window, days};
use fastgate_status::{Commands, DiskView, Disks};
use std::cmp::Ordering;

/// Why there is no share of the disk: in a few words for a key number, and in a sentence.
pub(super) type Why = (&'static str, String);

pub(super) const NOT_YET: &str = "what reaches the disk was not counted yet";

fn on<'a>(d: &'a Disks, what: &str) -> Result<&'a [String], String> {
    disks_of(d, what).map_err(|gap| gap.why().to_owned())
}

/// The one disk that holds fastgate's home, or why there is no such disk.
pub(super) fn home(d: &Disks) -> Result<&DiskView, String> {
    let [name] = on(d, "home")? else {
        return Err("fastgate's home lies on more than one disk".into());
    };
    let found = d.disks.iter().find(|v| v.name == *name);
    found.ok_or_else(|| format!("the disk {name} is not in the document"))
}

/// That disk, when the machine has more of them, so that it must be named.
pub(super) fn among_more(d: &Disks) -> Option<&DiskView> {
    home(d).ok().filter(|_| d.disks.len() > 1)
}

/// Whether the folder in view and fastgate's home share one disk. Only then can a share of that
/// disk be worked out.
pub(super) fn shared(d: &Disks) -> Result<&DiskView, String> {
    let disk = home(d)?;
    match on(d, "folder")? {
        [name] if *name == disk.name => Ok(disk),
        _ => Err("this machine uses more than one disk".into()),
    }
}

/// The room that is left where one of the document's folders lies, and all the room there. The
/// folder in view and fastgate's home can be on two disks.
pub(super) fn room(d: &Disks, what: &str) -> Option<(u64, Option<u64>)> {
    let at = d.folders.iter().find(|f| f.what == what)?;
    Some((at.free?, at.total))
}

/// What reached a disk in some days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Took {
    pub(super) bytes: u64,
    /// Some of it was not counted.
    pub(super) floor: bool,
    /// When the counting of the first of these days began, and how many days ago that was.
    pub(super) since_ms: i64,
    pub(super) age: u32,
}

impl Took {
    /// How many days before the window the counting began. Only a run reads the disk's counter,
    /// so a day's bytes go back to the last run before it.
    pub(super) fn earlier(&self, w: Window) -> u32 {
        self.age.saturating_sub(w.to)
    }

    /// Most of its days are not those of the window, such as a weekend before today.
    pub(super) fn older(&self, w: Window) -> bool {
        self.earlier(w) > w.to - w.from + 1
    }
}

/// `None`: no day of the window was counted.
pub(super) fn took(v: &DiskView, time: &Time, w: Window) -> Option<Took> {
    let days = || v.days.iter().filter(|d| w.holds(d.age));
    let first = days().max_by_key(|d| d.age)?;
    Some(Took {
        bytes: days().map(|d| d.bytes).sum(),
        floor: days().any(|d| d.partial),
        since_ms: first.since_ms,
        age: time.age(first.since_ms).unwrap_or(first.age),
    })
}

/// When the counting of the disk began, if runs of the window wrote before that: their bytes are
/// then in fastgate's sum and not in the disk's.
pub(super) fn late(v: &DiskView, c: &Commands, time: &Time, w: Window) -> Option<String> {
    let first = v.days.iter().min_by_key(|d| d.since_ms)?;
    let began = time.age(first.since_ms).unwrap_or(first.age);
    let ran = days(c, None, w).filter(|d| d.runs > 0);
    let oldest = ran.map(|d| d.age).max()?;
    let late = match began.cmp(&oldest) {
        Ordering::Less => true,
        Ordering::Equal => ran_before(c, time, first.since_ms),
        Ordering::Greater => false,
    };
    late.then(|| match began {
        0 => time.when(first.since_ms),
        _ => date(time, first.since_ms),
    })
}

/// Whether a run wrote on the day of `since_ms` before that moment. The run that reads the counter
/// first reads it at its end, so it is one of them.
fn ran_before(c: &Commands, time: &Time, since_ms: i64) -> bool {
    if time.clock(since_ms).as_deref() == Some("00:00") {
        return false;
    }
    let starts = || c.runs.iter().map(|r| r.started_ms);
    if starts().any(|ms| ms < since_ms) {
        let day = time.age(since_ms);
        return starts().any(|ms| ms < since_ms && time.age(ms) == day);
    }
    // The listed runs do not reach back so far, so only the first count of all can say it.
    c.oldest_ms.is_some_and(|ms| ms < since_ms)
}

/// What the disk took in the days in which fastgate's own writes were counted, or why the two
/// cannot be held against each other.
pub(super) fn beside(cx: &Cx<'_>, w: Window) -> Result<Took, Why> {
    let (c, time) = (cx.commands().ok(), &cx.facts.time);
    let disks = cx.disks().map_err(|gap| ("not read", gap.why().into()))?;
    let disk = shared(disks).map_err(|why| ("not one disk", why))?;
    let all = took(disk, time, w).ok_or(("not counted", NOT_YET.into()))?;
    if all.floor {
        let why = "a part of what reached the disk was not counted";
        return Err(("a gap", why.into()));
    }
    if all.older(w) {
        let since = since(time, all.since_ms);
        let why = format!("what reached the disk is counted {since}, so earlier days are in it");
        return Err(("older days", why));
    }
    match c.and_then(|c| late(disk, c, time, w)) {
        Some(when) => {
            let why = format!("the disk is counted since {when}, and the runs since longer");
            Err(("first day", why))
        }
        None => Ok(all),
    }
}

/// What the runs wrote and what the whole disk took, or why one is no part of the other.
pub(super) fn part(ours: &Sum, whole: Result<u64, Why>) -> Result<(u64, u64), Why> {
    let why = match whole? {
        _ if ours.unknown() => ("not measured", "the runs' writes were not measured"),
        0 => ("idle disk", "nothing reached the disk"),
        whole if ours.known > whole => {
            ("over 100%", "the runs count more than the whole disk took")
        }
        whole => return Ok((ours.known, whole)),
    };
    Err((why.0, why.1.into()))
}

/// `6 Dec`, or how long ago when the local time is not known.
pub(super) fn date(time: &Time, ms: i64) -> String {
    time.date(ms).unwrap_or_else(|| time.ago(ms))
}

/// From when on today's bytes were counted: `since midnight`, or the time.
pub(super) fn since(time: &Time, ms: i64) -> String {
    match time.clock(ms).as_deref() {
        Some("00:00") if time.age(ms) == Some(0) => "since midnight".into(),
        _ => format!("since {}", time.when(ms)),
    }
}
