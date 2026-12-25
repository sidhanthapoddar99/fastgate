//! Exact suffix check for a glob pattern: whether any path matching the pattern can end with a
//! given file extension, such as `.rs`.

use crate::select::braces::alternatives;
use std::iter::Peekable;
use std::str::Chars;

/// Whether `pattern` can match at least one path ending with `suffix`.
pub(super) fn can_match_ext(pattern: &str, suffix: &str) -> bool {
    let Some(alts) = alternatives(pattern) else {
        return true;
    };
    alts.iter().any(|alt| {
        let leaf = alt.rsplit('/').next().unwrap_or(alt);
        leaf == "**" || leaf_matches_suffix(leaf, suffix)
    })
}

fn leaf_matches_suffix(leaf: &str, suffix: &str) -> bool {
    let want: Vec<char> = suffix.chars().collect();
    let mut dp = vec![false; want.len() + 1];
    dp[0] = true;
    let mut chars = leaf.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' if dp.iter().any(|&on| on) => dp.fill(true),
            '*' => {}
            '?' => dp = step(&dp, &want, |_| true),
            '[' => match take_class(&mut chars) {
                Some(class) => dp = step(&dp, &want, |c| class_matches(&class, c)),
                None => dp = step(&dp, &want, |c| c == '['),
            },
            '\\' => {
                let lit = chars.next().unwrap_or('\\');
                dp = step(&dp, &want, |c| c == lit);
            }
            lit => dp = step(&dp, &want, |c| c == lit),
        }
    }
    *dp.last().unwrap_or(&false)
}

fn step(dp: &[bool], want: &[char], matches: impl Fn(char) -> bool) -> Vec<bool> {
    let mut next = vec![false; dp.len()];
    next[0] = dp[0];
    for (i, &w) in want.iter().enumerate() {
        if dp[i] && matches(w) {
            next[i + 1] = true;
        }
    }
    next
}

fn take_class(chars: &mut Peekable<Chars<'_>>) -> Option<String> {
    let mut probe = chars.clone();
    let mut body = String::new();
    if let Some(&first) = probe.peek()
        && matches!(first, '!' | '^')
    {
        body.push(probe.next()?);
    }
    if probe.peek() == Some(&']') {
        body.push(probe.next()?);
    }
    for ch in probe.by_ref() {
        if ch == ']' {
            *chars = probe;
            return Some(body);
        }
        body.push(ch);
    }
    None
}

fn class_matches(class: &str, target: char) -> bool {
    let (neg, body) = class
        .strip_prefix('!')
        .or_else(|| class.strip_prefix('^'))
        .map_or((false, class), |rest| (true, rest));
    let mut hit = false;
    let mut chars = body.chars().peekable();
    while let Some(lo) = chars.next() {
        if chars.peek() == Some(&'-') {
            let mut after = chars.clone();
            after.next();
            if let Some(hi) = after.next() {
                chars = after;
                if lo <= target && target <= hi {
                    hit = true;
                }
                continue;
            }
        }
        if lo == target {
            hit = true;
        }
    }
    if neg { !hit } else { hit }
}

#[cfg(test)]
mod tests {
    use super::can_match_ext;

    #[test]
    fn glob_suffix_check_distinguishes_rust_and_data_patterns() {
        for yes in [
            "a/lib.rs",
            "a/*.rs",
            "a/**/*.rs",
            "a/**",
            "a/*",
            "a/*.{rs,toml}",
            "a/*.r?",
            "a/*.r[st]",
            "a/*.r[!a]",
        ] {
            assert!(can_match_ext(yes, ".rs"), "expected true for `{yes}`");
        }
        for no in [
            "a/schema.json",
            "a/*.json",
            "a/**/*.yaml",
            "a/*.{json,yaml}",
            "a/*.r[ab]",
            "a/*.r[!s]",
            "a/Cargo.toml",
        ] {
            assert!(!can_match_ext(no, ".rs"), "expected false for `{no}`");
        }
    }
}
