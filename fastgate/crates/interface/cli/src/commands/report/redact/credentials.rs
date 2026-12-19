//! Credentials found by where they stand, for text whose secrets no rule knows by value, such as
//! an old run's log: the value after a name that marks a secret, as an assignment, a label, a
//! flag or a URL's query field; the word after `Bearer` or `Basic`; and the user part of a URL
//! that has no password. The names are those live output hides by, from `fastgate_base::secret`,
//! so an ordinary value of a wider name, such as `--private myrepo`, stays.

use fastgate_base::secret::{Always, MASK, hides, is_secret_name};
use std::ops::Range;

/// `text` with each credential found by its context masked, and how many were.
pub(super) fn masked(text: &str) -> (String, usize) {
    let mut spans = found(text);
    if spans.is_empty() {
        return (text.to_owned(), 0);
    }
    spans.sort_by_key(|span| span.start);
    let (mut out, mut at, mut count) = (String::with_capacity(text.len()), 0, 0);
    for span in spans {
        if span.end <= at {
            continue;
        }
        let start = span.start.max(at);
        out.push_str(&text[at..start]);
        if start == span.start {
            out.push_str(MASK);
            count += 1;
        }
        at = span.end;
    }
    out.push_str(&text[at..]);
    (out, count)
}

/// Every credential's place in `text`, in no order and possibly overlapping.
fn found(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    for (at, &byte) in bytes.iter().enumerate() {
        let span = match byte {
            b'=' | b':' => labelled(text, at),
            b' ' => flagged(text, at),
            b'@' => user_part(text, at),
            b'B' | b'b' => scheme(text, at),
            _ => None,
        };
        spans.extend(span);
    }
    spans
}

/// The value after `name=`, `name: `, `"name": "…"` or its escaped spelling, when the name marks
/// a secret. `::`, `==` and `=>` join code, not a name and a value.
fn labelled(text: &str, at: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let next = bytes.get(at + 1).copied();
    if matches!(next, Some(b':' | b'=' | b'>')) || (at > 0 && matches!(bytes[at - 1], b':' | b'='))
    {
        return None;
    }
    let name = name_before(text, at)?;
    let value = value_after(text, at + 1)?;
    let value = after_scheme(text, value);
    let shown = &text[value.clone()];
    (shown != MASK && hides(name, shown, Always::Commands)).then_some(value)
}

/// The name that ends right before `at`, past a few spaces and a closing quote, escaped or not,
/// so `"name" : value` and `name = value` read as `name:value` does.
fn name_before(text: &str, at: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut end = at;
    while end > 0 && at - end < 4 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    if end > 0 && matches!(bytes[end - 1], b'"' | b'\'') {
        end -= 1;
        if end > 0 && bytes[end - 1] == b'\\' {
            end -= 1;
        }
    }
    let start = (0..end)
        .rev()
        .take(64)
        .take_while(|&i| bytes[i].is_ascii_alphanumeric() || b"_.-".contains(&bytes[i]))
        .last()?;
    Some(&text[start..end])
}

/// The value that starts at `from` after a few spaces and an opening quote: up to its closing
/// quote, or to the first character that cannot be part of an unquoted value.
fn value_after(text: &str, from: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let mut start = from;
    while start < bytes.len() && start - from < 4 && matches!(bytes[start], b' ' | b'\t') {
        start += 1;
    }
    let quote = match bytes.get(start..) {
        Some([b'\\', q @ (b'"' | b'\''), ..]) => {
            start += 2;
            Some(*q)
        }
        Some([q @ (b'"' | b'\''), ..]) => {
            start += 1;
            Some(*q)
        }
        _ => None,
    };
    let rest = &text[start..];
    let end = match quote {
        Some(q) => rest
            .find(|c: char| c == char::from(q) || c == '\\' || c == '\n')
            .unwrap_or(rest.len()),
        // A view's aside, such as `(text, left out)`, says what stood there; it is no value.
        None if rest.starts_with('(') && aside(rest) => return None,
        None => rest.find(stops).unwrap_or(rest.len()),
    };
    (end > 0).then(|| start..start + end)
}

/// Whether `rest` opens with a view's own aside: brackets that close with
/// [`LEFT_OUT`](crate::commands::report::config::LEFT_OUT).
fn aside(rest: &str) -> bool {
    rest.find(')')
        .is_some_and(|end| rest[..=end].ends_with(crate::commands::report::config::LEFT_OUT))
}

/// A character no unquoted value runs past.
fn stops(c: char) -> bool {
    c.is_whitespace() || "\"'\\&,;)]}<>".contains(c)
}

/// `Bearer x` or `Basic x` as a value: the credential is the word after the scheme.
fn after_scheme(text: &str, value: Range<usize>) -> Range<usize> {
    let word = &text[value.clone()];
    let scheme = word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic");
    match scheme.then(|| word_after(text, value.end)).flatten() {
        Some(next) => next,
        None => value,
    }
}

/// The word after one space at `at`.
fn word_after(text: &str, at: usize) -> Option<Range<usize>> {
    let start = at + 1;
    if text.as_bytes().get(at) != Some(&b' ') || start > text.len() {
        return None;
    }
    let rest = &text[start..];
    let end = rest.find(stops).unwrap_or(rest.len());
    (end > 0).then(|| start..start + end)
}

/// The value after a flag that marks a secret, as in `--token abc`.
fn flagged(text: &str, at: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let start = (0..at)
        .rev()
        .take(64)
        .take_while(|&i| !bytes[i].is_ascii_whitespace() && !b"\"'".contains(&bytes[i]))
        .last()?;
    // A flag starts with an ASCII dash, so a word that does not, or is longer than the look
    // back, is no flag, and the slice below always starts on a character's first byte.
    if bytes[start] != b'-' {
        return None;
    }
    let flag = &text[start..at];
    if flag.contains('=') || !is_secret_name(flag) {
        return None;
    }
    let value = word_after(text, at)?;
    let shown = &text[value.clone()];
    (shown != MASK && hides(flag, shown, Always::Commands)).then_some(value)
}

/// The word after `Bearer ` or `Basic ` where it starts a word.
fn scheme(text: &str, at: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    if at > 0 && bytes[at - 1].is_ascii_alphanumeric() {
        return None;
    }
    let rest = &text[at..];
    let len = ["bearer", "basic"].into_iter().find_map(|scheme| {
        rest.get(..scheme.len())
            .filter(|word| word.eq_ignore_ascii_case(scheme))
            .map(|_| scheme.len())
    })?;
    let value = word_after(text, at + len)?;
    (&text[value.clone()] != MASK).then_some(value)
}

/// A URL's user part when it has no password, as in `https://token@host`: it is often a token.
fn user_part(text: &str, at: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let start = (0..at)
        .rev()
        .take(256)
        .take_while(|&i| {
            bytes[i].is_ascii_alphanumeric() || b"-._~%!$&'()*+,;=".contains(&bytes[i])
        })
        .last()?;
    (text[..start].ends_with("://") && start < at).then_some(start..at)
}
