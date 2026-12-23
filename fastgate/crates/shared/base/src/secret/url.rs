//! The password in a URL's userinfo, wherever a value, an argument or a line of output holds one.

use super::MASK;
use std::ops::Range;

/// The userinfo password in every URL within an environment value, filter or argument.
pub fn url_passwords(value: &str) -> impl Iterator<Item = &str> {
    url_password_spans(value).map(|span| &value[span])
}

/// Where each URL password in `text` lies.
pub fn url_password_spans(text: &str) -> impl Iterator<Item = Range<usize>> {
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

/// `text` with [`MASK`] in place of all that stands before the host of each URL. A token often stands
/// there with no password beside it. A character that a URL may not hold there hides nothing.
pub fn without_userinfo(text: &str) -> String {
    let mut parts = text.split("://");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        out.push_str("://");
        let ends = |c: char| c.is_whitespace() || "/?#'\"`<>".contains(c);
        let authority = &part[..part.find(ends).unwrap_or(part.len())];
        match authority.rfind('@') {
            Some(at) => out.extend([MASK, &part[at..]]),
            None => out.push_str(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_before_the_host_of_each_url_is_hidden() {
        let text = "get https://ghp_1@github.com/a, 'ftp://u:p\u{e4}ss@h/x' and http://h/@scope/p";
        assert_eq!(
            without_userinfo(text),
            format!("get https://{MASK}@github.com/a, 'ftp://{MASK}@h/x' and http://h/@scope/p")
        );
        assert_eq!(without_userinfo("no url: a@b"), "no url: a@b");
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
}
