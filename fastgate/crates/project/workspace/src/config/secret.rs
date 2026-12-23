//! How a secret value is hidden wherever a value is shown: the logs and the terminal of a run, and
//! the config views. People without that access read all of them. Which names mark a secret is
//! `fastgate_base::secret`.

use aho_corasick::AhoCorasick;
use fastgate_base::secret::{MASK, url_password_spans, url_passwords};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// Secret values, and the search that finds all of them in one pass over a text.
///
/// The values lie in groups, each at least twice as large as the next, and each group builds its
/// own search when the first text is asked about. A new value joins a group only when that makes
/// the group half as large again, so a set that grows by one value at a time, as a run's does with
/// each database copy, builds each value into few searches, however often it is asked in between.
/// A clone copies no value.
#[derive(Debug, Clone, Default)]
pub struct Secrets {
    groups: Vec<Arc<Group>>,
}

#[derive(Debug)]
struct Group {
    /// Sorted, none empty and none in another group.
    values: Vec<String>,
    search: OnceLock<AhoCorasick>,
}

impl Group {
    fn search(&self) -> &AhoCorasick {
        self.search
            .get_or_init(|| AhoCorasick::new(&self.values).expect("the secrets fit one search"))
    }
}

impl Secrets {
    /// These secrets and `values`, in any order. An empty value hides nothing.
    pub fn with(mut self, values: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut new: Vec<String> = values
            .into_iter()
            .map(Into::into)
            .filter(|value: &String| !value.is_empty() && !self.holds(value))
            .collect();
        new.sort_unstable();
        new.dedup();
        if new.is_empty() {
            return self;
        }
        let fresh = new.len();
        while let Some(last) = (self.groups).pop_if(|last| last.values.len() < 2 * new.len()) {
            new.extend(last.values.iter().cloned());
        }
        if new.len() > fresh {
            new.sort_unstable();
        }
        self.groups.push(Arc::new(Group {
            values: new,
            search: OnceLock::new(),
        }));
        self
    }

    fn holds(&self, value: &String) -> bool {
        (self.groups.iter()).any(|group| group.values.binary_search(value).is_ok())
    }

    /// Whether any of the values is in `text`.
    pub fn found_in(&self, text: &str) -> bool {
        self.groups
            .iter()
            .any(|group| group.search().is_match(text))
    }

    /// `text` with each URL password and each occurrence of the values masked. Secrets that
    /// overlap are one mask, and a mask that `text` already holds stays one.
    pub fn mask(&self, text: &str) -> String {
        let marks = text.match_indices(MASK);
        let mut spans: Vec<Range<usize>> = url_password_spans(text)
            .chain(marks.map(|(at, mark)| at..at + mark.len()))
            .collect();
        for group in &self.groups {
            let found = group.search().find_overlapping_iter(text);
            spans.extend(found.map(|found| found.range()));
        }
        if spans.is_empty() {
            return text.to_owned();
        }
        spans.sort_unstable_by_key(|span| span.start);
        let mut spans = spans.into_iter().peekable();
        let mut out = String::with_capacity(text.len());
        let mut shown = 0;
        while let Some(mut span) = spans.next() {
            while let Some(next) = spans.next_if(|next| next.start < span.end) {
                span.end = span.end.max(next.end);
            }
            out.push_str(&text[shown..span.start]);
            out.push_str(MASK);
            shown = span.end;
        }
        out.push_str(&text[shown..]);
        out
    }
}

/// `text` with the password of each of its URLs masked wherever `text` holds it.
pub(crate) fn mask_url_passwords(text: &str) -> String {
    Secrets::default().with(url_passwords(text)).mask(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(text: &str, values: &[&str]) -> String {
        Secrets::default().with(values.iter().copied()).mask(text)
    }

    #[test]
    fn every_occurrence_is_masked_and_what_overlaps_is_one_mask() {
        // Each row: the values, the text, and the text with each of them masked.
        let rows: [(&[&str], &str, &str); 9] = [
            // One value holds another, at its start, inside it and at its end, in any order.
            (
                &["prod", "prod_live_sk"],
                "a prod_live_sk b",
                "a [redacted] b",
            ),
            (
                &["sk_live_7", "live"],
                "sk_live_7 live",
                "[redacted] [redacted]",
            ),
            // The longer one does not end here, so the shorter one alone is masked.
            (&["ab", "abcd"], "abc", "[redacted]c"),
            // Two that overlap, a value that overlaps itself, and two that only touch.
            (&["abc123", "123xyz"], "abc123xyz", "[redacted]"),
            (&["aba"], "ababa aba", "[redacted] [redacted]"),
            (&["ab", "cd"], "abcd", "[redacted][redacted]"),
            // A mask from before, alone, touched by a value and overlapped by one.
            (
                &["e", "d]x"],
                "[redacted] e [redacted]x",
                "[redacted] [redacted] [redacted]",
            ),
            // Characters of several bytes, and the empty value, which hides nothing.
            (
                &["ключ", "ч", ""],
                "мой ключ, чай",
                "мой [redacted], [redacted]ай",
            ),
            // A URL password no value names, with a value that reaches into it.
            (&["u:pw"], "db://u:pw12@h", "db://[redacted]@h"),
        ];
        for (values, text, masked) in rows {
            assert_eq!(mask(text, values), masked, "{values:?}");
        }
    }

    /// A set that grew value by value finds what a set made at once finds, and has built few
    /// searches for it, with every value in one group only.
    #[test]
    fn a_set_that_grows_builds_no_value_into_many_searches() {
        let value = |n: u32| format!("copy-{n:04}-{:08x}", n.wrapping_mul(0x9e37_79b9));
        let mut grown = Secrets::default();
        let mut built = 0;
        for n in 0..1000 {
            let (before, had) = (grown.clone(), value(n / 2));
            grown = before.clone().with([value(n), had]);
            let fresh = |group: &&Arc<Group>| !before.groups.iter().any(|g| Arc::ptr_eq(g, group));
            built += grown
                .groups
                .iter()
                .filter(fresh)
                .map(|g| g.values.len())
                .sum::<usize>();
            assert_eq!(grown.mask(&format!("<{}>", value(n))), "<[redacted]>");
        }
        assert_eq!(
            grown.groups.iter().map(|g| g.values.len()).sum::<usize>(),
            1000
        );
        assert!(
            grown.groups.len() <= 10,
            "{} searches for a text",
            grown.groups.len()
        );
        assert!(
            built <= 10 * 1000,
            "{built} values were built into searches"
        );
        let text: String = (0..1000).map(|n| value(n) + ",").collect();
        assert_eq!(grown.mask(&text), format!("{MASK},").repeat(1000));
        assert!(grown.found_in(&value(7)) && !grown.found_in("copy-0007-"));
    }

    #[test]
    fn a_url_password_is_found_and_masked_wherever_a_shell_command_or_an_output_line_holds_it() {
        // Each row: the text, its passwords, and the text with each of them masked.
        let rows: [(&str, &[&str], &str); 5] = [
            // Quoted, and with another word joined to the closing quote.
            (
                "echo 'https://public.example/some/path' 'https://user:firstPass74@a.example'EMAIL=reader@example.invalid 'https://user:secondPass85@b.example'",
                &["firstPass74", "secondPass85"],
                "echo 'https://public.example/some/path' 'https://user:[redacted]@a.example'EMAIL=reader@example.invalid 'https://user:[redacted]@b.example'",
            ),
            // Before a shell separator, and as a shell default.
            (
                "echo https://user:configuredPass71@configured.invalid;EMAIL=reader@example.invalid; echo ${UPSTREAM:-https://user:defaultPass82@fallback.invalid}; cat producer-urls.txt",
                &["configuredPass71", "defaultPass82"],
                "echo https://user:[redacted]@configured.invalid;EMAIL=reader@example.invalid; echo ${UPSTREAM:-https://user:[redacted]@fallback.invalid}; cat producer-urls.txt",
            ),
            // The brace that ends a shell default does not hide the password before it.
            (
                "${UPSTREAM:-https://u:sample@db},${CONTACT:-ops@example.invalid}",
                &["sample"],
                "${UPSTREAM:-https://u:[redacted]@db},${CONTACT:-ops@example.invalid}",
            ),
            (
                "from the tool: https://user:produced;raw'Pass@produced.invalid",
                &["produced;raw'Pass"],
                "from the tool: https://user:[redacted]@produced.invalid",
            ),
            // A bare endpoint and email assignment can also be a valid userinfo password.
            (
                "https://build.example:8443;notify=ops@example.test",
                &["8443;notify=ops"],
                "https://build.example:[redacted]@example.test",
            ),
        ];
        for (text, passwords, masked) in rows {
            assert_eq!(
                fastgate_base::secret::url_passwords(text).collect::<Vec<_>>(),
                passwords,
                "{text}"
            );
            assert_eq!(mask(text, &[]), masked);
        }
    }
}
