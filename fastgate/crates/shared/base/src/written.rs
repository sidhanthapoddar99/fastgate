//! What checks wrote, where it went, and what caching kept off the SSD. Every view adds these
//! numbers up and words them here, so the same runs read the same everywhere.

use serde::{Deserialize, Serialize, Serializer};

/// What stands for a number that nobody knows.
const UNKNOWN: &str = "unknown";

/// Bytes added up. `missing` of the `of` runs or reused passes have no number.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bytes {
    pub known: u64,
    pub missing: u64,
    pub of: u64,
}

impl Bytes {
    /// Those of one run or pass. `None`: nobody measured it.
    fn one(bytes: Option<u64>) -> Self {
        Self {
            known: bytes.unwrap_or(0),
            missing: bytes.is_none().into(),
            of: 1,
        }
    }

    /// Both added up.
    pub fn with(self, other: Self) -> Self {
        Self {
            known: self.known.saturating_add(other.known),
            missing: self.missing.saturating_add(other.missing),
            of: self.of.saturating_add(other.of),
        }
    }

    pub fn exact(self) -> bool {
        self.missing == 0
    }

    /// Nothing can be said: no number was measured, or the ones that were are all 0, and "at least
    /// 0" says nothing.
    pub fn unknown(self) -> bool {
        self.missing > 0 && self.known == 0
    }

    /// The bytes, at least, or `None` when nothing can be said.
    pub fn told(self) -> Option<u64> {
        (!self.unknown()).then_some(self.known)
    }

    /// Whether at least half of the parts are known, so that they can stand for the others.
    fn mostly(self) -> bool {
        self.missing <= self.of - self.missing.min(self.of)
    }

    /// `44 GB`, `44 GB+` when some are missing, `unknown`. With `about`, `~44 GB`.
    fn text(self, about: bool, bytes: &impl Fn(u64) -> String) -> String {
        if self.unknown() {
            return UNKNOWN.to_owned();
        }
        let sign = if about && self.known > 0 { "~" } else { "" };
        let floor = if self.exact() { "" } else { "+" };
        format!("{sign}{}{floor}", bytes(self.known))
    }
}

/// What some runs wrote and what their reused passes did not. A document gets it as [`Told`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Written {
    pub ssd: Bytes,
    pub ram: Bytes,
    /// What the reused passes would have written: an estimate.
    pub reused: Bytes,
}

impl Serialize for Written {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.told().serialize(serializer)
    }
}

/// The share of all these bytes that did not go to the SSD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cached {
    /// Nothing was written and nothing saved, so there is nothing to have a share of.
    Nothing,
    Unknown,
    Share {
        off_ssd: u64,
        all: u64,
        /// An estimate is in it, or a part of what went to the SSD is not.
        about: bool,
        /// The true share is not below it.
        least: bool,
    },
}

impl Written {
    /// Adds a check that ran. `None`: nobody measured it.
    pub fn add_run(&mut self, ssd: Option<u64>, ram: Option<u64>) {
        self.ssd = self.ssd.with(Bytes::one(ssd));
        self.ram = self.ram.with(Bytes::one(ram));
    }

    /// Adds a check whose earlier pass was reused, with what it would have written.
    pub fn add_reused(&mut self, saved: Option<u64>) {
        self.reused = self.reused.with(Bytes::one(saved));
    }

    pub fn add(&mut self, other: &Self) {
        self.ssd = self.ssd.with(other.ssd);
        self.ram = self.ram.with(other.ram);
        self.reused = self.reused.with(other.reused);
    }

    /// Nothing ran and no pass was reused.
    pub fn is_empty(&self) -> bool {
        self.ssd.of + self.ram.of + self.reused.of == 0
    }

    /// What was written in all, wherever it went.
    pub fn written(&self) -> Bytes {
        self.ssd.with(self.ram)
    }

    /// What did not have to go to the SSD.
    pub fn off_ssd(&self) -> Bytes {
        self.ram.with(self.reused)
    }

    /// `(saved by reuse + to RAM) ÷ (saved by reuse + to RAM + to the SSD)`.
    ///
    /// Numbers that are missing off the SSD can only raise it, so it is then at least so much. With
    /// some missing on the SSD too, the measured ones stand for all of them, when they are at
    /// least half.
    pub fn cached(&self) -> Cached {
        let off = self.off_ssd();
        let all = off.with(self.ssd);
        if all.known == 0 && all.exact() {
            return Cached::Nothing;
        }
        if self.ssd.unknown() || off.unknown() {
            return Cached::Unknown;
        }
        let share = |about, least| Cached::Share {
            off_ssd: off.known,
            all: all.known,
            about,
            least,
        };
        let parts = [self.ssd, self.ram, self.reused];
        match self.ssd.exact() {
            true => share(self.reused.known > 0, !off.exact()),
            false if parts.into_iter().all(Bytes::mostly) => share(true, false),
            false => Cached::Unknown,
        }
    }

    /// Every number as text, its size worded by `bytes`.
    pub fn shown(&self, bytes: impl Fn(u64) -> String) -> Shown {
        Shown {
            written: self.written().text(false, &bytes),
            ssd: self.ssd.text(false, &bytes),
            ram: self.ram.text(false, &bytes),
            reused: self.reused.text(true, &bytes),
            off_ssd: self.off_ssd().text(self.reused.known > 0, &bytes),
            cached: self.cached().text(),
        }
    }

    /// The same numbers as every JSON document gives them.
    pub fn told(&self) -> Told {
        Told {
            written_bytes: self.written().told(),
            ssd_bytes: self.ssd.told(),
            ram_bytes: self.ram.told(),
            reused_bytes: self.reused.told(),
            off_ssd_bytes: self.off_ssd().told(),
            cached: self.cached().share(),
            unknown: Lacking {
                ssd: self.ssd.missing,
                ram: self.ram.missing,
                reused: self.reused.missing,
            },
        }
    }
}

impl Cached {
    /// From 0 to 1, to a thousandth.
    pub fn share(self) -> Option<f64> {
        match self {
            Self::Share { off_ssd, all, .. } => {
                let share = off_ssd as f64 / all.max(1) as f64;
                Some((share * 1000.0).round() / 1000.0)
            }
            Self::Nothing | Self::Unknown => None,
        }
    }

    /// `~66%`, `66%+` for at least so much, `—` where nothing was written, or `unknown`. Only all
    /// of it is `100%`, and only nothing `0%`.
    pub fn text(self) -> String {
        let (off, all, about, least) = match self {
            Self::Nothing => return "—".to_owned(),
            Self::Unknown => return UNKNOWN.to_owned(),
            Self::Share {
                off_ssd,
                all,
                about,
                least,
            } => (u128::from(off_ssd), u128::from(all), about, least),
        };
        // What is at least so much is rounded down.
        let whole = match least {
            true => off * 100 / all,
            false => (off * 200 + all) / (all * 2),
        };
        let number = match () {
            () if off == 0 => "0%".to_owned(),
            () if off * 100 < all => "<1%".to_owned(),
            () if off < all => format!("{}%", whole.min(99)),
            () => "100%".to_owned(),
        };
        let sign = if about { "~" } else { "" };
        let floor = if least { "+" } else { "" };
        format!("{sign}{number}{floor}")
    }
}

/// The numbers of a [`Written`] as a person reads them: `~` before an estimate, `+` after what
/// lacks some checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub written: String,
    pub ssd: String,
    pub ram: String,
    pub reused: String,
    pub off_ssd: String,
    pub cached: String,
}

impl Shown {
    /// All of them on one line, which starts with what was written in all.
    pub fn line(&self) -> String {
        let Self {
            written,
            ssd,
            ram,
            reused,
            off_ssd,
            cached,
        } = self;
        format!(
            "{written}: {ssd} to the SSD, {ram} to RAM · {reused} saved by reuse · \
             {off_ssd} kept off the SSD, {cached} cached"
        )
    }
}

/// The numbers of a [`Written`] in a document. `None`: not known, or for `cached` nothing was
/// written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Told {
    pub written_bytes: Option<u64>,
    pub ssd_bytes: Option<u64>,
    pub ram_bytes: Option<u64>,
    pub reused_bytes: Option<u64>,
    pub off_ssd_bytes: Option<u64>,
    pub cached: Option<f64>,
    pub unknown: Lacking,
}

/// How many runs or reused passes have no number. Over 0, the sum beside it is at least so much.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lacking {
    pub ssd: u64,
    pub ram: u64,
    pub reused: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gb(n: u64) -> String {
        format!("{n} GB")
    }

    fn all(runs: &[(Option<u64>, Option<u64>)], reused: &[Option<u64>]) -> Written {
        let mut all = Written::default();
        runs.iter().for_each(|(ssd, ram)| all.add_run(*ssd, *ram));
        reused.iter().for_each(|saved| all.add_reused(*saved));
        all
    }

    #[test]
    fn cached_is_what_did_not_go_to_the_ssd_of_all_that_would_have() {
        let run = all(&[(Some(30), Some(61)), (Some(14), Some(0))], &[Some(23)]);
        let shown = run.shown(gb);
        assert_eq!((&*shown.written, &*shown.ssd), ("105 GB", "44 GB"));
        assert_eq!((&*shown.ram, &*shown.reused), ("61 GB", "~23 GB"));
        assert_eq!((&*shown.off_ssd, &*shown.cached), ("~84 GB", "~66%"));
        assert_eq!(run.told().cached, Some(0.656));
        // Without a reused pass nothing in it is an estimate.
        assert_eq!(all(&[(Some(40), Some(60))], &[]).cached().text(), "60%");
    }

    #[test]
    fn a_sum_that_lacks_some_checks_says_at_least_and_one_that_lacks_all_is_unknown() {
        let some = all(&[(Some(40), Some(59)), (Some(1), None)], &[]);
        let shown = some.shown(gb);
        assert_eq!((&*shown.ssd, &*shown.ram), ("41 GB", "59 GB+"));
        assert_eq!((&*shown.written, &*shown.cached), ("100 GB+", "59%+"));
        assert_eq!(some.told().unknown.ram, 1);
        let none = all(&[(Some(40), None)], &[None]);
        let shown = none.shown(gb);
        assert_eq!((&*shown.ram, &*shown.reused), (UNKNOWN, UNKNOWN));
        assert_eq!((&*shown.written, &*shown.cached), ("40 GB+", UNKNOWN));
        assert_eq!(none.told().ram_bytes, None, "never 0");
    }

    /// A share with unmeasured bytes on both sides could be above or below, so it is no floor.
    #[test]
    fn a_share_without_some_of_the_ssds_bytes_is_about_so_much_when_most_are_known() {
        let run = (Some(40), Some(60));
        let most = all(&[run, run, (None, None)], &[]);
        assert_eq!(most.cached().text(), "~60%");
        let few = all(&[run, (None, None), (None, None)], &[]);
        assert_eq!(few.cached(), Cached::Unknown);
    }

    #[test]
    fn nothing_written_has_no_share_and_only_all_of_it_is_100() {
        assert_eq!(Written::default().cached().text(), "—");
        assert_eq!(all(&[(Some(0), Some(0))], &[]).cached().text(), "—");
        assert_eq!(all(&[(Some(1), Some(999))], &[]).cached().text(), "99%");
        assert_eq!(all(&[(Some(999), Some(1))], &[]).cached().text(), "<1%");
        assert_eq!(all(&[(Some(5), Some(0))], &[]).cached().text(), "0%");
        assert_eq!(all(&[], &[Some(5)]).cached().text(), "~100%");
    }
}
