//! The flags a person set in `GOFLAGS`, read the way Go reads them.

use std::collections::BTreeMap;

/// The `GOFLAGS` a target's `go` sees: its own value, else the one fastgate inherited.
pub(crate) fn of(env: &BTreeMap<String, String>) -> Vec<u8> {
    env.get("GOFLAGS").map_or_else(
        || {
            std::env::var_os("GOFLAGS")
                .unwrap_or_default()
                .into_encoded_bytes()
        },
        |value| value.clone().into_bytes(),
    )
}

/// The value of the last flag `name`, which is the one that counts: `Some(None)` for a flag with
/// no value, and `None` when the flag is not there.
pub(crate) fn last<'a>(input: &'a [u8], name: &str) -> Option<Option<&'a [u8]>> {
    flags(input)
        .flatten()
        .filter(|(flag, _)| *flag == name.as_bytes())
        .map(|(_, value)| value)
        .last()
}

/// Each word of `input` as a flag's name and its value, `None` for a word that is no flag. A flag
/// of the test program may carry its `test.` prefix, which the name leaves out.
pub(crate) fn flags(input: &[u8]) -> impl Iterator<Item = Option<(&[u8], Option<&[u8]>)>> {
    words(input).map(|word| {
        let flag = word
            .strip_prefix(b"--")
            .or_else(|| word.strip_prefix(b"-"))?;
        let flag = flag.strip_prefix(b"test.").unwrap_or(flag);
        Some(match flag.iter().position(|&byte| byte == b'=') {
            Some(at) => (&flag[..at], Some(&flag[at + 1..])),
            None => (flag, None),
        })
    })
}

/// Go separates flags on ASCII space, tab, LF and CR and accepts quotes around whole flags, and
/// splits the words of a C compiler setting the same way.
/// Quotes inside an unquoted word are literal, and quoted text is copied without unescaping.
pub(crate) fn words(mut input: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let start = input.iter().position(|&byte| !space(byte))?;
        let (&first, rest) = input[start..].split_first()?;
        let word;
        if matches!(first, b'\'' | b'"') {
            let end = rest.iter().position(|&byte| byte == first)?;
            word = &rest[..end];
            input = &rest[end + 1..];
        } else {
            let end = rest
                .iter()
                .position(|&byte| space(byte))
                .unwrap_or(rest.len());
            word = &input[start..start + 1 + end];
            input = &rest[end..];
        }
        Some(word)
    })
}

fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

#[cfg(test)]
mod tests {
    use super::last;

    #[test]
    fn the_last_flag_of_a_whole_name_counts() {
        let flags = b"-short '-skip=^A B$' -test.skip=^C$ --count=1 -countdown=3";
        assert_eq!(last(flags, "skip"), Some(Some(&b"^C$"[..])));
        assert_eq!(last(flags, "short"), Some(None));
        assert_eq!(last(flags, "count"), Some(Some(&b"1"[..])));
        assert_eq!(last(flags, "run"), None);
    }
}
