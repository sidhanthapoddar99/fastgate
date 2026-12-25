//! A dotted config key as `config explain` takes it: names, quoted names and list indexes.

/// One name of a dotted key, and whether an index follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::config) struct Step {
    pub name: String,
    pub indexed: bool,
}

impl Step {
    pub(in crate::config) fn plain(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            indexed: false,
        }
    }

    /// Whether it stands for any name, as `*` and `<name>` do.
    pub(in crate::config) fn is_any(&self) -> bool {
        self.name.starts_with(['*', '<'])
    }
}

/// The dotted key's parts, with array indexes dropped: `rule[0].paths` is `rule`, `paths`. A
/// part is a bare name of letters, digits, `-`, `_` or a `<name>` or `*` stand-in, or a name in double
/// quotes; each may be followed by one whole-number index, because no key is a list of lists.
/// Anything else is an error, because a key read loosely could explain a key the user did not mean.
pub(in crate::config) fn steps(key: &str) -> Result<Vec<Step>, String> {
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

/// The text after one `[<digits>]` at its start, if there is one, or `None` for a malformed index.
fn indexes(text: &str) -> Option<&str> {
    let Some(inner) = text.strip_prefix('[') else {
        return Some(text);
    };
    let end = inner.find(']')?;
    let digits = &inner[..end];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(&inner[end + 1..])
}
