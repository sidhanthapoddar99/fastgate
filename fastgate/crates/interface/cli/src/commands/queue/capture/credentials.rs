use fastgate_base::secret::{Always, hides, is_secret_name};
use std::ffi::OsString;

fn header(arg: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = arg.iter().position(|&b| b == b':')?;
    let key = arg[..colon].trim_ascii();
    let value = arg[colon + 1..].trim_ascii();
    (!key.is_empty()
        && key
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        && hides(key, value, Always::Commands))
    .then_some((key, value))
}

fn credential(value: &[u8]) -> &[u8] {
    let value = value.trim_ascii();
    let separator = value.iter().position(u8::is_ascii_whitespace);
    if let Some(at) = separator
        && [b"Bearer".as_slice(), b"Basic"]
            .iter()
            .any(|kind| value[..at].eq_ignore_ascii_case(kind))
    {
        return value[at..].trim_ascii();
    }
    value
}

fn assignment(arg: &[u8]) -> Option<(&[u8], &[u8])> {
    let eq = arg.iter().position(|&b| b == b'=')?;
    Some((&arg[..eq], &arg[eq + 1..]))
}

/// Header words end at whitespace or a comma outside a quoted string.
fn word_end(word: &[u8]) -> usize {
    let mut quoted = false;
    let mut bytes = word.iter().enumerate();
    while let Some((index, &byte)) = bytes.next() {
        match byte {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            b',' if !quoted => return index,
            byte if byte.is_ascii_whitespace() && !quoted => return index,
            _ => {}
        }
    }
    word.len()
}

fn add_value(secrets: &mut Vec<Vec<u8>>, value: &[u8]) {
    if value.iter().all(|&b| b == b'=') {
        return;
    }
    secrets.push(value.to_vec());
    if let [b'"', inner @ .., b'"'] = value {
        secrets.push(inner.to_vec());
        if inner.contains(&b'\\') {
            let mut decoded = Vec::new();
            let mut bytes = inner.iter().copied();
            while let Some(byte) = bytes.next() {
                decoded.push(if byte == b'\\' {
                    bytes.next().unwrap_or(byte)
                } else {
                    byte
                });
            }
            secrets.push(decoded);
        }
    }
}

fn header_values(secrets: &mut Vec<Vec<u8>>, key: &[u8], value: &[u8]) {
    let mut words = value;
    if key.eq_ignore_ascii_case(b"Authorization")
        || key.eq_ignore_ascii_case(b"Proxy-Authorization")
    {
        let (first, tail) = value.split_at(word_end(value));
        let tail = tail.trim_ascii_start();
        if !tail.is_empty()
            && !tail.starts_with(b"=")
            && !tail.starts_with(b",")
            && !first.contains(&b'"')
            && !first.contains(&b'=')
        {
            words = tail;
        }
    }

    secrets.push(words.to_vec());
    while !words.is_empty() {
        let start = words
            .iter()
            .position(|&b| !b.is_ascii_whitespace() && b != b',')
            .unwrap_or(words.len());
        words = &words[start..];
        let (word, rest) = words.split_at(word_end(words));
        add_value(secrets, word);
        if word.first() != Some(&b'"')
            && let Some((_, value)) = assignment(word)
        {
            add_value(secrets, value);
        }
        words = rest;
    }
}

/// The secrets of a command as `queue exec` hides them in its output: those in this process's
/// environment, and those [`of_arguments`] finds in its words after the program's name.
pub(super) fn secrets(argv: &[OsString]) -> Vec<Vec<u8>> {
    let mut secrets: Vec<_> = std::env::vars_os()
        .filter(|(key, value)| {
            hides(
                key.as_encoded_bytes(),
                value.as_encoded_bytes(),
                Always::Commands,
            )
        })
        .flat_map(|(_, value)| {
            let raw = value.into_encoded_bytes();
            let token = credential(&raw).to_vec();
            [raw, token]
        })
        .collect();
    let words: Vec<&[u8]> = argv.iter().skip(1).map(|a| a.as_encoded_bytes()).collect();
    secrets.extend(of_arguments(&words));
    secrets
}

/// The secrets a command's words hold: the value of a flag or a label whose name marks a secret,
/// and a request header's credentials, as `fastgate_base::secret` names them. None is empty.
pub(in crate::commands) fn of_arguments(words: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut secrets = Vec::new();
    let mut flag_before: Option<&[u8]> = None;
    for &arg in words {
        let direct_header = header(arg);
        let joined = assignment(arg);
        if let Some(flag) = flag_before.take()
            && hides(flag, arg, Always::Commands)
        {
            secrets.push(credential(arg).to_vec());
        }
        // A direct header is an argument by itself. A labelled value can also be a header.
        if direct_header.is_none() {
            if let Some((label, value)) = joined {
                if hides(label, value, Always::Commands) {
                    secrets.push(credential(value).to_vec());
                }
            } else if arg.starts_with(b"-") && is_secret_name(arg) {
                flag_before = Some(arg);
            }
        }
        if let Some((key, value)) =
            direct_header.or_else(|| joined.and_then(|(_, value)| header(value)))
        {
            header_values(&mut secrets, key, value);
        }
    }
    secrets.retain(|secret| !secret.is_empty());
    secrets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flag_or_label_that_either_old_list_named_hides_its_value() {
        let argv: Vec<OsString> = [
            "tool",
            "--sentry-dsn",
            "dsn-value-1",
            "--signing-key=key-value-2",
            "--private",
            "private-value-3",
            "--auth-token",
            "token-value-4",
            "Authorization: Bearer header-value-5",
            "--jobs",
            "8",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        let found = secrets(&argv);
        for value in [
            "dsn-value-1",
            "key-value-2",
            "private-value-3",
            "token-value-4",
            "header-value-5",
        ] {
            assert!(
                found.iter().any(|known| known == value.as_bytes()),
                "{value}"
            );
        }
        assert!(!found.iter().any(|known| known == b"8"));
    }

    #[test]
    fn an_empty_value_is_no_secret() {
        for words in [
            &["--password", ""][..],
            &["--password", "  "],
            &["--password="],
            &["--password=  "],
        ] {
            let words: Vec<&[u8]> = words.iter().map(|word| word.as_bytes()).collect();
            assert_eq!(of_arguments(&words), [] as [Vec<u8>; 0], "{words:?}");
        }
        // The quotes of an empty quoted value are text, and what they hold is not.
        let found = of_arguments(&[b"Authorization: Bearer \"\""]);
        assert!(!found.is_empty() && found.iter().all(|secret| secret == b"\"\""));
    }

    #[test]
    fn header_words_preserve_padding_and_decode_quoted_values() {
        let mut values = Vec::new();
        header_values(
            &mut values,
            b"Authorization",
            br#"Custom padded== "quoted \"word\", with spaces", parameter = "a=b""#,
        );
        for value in [
            b"padded==".as_slice(),
            br#"quoted "word", with spaces"#,
            b"a=b",
        ] {
            assert!(values.iter().any(|known| known == value), "{value:?}");
        }
        assert!(!values.iter().any(|value| value == b"=" || value == b"=="));
    }

    #[test]
    fn an_ordinary_value_after_a_wider_flag_stays_visible() {
        let argv: Vec<OsString> = [
            "gh",
            "repo",
            "create",
            "--private",
            "myrepo",
            "--sort-key",
            "name",
            "--primary-key=id",
            "--password",
            "x",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        let found = secrets(&argv);
        for visible in ["myrepo", "name", "id"] {
            assert!(
                !found.iter().any(|known| known == visible.as_bytes()),
                "{visible}"
            );
        }
        assert!(found.iter().any(|known| known == b"x"));
    }
}
