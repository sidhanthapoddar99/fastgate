//! Why a target ran though an earlier pass could have answered for it.

use super::read::lines;
use std::fmt;

/// The run's own reason, as one word and the first names it had for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct WhyRan {
    /// One of the words below, or a newer fastgate's own.
    pub why: String,
    /// The parts of what a pass counts that were different, such as `files` or `toolchain`: since
    /// the last run in this checkout, or, for [`WhyRan::FIRST`], from the last one in another.
    pub changed: Vec<String>,
    /// The first of the names the run knew: an environment variable, a file that Git ignores, or
    /// for [`WhyRan::REFUSED`] the reason. A changed file that Git tracks is not named.
    pub name: Option<String>,
}

impl WhyRan {
    /// The command chose some of the cases, and its fastgate, one before 0.7.1, answered such a run
    /// from no pass.
    pub const CHOSEN: &str = "chosen";
    /// The command asked for new runs.
    pub const NO_CACHE: &str = "no_cache";
    /// Something that a pass counts was different.
    pub const CHANGED: &str = "changed";
    /// In the name column only when one search folder was the sole reported change.
    pub const PATH_FOLDER: &str = "PATH folder ";
    /// This checkout had no earlier run of it.
    pub const FIRST: &str = "first";
    /// No pass was there, and the run named no change.
    pub const NO_PASS: &str = "no_pass";
    /// A rule or a setting let no pass count.
    pub const REFUSED: &str = "refused";
    /// A pass matched, and the run was to check it.
    pub const CHECKED: &str = "checked";
    /// Its parts ran for different reasons.
    pub const PARTS: &str = "parts";

    pub fn new(why: &str) -> Self {
        Self {
            why: why.to_owned(),
            ..Self::default()
        }
    }

    pub fn is(&self, why: &str) -> bool {
        self.why == why
    }

    /// The reason with the first name the run had for it.
    pub fn in_full(&self) -> String {
        match &self.name {
            Some(name) if self.is(Self::REFUSED) => name.clone(),
            Some(name) => format!("{self} (first {name})"),
            None => self.to_string(),
        }
    }
}

/// The cells of `why_ran`, `ran_changed` with one part a line, and `ran_name`.
pub(super) type Cells<'a> = (Option<&'a str>, Option<String>, Option<&'a str>);

pub(super) fn cells(why: Option<&WhyRan>) -> Cells<'_> {
    let changed = why.filter(|why| !why.changed.is_empty());
    (
        why.map(|why| why.why.as_str()),
        changed.map(|why| why.changed.join("\n")),
        why.and_then(|why| why.name.as_deref()),
    )
}

/// The reason in what [`cells`] wrote.
pub(super) fn read(
    why: Option<String>,
    changed: Option<String>,
    name: Option<String>,
) -> Option<WhyRan> {
    Some(WhyRan {
        why: why?,
        changed: lines(changed.as_deref()),
        name,
    })
}

impl fmt::Display for WhyRan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let changed = self.changed.join(", ");
        match self.why.as_str() {
            Self::CHOSEN => f.write_str("the command chose some of the cases"),
            Self::NO_CACHE => f.write_str("the command asked for new runs"),
            Self::CHANGED => write!(f, "changed: {changed}"),
            Self::FIRST if changed.is_empty() => f.write_str("the first run in this checkout"),
            Self::FIRST => write!(
                f,
                "the first run in this checkout; different from another worktree: {changed}"
            ),
            Self::NO_PASS => f.write_str("no pass was there, and no change is named"),
            Self::REFUSED => f.write_str("no pass could count"),
            Self::CHECKED => f.write_str("to check a pass that matched"),
            Self::PARTS => f.write_str("its parts ran for different reasons"),
            other => f.write_str(&other.replace('_', " ")),
        }
    }
}
