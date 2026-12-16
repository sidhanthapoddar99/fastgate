//! How a secret value is hidden wherever a value is shown: the logs and the terminal of a run, and
//! the config views. People without that access read all of them. Which names mark a secret is
//! `fastgate_base::secret`.

use fastgate_base::secret::MASK;
use std::ops::Range;

/// The userinfo password in every URL within an environment value, filter or argument.
pub fn url_passwords(value: &str) -> impl Iterator<Item = &str> {
    url_password_ranges(value).map(|span| &value[span])
}

fn url_password_ranges(text: &str) -> impl Iterator<Item = Range<usize>> {
    text.match_indices("://").filter_map(|(scheme_end, _)| {
        let before_scheme = text[..scheme_end]
            .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        let scheme = text[before_scheme.len()..scheme_end]
            .trim_start_matches(|c: char| !c.is_ascii_alphabetic());
        if scheme.is_empty() {
            return None;
        }
        let start = scheme_end + 3;
        let userinfo = url_userinfo(&text[start..])?;
        let (user, password) = userinfo.split_once(':')?;
        let password_start = start + user.len() + 1;
        (!password.is_empty()).then_some(password_start..password_start + password.len())
    })
}

/// RFC 3986 userinfo is unreserved characters, percent escapes, sub-delimiters and a colon.
/// Its first raw @ separates it from the host. An email beyond this authority cannot extend it.
fn url_userinfo(authority: &str) -> Option<&str> {
    let bytes = authority.as_bytes();
    let mut end = 0;
    loop {
        match *bytes.get(end)? {
            b'@' => return Some(&authority[..end]),
            b'%' if bytes
                .get(end + 1..end + 3)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit)) =>
            {
                end += 3
            }
            byte if byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:".contains(&byte) => end += 1,
            _ => return None,
        }
    }
}

/// Masks URL passwords and each occurrence of the nonempty values, in any order: where two
/// values start at one place, the longest is masked.
/// Preserves existing markers and covers overlapping secrets in one pass.
pub fn mask_values(text: &str, values: &[impl AsRef<str>]) -> String {
    let mut passwords = url_password_ranges(text).peekable();
    if values.is_empty() && passwords.peek().is_none() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut span: Option<Range<usize>> = None;
    for (at, _) in text.char_indices() {
        let url_len = passwords
            .next_if(|password| password.start == at)
            .map_or(0, |password| password.len());
        let len = masked_len(&text[at..], values).max(url_len);
        if len == 0 {
            continue;
        }
        if let Some(active) = span.as_mut()
            && at < active.end
        {
            active.end = active.end.max(at + len);
            continue;
        }
        if let Some(covered) = span.replace(at..at + len) {
            out.push_str(&text[cursor..covered.start]);
            out.push_str(MASK);
            cursor = covered.end;
        }
    }
    if let Some(covered) = span {
        out.push_str(&text[cursor..covered.start]);
        out.push_str(MASK);
        cursor = covered.end;
    }
    out.push_str(&text[cursor..]);
    out
}

fn masked_len(tail: &str, values: &[impl AsRef<str>]) -> usize {
    let secret = values
        .iter()
        .map(AsRef::as_ref)
        .filter(|value| !value.is_empty() && tail.starts_with(value))
        .map(str::len)
        .max()
        .unwrap_or(0);
    let marker = if tail.starts_with(MASK) {
        MASK.len()
    } else {
        0
    };
    secret.max(marker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_in_any_order_mask_the_longest_match() {
        let values = ["prod", "prod_live_sk_9f8e7d6c"];
        assert_eq!(
            mask_values("key prod_live_sk_9f8e7d6c", &values),
            "key [redacted]"
        );
    }

    #[test]
    fn url_passwords_mark_secrets() {
        assert_eq!(
            url_passwords("postgres://app:s3cret@db:5432/x").collect::<Vec<_>>(),
            ["s3cret"]
        );
        assert_eq!(url_passwords("https://example.com/a@b").next(), None);
        assert_eq!(url_passwords("https://user@example.com").next(), None);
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
            assert_eq!(url_passwords(text).collect::<Vec<_>>(), passwords, "{text}");
            assert_eq!(mask_values(text, &[] as &[&str]), masked);
        }
    }
}
