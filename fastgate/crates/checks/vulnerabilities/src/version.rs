//! Compares versions as each registry orders them, and reads an advisory's ranges with them.

use crate::language::Language;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// A version that can be compared with others of its own language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Version {
    Dotted(Dotted),
    Python(Box<pep440_rs::Version>),
}

/// Numbers with dots, then a pre-release: SemVer's order, which NuGet and Go share, for any count
/// of numbers. Advisories hold bounds such as `0.65` and `6.3.123.0` that SemVer itself refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dotted {
    /// Without the zeros at the end, so `1.0` is `1.0.0`.
    numbers: Vec<u64>,
    pre: Vec<Word>,
}

/// One word of a pre-release. A number comes before a text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Word {
    Number(u128),
    Text(String),
}

impl Version {
    /// `None` when the text is not a version of this language.
    pub(crate) fn read(language: Language, text: &str) -> Option<Self> {
        let text = text.trim();
        match language {
            Language::Python => text.parse().ok().map(|v| Self::Python(Box::new(v))),
            Language::Dotnet => Dotted::read(&text.to_lowercase()).map(Self::Dotted),
            Language::Rust | Language::Npm | Language::Go | Language::GithubActions => {
                Dotted::read(text).map(Self::Dotted)
            }
        }
    }

    fn compare(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Dotted(a), Self::Dotted(b)) => Some(a.cmp(b)),
            (Self::Python(a), Self::Python(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }
}

impl Dotted {
    pub(crate) fn read(text: &str) -> Option<Self> {
        let text = text.strip_prefix(['v', '=']).unwrap_or(text);
        let text = text.split_once('+').map_or(text, |(version, _)| version);
        let (numbers, pre) = match text.split_once('-') {
            Some((numbers, pre)) => (numbers, Some(pre)),
            None => (text, None),
        };
        let mut numbers = (numbers.split('.').map(number)).collect::<Option<Vec<u64>>>()?;
        while numbers.last() == Some(&0) {
            numbers.pop();
        }
        let word = |word: &str| match number(word) {
            Some(number) => Word::Number(number),
            None => Word::Text(word.to_owned()),
        };
        let pre = pre.map(|pre| pre.split('.').map(word).collect());
        Some(Self {
            numbers,
            pre: pre.unwrap_or_default(),
        })
    }

    /// The first release whose numbers start with `start`.
    pub(crate) fn first(start: &[u64]) -> Self {
        let mut numbers = start.to_vec();
        while numbers.last() == Some(&0) {
            numbers.pop();
        }
        let pre = Vec::new();
        Self { numbers, pre }
    }

    pub(crate) fn starts_with(&self, start: &[u64]) -> bool {
        let numbers = self.numbers.iter().chain(std::iter::repeat(&0));
        start.iter().zip(numbers).all(|(a, b)| a == b)
    }

    /// A version right after this one, with none that a list can name between them.
    pub(crate) fn after(&self) -> Self {
        let mut after = self.clone();
        if after.pre.is_empty() {
            after.numbers.resize(after.numbers.len().max(3), 0);
            after.numbers.push(1);
        } else {
            after.pre.push(Word::Number(0));
        }
        after
    }
}

pub(crate) fn number<N: std::str::FromStr>(text: &str) -> Option<N> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| text.parse().ok()).flatten()
}

impl Ord for Dotted {
    fn cmp(&self, other: &Self) -> Ordering {
        let released = |v: &Self| v.pre.is_empty();
        (self.numbers.cmp(&other.numbers))
            .then_with(|| released(self).cmp(&released(other)))
            .then_with(|| self.pre.cmp(&other.pre))
    }
}

impl PartialOrd for Dotted {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// What happens at one version of a range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Edge {
    /// Affected from here on.
    #[serde(rename = "i")]
    Introduced,
    /// Not affected from here on, because this version has the fix.
    #[serde(rename = "f")]
    Fixed,
    /// The last affected version.
    #[serde(rename = "l")]
    Last,
    /// Not known to be affected from here on, and not said to be fixed.
    #[serde(rename = "b")]
    Before,
}

/// A range of versions, as the events of its record.
pub(crate) type Range = Vec<(Edge, String)>;

/// Whether a version is in a range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Within {
    No,
    /// With the first fixed version after it, when the range names one.
    Yes(Option<String>),
    /// A bound of the range cannot be compared.
    Unknown,
}

/// Walks the events up to `version` in the order of versions: the last one says whether it is
/// affected.
pub(crate) fn within(language: Language, version: &Version, range: &Range) -> Within {
    let mut events = Vec::with_capacity(range.len());
    for (edge, text) in range {
        // `0` stands for "before every version", also before `0.0.0-alpha`.
        let first = *edge == Edge::Introduced && text == "0";
        let at = match first {
            true => None,
            false => match Version::read(language, text) {
                Some(at) => Some(at),
                None => return Within::Unknown,
            },
        };
        events.push((at, *edge, text));
    }
    // At one version, the end of one range comes before the start of the next, and a range that
    // starts and ends there holds that version alone.
    let rank = |edge: &Edge| match edge {
        Edge::Fixed | Edge::Before => 0,
        Edge::Introduced => 1,
        Edge::Last => 2,
    };
    events.sort_by(|(a, x, _), (b, y, _)| {
        let versions = match (a, b) {
            (Some(a), Some(b)) => a.compare(b).unwrap_or(Ordering::Equal),
            (a, b) => a.is_some().cmp(&b.is_some()),
        };
        versions.then(rank(x).cmp(&rank(y)))
    });
    let mut affected = false;
    let mut fix = None;
    for (at, edge, text) in events {
        let order = at.map_or(Some(Ordering::Greater), |at| version.compare(&at));
        let Some(order) = order else {
            return Within::Unknown;
        };
        match edge {
            Edge::Introduced if order.is_ge() => affected = true,
            Edge::Fixed | Edge::Before if order.is_ge() => affected = false,
            Edge::Last if order.is_gt() => affected = false,
            Edge::Fixed if fix.is_none() => fix = Some(text.clone()),
            _ => {}
        }
    }
    match affected {
        true => Within::Yes(fix),
        false => Within::No,
    }
}

/// Whether two texts name the same version.
pub(crate) fn same(language: Language, version: &Version, text: &str) -> bool {
    Version::read(language, text)
        .is_some_and(|other| version.compare(&other) == Some(Ordering::Equal))
}

/// Whether the fix keeps the release numbers through the first nonzero one. A different major
/// version of a Go module has its own path.
pub(crate) fn near(language: Language, from: &str, to: &str) -> bool {
    match (Version::read(language, from), Version::read(language, to)) {
        (Some(Version::Dotted(a)), Some(Version::Dotted(b))) => {
            language == Language::Go || near_numbers(&a.numbers, &b.numbers)
        }
        (Some(Version::Python(a)), Some(Version::Python(b))) => {
            a.epoch() == b.epoch() && near_numbers(a.release(), b.release())
        }
        _ => false,
    }
}

fn near_numbers(from: &[u64], to: &[u64]) -> bool {
    match from.iter().position(|&n| n != 0) {
        Some(first) => to.starts_with(&from[..=first]),
        None => to.iter().all(|&n| n == 0),
    }
}

/// The later of two versions. One that cannot be compared loses.
pub(crate) fn later(language: Language, a: String, b: String) -> String {
    match (Version::read(language, &a), Version::read(language, &b)) {
        (Some(x), Some(y)) if x.compare(&y) == Some(Ordering::Less) => b,
        (None, Some(_)) => b,
        _ => a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Language::{Dotnet, Npm, Python, Rust};

    fn rising(language: Language, versions: &[&str]) {
        let read: Vec<_> = (versions.iter())
            .map(|v| Version::read(language, v).unwrap_or_else(|| panic!("{v} reads")))
            .collect();
        for (at, a) in read.iter().enumerate() {
            for (to, b) in read.iter().enumerate() {
                assert_eq!(a.compare(b), Some(at.cmp(&to)), "{versions:?}: {at} {to}");
            }
        }
    }

    #[test]
    fn versions_rise_as_their_registry_orders_them() {
        // The example of the SemVer document, with the short and long forms advisories hold.
        let semver = [
            "0.65",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.0.7",
            "1.2",
            "1.10.0",
            "2026.04.1",
        ];
        rising(Rust, &semver);
        rising(Npm, &semver);
        rising(
            Dotnet,
            &["6.0.0-Preview.1", "6.0.0-preview.2", "6.0", "6.0.0.1"],
        );
        rising(
            Python,
            &["1.0.dev1", "1.0a1", "1.0rc1", "1.0", "1.0.post1", "1!0.5"],
        );
        assert!(same(
            Rust,
            &Version::read(Rust, "v1.0+abc").expect("reads"),
            "1.0.0"
        ));
        assert!(same(
            Python,
            &Version::read(Python, "1.0").expect("reads"),
            "1.0.0"
        ));
        for text in ["", "1.x", "latest", "1.0.0rc1", "1..2"] {
            assert_eq!(Version::read(Npm, text), None, "{text}");
        }
    }

    fn range(events: &[(Edge, &str)]) -> Range {
        events.iter().map(|(e, v)| (*e, (*v).to_owned())).collect()
    }

    fn at(version: &str, range: &Range) -> Within {
        within(Rust, &Version::read(Rust, version).expect("reads"), range)
    }

    #[test]
    fn a_range_is_read_from_its_events_in_any_order() {
        use Edge::{Before, Fixed, Introduced, Last};
        let two = range(&[
            (Introduced, "0"),
            (Introduced, "2.0.0"),
            (Fixed, "1.2.3"),
            (Fixed, "2.0.5"),
        ]);
        let fix = |version: &str| Within::Yes(Some(version.to_owned()));
        assert_eq!(at("0.0.0-alpha", &two), fix("1.2.3"));
        assert_eq!(at("1.2.3-rc.1", &two), fix("1.2.3"));
        assert_eq!(at("1.2.3", &two), Within::No);
        assert_eq!(at("2.0.0", &two), fix("2.0.5"));
        assert_eq!(at("2.0.5", &two), Within::No);
        let last = range(&[(Introduced, "1.0.0"), (Last, "1.4.0")]);
        assert_eq!(at("1.4.0", &last), Within::Yes(None));
        assert_eq!(at("1.4.1", &last), Within::No);
        assert_eq!(at("0.9.0", &last), Within::No);
        let known = range(&[(Introduced, "0"), (Before, "1.4.0")]);
        assert_eq!(at("1.3.0", &known), Within::Yes(None));
        assert_eq!(at("1.4.0", &known), Within::No);
        let open = range(&[(Introduced, "1.0.0")]);
        assert_eq!(at("9.0.0", &open), Within::Yes(None));
        assert_eq!(at("1.0.0", &range(&[(Introduced, "one")])), Within::Unknown);
        assert_eq!(at("1.0.0", &range(&[])), Within::No);
    }

    #[test]
    fn events_at_one_version_end_a_range_before_they_start_the_next() {
        use Edge::{Fixed, Introduced, Last};
        let single = range(&[(Last, "1.2.0"), (Introduced, "1.2.0")]);
        assert_eq!(at("1.2.0", &single), Within::Yes(None));
        assert_eq!(at("1.2.1", &single), Within::No);
        let next = range(&[
            (Introduced, "1.2.0"),
            (Fixed, "1.2.0"),
            (Introduced, "1.0.0"),
        ]);
        assert_eq!(at("1.2.0", &next), Within::Yes(None), "the next range");
    }

    #[test]
    fn the_later_fix_wins() {
        let later = |a: &str, b: &str| later(Rust, a.to_owned(), b.to_owned());
        assert_eq!(later("1.9.0", "1.10.0"), "1.10.0");
        assert_eq!(later("1.10.0", "1.9.0"), "1.10.0");
        assert_eq!(later("?", "1.9.0"), "1.9.0");
    }
}
