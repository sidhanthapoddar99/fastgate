//! What a file says of a version where it does not give one whole version: a tag that follows the
//! newest of a line, a branch, or a hash with a comment.

use crate::language::Language;
use crate::version::{Dotted, Range, Version, Within, number, same, within};
use serde::{Deserialize, Serialize};

/// How much of its version a file gives for a name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Given {
    /// One version.
    #[default]
    Whole,
    /// Only the first numbers, as in `v4`, which stand for each version that starts with them.
    Start,
    /// Nothing, as with a branch or a bare commit, which can be any version.
    Nothing,
}

impl Given {
    /// What a tag gives. Three numbers are a version that stays. A shorter tag follows the newest
    /// version that starts like it.
    pub(crate) fn by_tag(text: &str) -> Self {
        let end = text.find(['-', '+']).unwrap_or(text.len());
        match first_numbers(&text[..end]) {
            Some(numbers) if numbers.len() >= 3 => Self::Whole,
            Some(_) if end == text.len() => Self::Start,
            _ => Self::Nothing,
        }
    }

    pub(crate) fn is_whole(self) -> bool {
        self == Self::Whole
    }
}

/// How a file names a version, beside its text. A lockfile names each one whole and is written by a
/// tool, so nothing is said of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    #[serde(default, skip_serializing_if = "is_whole")]
    pub given: Given,
    /// Only a comment behind a commit's hash gives the version, and nobody checked that the two
    /// belong together.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_comment: bool,
    /// The lines of the file, in one that a person edits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<u32>,
}

fn is_whole(given: &Given) -> bool {
    given.is_whole()
}

impl Named {
    pub(crate) fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    /// What `version` stands for, where that is not the one version it reads as.
    pub fn stands_for(&self, version: &str) -> Option<String> {
        let given = match self.given {
            Given::Whole => None,
            Given::Start => {
                let start = version.strip_prefix('v').unwrap_or(version);
                Some(format!("every {start}.x"))
            }
            Given::Nothing => Some("any version".to_owned()),
        };
        let comment = self.by_comment.then(|| "by its comment".to_owned());
        let both: Vec<String> = given.into_iter().chain(comment).collect();
        (!both.is_empty()).then(|| both.join(", "))
    }

    /// `lines 4 and 9`, for a file that a person edits.
    pub fn place(&self) -> Option<String> {
        let (last, others) = self.lines.split_last()?;
        if others.is_empty() {
            return Some(format!("line {last}"));
        }
        let others: Vec<String> = others.iter().map(u32::to_string).collect();
        Some(format!("lines {} and {last}", others.join(", ")))
    }
}

/// The versions that a file's text can mean. What is said of them holds only where it is the same
/// for each one.
#[derive(Debug, Clone)]
pub(crate) enum Meant {
    One(Version),
    /// Each version that starts with these numbers. Without a number that is every version.
    Each(Vec<u64>),
    /// The text is no version of the language.
    Odd,
}

impl Meant {
    pub(crate) fn read(language: Language, text: &str, given: Given) -> Self {
        match given {
            Given::Whole => Version::read(language, text).map_or(Self::Odd, Self::One),
            Given::Start => first_numbers(text).map_or(Self::Odd, Self::Each),
            Given::Nothing => Self::Each(Vec::new()),
        }
    }

    pub(crate) fn within(&self, language: Language, range: &Range) -> Within {
        match self {
            Self::One(version) => within(language, version, range),
            Self::Each(start) => each_within(language, start, range),
            Self::Odd => Within::Unknown,
        }
    }

    /// Whether a record that names the single version `listed` names this one.
    pub(crate) fn is(&self, language: Language, listed: &str) -> Within {
        let yes = match self {
            // A short tag of a CI step is a place that moves, and not the version `1.0.0`.
            Self::One(_) if language.is_ci() && !Given::by_tag(listed).is_whole() => false,
            Self::One(version) => same(language, version, listed),
            Self::Each(start) => match Dotted::read(listed) {
                Some(listed) if !listed.starts_with(start) => false,
                _ => return Within::Unknown,
            },
            Self::Odd => false,
        };
        if yes { Within::Yes(None) } else { Within::No }
    }
}

/// The numbers of `v4` or `4.1`, with the zeros at the end. `None` for a text that holds more.
fn first_numbers(text: &str) -> Option<Vec<u64>> {
    let text = text.trim();
    let text = text.strip_prefix('v').unwrap_or(text);
    text.split('.').map(number).collect()
}

/// Whether every version that starts with `start` is in a range, or none is. The answer can change
/// only at a bound of the range, so the first version, each bound and the version right after each
/// bound stand for all of them.
fn each_within(language: Language, start: &[u64], range: &Range) -> Within {
    let bounds = range.iter().filter_map(|(_, text)| Dotted::read(text));
    let bounds = bounds.filter(|bound| bound.starts_with(start));
    let mut each = bounds
        .flat_map(|bound| [bound.after(), bound])
        .map(|version| within(language, &Version::Dotted(version), range));
    let first = within(language, &Version::Dotted(Dotted::first(start)), range);
    let yes = |one: &Within| matches!(one, Within::Yes(_));
    match each.all(|one| one != Within::Unknown && yes(&one) == yes(&first)) {
        true => first,
        false => Within::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::Edge;

    fn range(events: &[(Edge, &str)]) -> Range {
        (events.iter())
            .map(|(edge, version)| (*edge, (*version).to_owned()))
            .collect()
    }

    #[test]
    fn a_tag_gives_a_whole_version_its_start_or_nothing() {
        for (tag, given) in [
            ("v4.1.2", Given::Whole),
            ("4.1.2-rc.1", Given::Whole),
            ("2026.04.1", Given::Whole),
            ("v4", Given::Start),
            ("4.0", Given::Start),
            ("v4-beta", Given::Nothing),
            ("main", Given::Nothing),
            ("release/v1", Given::Nothing),
            ("2026-04-01", Given::Nothing),
            ("", Given::Nothing),
        ] {
            assert_eq!(Given::by_tag(tag), given, "{tag}");
        }
    }

    #[test]
    fn a_loose_version_has_an_answer_only_where_it_is_the_same_for_all_it_can_mean() {
        use Edge::{Fixed, Introduced, Last};
        let ci = Language::GithubActions;
        let within = |text: &str, range: &Range| {
            Meant::read(ci, text, Given::by_tag(text)).within(ci, range)
        };
        let fix = |version: &str| Within::Yes(Some(version.to_owned()));
        let part = range(&[(Introduced, "4.0.0"), (Fixed, "4.1.3")]);
        assert_eq!(within("v4", &part), Within::Unknown);
        assert_eq!(within("v4.0", &part), fix("4.1.3"), "every 4.0.x is in it");
        assert_eq!(within("v4.1", &part), Within::Unknown);
        assert_eq!(within("v4.2", &part), Within::No);
        assert_eq!(within("v8", &part), Within::No);
        assert_eq!(within("v3", &part), Within::No);
        assert_eq!(within("main", &part), Within::Unknown);
        let old = range(&[(Introduced, "0"), (Fixed, "46.0.1")]);
        assert_eq!(within("v45", &old), fix("46.0.1"));
        assert_eq!(within("v46", &old), Within::Unknown);
        assert_eq!(within("v46.0", &old), Within::Unknown);
        assert_eq!(within("v46.0.1", &old), Within::No);
        // A tag of one number can be the fix itself.
        let short = range(&[(Introduced, "0"), (Fixed, "6")]);
        assert_eq!(within("v6", &short), Within::No);
        assert_eq!(within("v5", &short), fix("6"));
        let last = range(&[(Introduced, "0"), (Last, "3.2.0")]);
        assert_eq!(within("v3", &last), Within::Unknown);
        assert_eq!(within("v3.2", &last), Within::Unknown);
        assert_eq!(within("v2", &last), Within::Yes(None));
        let every = range(&[(Introduced, "0")]);
        assert_eq!(within("main", &every), Within::Yes(None));
        assert_eq!(within("v1", &range(&[(Introduced, "one")])), Within::Unknown);
    }

    #[test]
    fn a_record_of_single_versions_names_a_loose_one_only_as_perhaps() {
        let ci = Language::GithubActions;
        let is = |text: &str, listed: &str| {
            Meant::read(ci, text, Given::by_tag(text)).is(ci, listed)
        };
        assert_eq!(is("v1.2.0", "1.2.0"), Within::Yes(None));
        assert_eq!(is("v1.0.0", "1"), Within::No, "the tag `1` is not 1.0.0");
        assert_eq!(is("v1", "1.2.0"), Within::Unknown);
        assert_eq!(is("v2", "1.2.0"), Within::No);
        assert_eq!(is("main", "1.2.0"), Within::Unknown);
    }

    #[test]
    fn a_reader_is_told_what_a_loose_version_stands_for_and_where_it_is() {
        let named = |given, by_comment, lines: &[u32]| Named {
            given,
            by_comment,
            lines: lines.to_vec(),
        };
        let start = named(Given::Start, true, &[4, 9, 12]);
        let said = start.stands_for("v4");
        assert_eq!(said.as_deref(), Some("every 4.x, by its comment"));
        assert_eq!(start.place().as_deref(), Some("lines 4, 9 and 12"));
        let branch = named(Given::Nothing, false, &[4]);
        assert_eq!(branch.stands_for("main").as_deref(), Some("any version"));
        assert_eq!(branch.place().as_deref(), Some("line 4"));
        let whole = Named::default();
        assert_eq!((whole.stands_for("1.0.0"), whole.place()), (None, None));
    }
}
