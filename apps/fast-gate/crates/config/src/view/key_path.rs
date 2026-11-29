//! A dotted config key as `config explain` takes it: names, quoted names and list indexes.

/// One name of a dotted key, and whether an index follows it.
pub struct Step {
    pub name: String,
    pub indexed: bool,
}

/// The dotted key's parts, with array indexes dropped: `rule[0].paths` is `rule`, `paths`. A
/// part is a bare name of letters, digits, `-`, `_` or a `<name>` or `*` stand-in, or a name in double
/// quotes; each may be followed by whole-number indexes. Anything else is an error, because a
/// key read loosely could explain a key the user did not mean.
pub fn steps(key: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    let mut rest = key;
    loop {
        let (name, after) = segment(rest).ok_or_else(|| format!("`{key}` is not a dotted key"))?;
        let left = after.len();
        let after = indexes(after).ok_or_else(|| {
            format!("`{key}` has an index that is not a whole number in brackets")
        })?;
        out.push(Step {
            name,
            indexed: after.len() < left,
        });
        match after.strip_prefix('.') {
            Some(next) => rest = next,
            None if after.is_empty() => return Ok(out),
            None => {
                return Err(format!(
                    "`{key}` has `{after}` where a `.` or the end should be"
                ));
            }
        }
    }
}

/// One name at the start of `text`, and the text after it.
fn segment(text: &str) -> Option<(String, &str)> {
    if let Some(quoted) = text.strip_prefix('"') {
        let end = quoted.find('"')?;
        let name = &quoted[..end];
        return (!name.is_empty()).then(|| (name.to_owned(), &quoted[end + 1..]));
    }
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '<' | '>' | '*')))
        .unwrap_or(text.len());
    (end > 0).then(|| (text[..end].to_owned(), &text[end..]))
}

/// The text after any `[<digits>]` at its start, or `None` for a malformed index.
fn indexes(mut text: &str) -> Option<&str> {
    while let Some(inner) = text.strip_prefix('[') {
        let end = inner.find(']')?;
        let digits = &inner[..end];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text = &inner[end + 1..];
    }
    Some(text)
}
