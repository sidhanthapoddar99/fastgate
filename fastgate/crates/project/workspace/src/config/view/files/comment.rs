//! What the comment on a key says about its normal value. The comments keep one form: `Normal:`
//! and then a value in backquotes, a place that says it when the key is not written, or words.

#[cfg(test)]
use serde_json::Value;

/// The sentence that gives the value a key has when nobody writes it starts with this.
const NORMAL: &str = "Normal: ";
/// The words before a place whose names or items count beside the key's own.
const BESIDE: [&str; 2] = [" besides ", "win over "];

/// A place that a comment names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::config) enum Wider {
    /// The boundary of a check.
    Boundary,
    /// The file of the boundary's language.
    Language,
    /// The top of a file with blocks or services.
    Top,
    /// `typescript.yaml`, for JavaScript.
    TypeScript,
    /// `checks` in the project's file.
    Checks,
}

const PLACES: [(&str, Wider); 7] = [
    ("the boundary's", Wider::Boundary),
    ("those of the boundary", Wider::Boundary),
    ("the language's file", Wider::Language),
    ("the recipe's", Wider::Top),
    ("the ones at the top", Wider::Top),
    ("as in `typescript.yaml`", Wider::TypeScript),
    ("those of `checks`", Wider::Checks),
];

/// The start of a key of `checks` itself, such as `checks.limit`.
const OF_CHECKS: &str = "`checks.";

/// Which wider places a key has besides its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::config) enum Takes {
    /// The first one that says something holds, when the key itself says nothing.
    First(Vec<Wider>),
    /// All of them count: the items of a list together, and the names of a table, where the nearest
    /// value of a name wins.
    All(Vec<Wider>),
}

/// The wider places that the comment `text` names.
pub(in crate::config) fn takes(text: &str) -> Takes {
    let text = unwrap(text);
    let beside = BESIDE.iter().find_map(|words| text.split_once(words));
    if let Some((_, rest)) = beside {
        let known = |(words, _): &&(&str, Wider)| rest.starts_with(words);
        let place = PLACES.iter().find(known).map(|(_, place)| *place);
        let of_checks = rest.starts_with(OF_CHECKS).then_some(Wider::Checks);
        if let Some(place) = place.or(of_checks) {
            return Takes::All(vec![place]);
        }
    }
    Takes::First(normal(&text).map_or_else(Vec::new, places))
}

/// The value that the comment `text` gives as the normal one.
#[cfg(test)]
pub(in crate::config) enum Normal {
    /// A value in backquotes, and no key.
    Value(Value),
    /// The key's empty value.
    Nothing,
    /// Another place, or words.
    Words,
}

/// What the comment `text` says about the normal value, if it says something. The schemas carry
/// the value itself, so only the test that makes them asks.
#[cfg(test)]
pub(in crate::config) fn normal_value(text: &str) -> Option<Normal> {
    let text = unwrap(text);
    let said = normal(&text)?;
    let word = said.strip_prefix('`').and_then(|rest| rest.split_once('`'));
    Some(match word {
        Some((word, _)) if places(said).is_empty() => {
            Normal::Value(serde_json::from_str(word).unwrap_or_else(|_| word.into()))
        }
        None if said.starts_with("none") => Normal::Nothing,
        _ => Normal::Words,
    })
}

/// Comments wrap at 100 columns; an explanation reads as one paragraph.
pub(in crate::config) fn unwrap(text: &str) -> String {
    let paragraphs = text.split("\n\n").map(|paragraph| {
        let lines: Vec<&str> = paragraph.split('\n').map(str::trim).collect();
        lines.join(" ")
    });
    paragraphs.collect::<Vec<_>>().join("\n\n")
}

/// The sentence about the normal value, without its full stop.
fn normal(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once(NORMAL)?;
    let sentence = rest.split(". ").next().unwrap_or(rest);
    Some(sentence.trim_end_matches('.'))
}

/// The places in a list such as `the language's file, then the boundary's`, in order. Any other
/// word in it says more than a place, so then it names none.
fn places(said: &str) -> Vec<Wider> {
    let place = |part: &str| {
        let known = PLACES.iter().find(|(words, _)| part == *words);
        let of_checks = part.starts_with(OF_CHECKS) && part.ends_with('`');
        known
            .map(|(_, place)| *place)
            .or(of_checks.then_some(Wider::Checks))
    };
    let all: Option<Vec<Wider>> = said.split(", then ").map(place).collect();
    all.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A comment, its normal value, and the places that it names.
    fn comments() -> Vec<(&'static str, Option<serde_json::Value>, Takes)> {
        let first = |places: &[Wider]| Takes::First(places.to_vec());
        let all = |place: Wider| Takes::All(vec![place]);
        vec![
            (
                "How long. Past it, red. Normal:\n`60m`.",
                Some("60m".into()),
                first(&[]),
            ),
            (
                "Normal: `false`, one call each.",
                Some(false.into()),
                first(&[]),
            ),
            ("Normal: `0`. More about it.", Some(0.into()), first(&[])),
            ("Normal: none.", None, first(&[])),
            ("Normal: `checks.limit`.", None, first(&[Wider::Checks])),
            ("Normal: the boundary's.", None, first(&[Wider::Boundary])),
            (
                "Normal: the boundary's, and none for a service.",
                None,
                first(&[]),
            ),
            (
                "Normal: as in\n`typescript.yaml`.",
                None,
                first(&[Wider::TypeScript]),
            ),
            (
                "Normal: the language's file, then `checks.limit`. More.",
                None,
                first(&[Wider::Language, Wider::Checks]),
            ),
            (
                "Services, besides those of the boundary. Normal: none.",
                None,
                all(Wider::Boundary),
            ),
            (
                "They win over `checks.env`, name by name. Normal: none.",
                None,
                all(Wider::Checks),
            ),
        ]
    }

    #[test]
    fn a_comment_gives_the_normal_value_or_the_place_that_has_it() {
        for (text, value, places) in comments() {
            let held = match normal_value(text) {
                Some(Normal::Value(value)) => Some(value),
                _ => None,
            };
            assert_eq!(held, value, "{text}");
            assert_eq!(takes(text), places, "{text}");
        }
    }
}
