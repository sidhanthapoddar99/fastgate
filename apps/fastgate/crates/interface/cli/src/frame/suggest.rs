//! The closest name to a typo, and the error for a name that is not one of a list. Commands that
//! take a name (a topic, a code, a command path) share this one copy.

use fastgate_diag::{Code, Diagnostic};

/// The candidate closest to `word`, when one is close enough to be a typo: normalized Levenshtein
/// of 0.6 or more, ignoring case.
pub(crate) fn closest<'a>(word: &str, candidates: &'a [String]) -> Option<&'a str> {
    candidates
        .iter()
        .map(|c| {
            let score = strsim::normalized_levenshtein(&word.to_lowercase(), &c.to_lowercase());
            (score, c)
        })
        .filter(|(score, _)| *score >= 0.6)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, c)| c.as_str())
}

/// The error for `name`, which is none of `candidates`. With a close match it notes the match and
/// its next step is `fix(match)`; without one, the next step is `fallback`.
pub(crate) fn unknown(
    code: &'static Code,
    cause: String,
    name: &str,
    candidates: &[String],
    fix: impl Fn(&str) -> String,
    fallback: &str,
) -> Diagnostic {
    let d = Diagnostic::error(code, cause);
    match closest(name, candidates) {
        Some(c) => d.note(format!("the closest match is `{c}`")).next(fix(c)),
        None => d.next(fallback),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typo_finds_the_closest_name() {
        let names = vec!["exit-codes".to_owned(), "selection".to_owned()];
        assert_eq!(closest("exit-code", &names), Some("exit-codes"));
        assert_eq!(closest("zzzz", &names), None);
    }

    #[test]
    fn levenshtein_prefers_the_one_letter_change() {
        let ids = vec!["FG1001".to_owned(), "FG1011".to_owned()];
        assert_eq!(closest("FG1O01", &ids), Some("FG1001"));
    }
}
