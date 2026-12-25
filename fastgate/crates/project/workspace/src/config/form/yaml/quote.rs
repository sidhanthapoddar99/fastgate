//! When a word needs quotes, so every YAML reader gives back the same text.

/// `text` as it stands in a list on one line, a list of lines or after a key.
pub(super) fn quoted(text: &str) -> String {
    if plain(text) {
        return text.to_owned();
    }
    let control = text.chars().any(char::is_control);
    if !control && !text.contains('\'') && text.contains(['"', '\\']) {
        return format!("'{text}'");
    }
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for letter in text.chars() {
        match letter {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            letter if letter.is_control() => {
                out.push_str(&format!("\\u{:04x}", u32::from(letter)));
            }
            letter => out.push(letter),
        }
    }
    out.push('"');
    out
}

fn plain(text: &str) -> bool {
    let Some(first) = text.chars().next() else {
        return false;
    };
    let last = text.chars().next_back().unwrap_or(first);
    !matches!(
        first,
        '!' | '&' | '*' | '?' | '|' | '>' | '%' | '@' | '`' | '='
    ) && !first.is_whitespace()
        && !last.is_whitespace()
        && text != "-"
        && !text.starts_with("- ")
        && !text.starts_with("---")
        && !text.contains([
            '{', '}', '[', ']', ',', '"', '\'', ':', '#', '\\', '\u{feff}',
        ])
        && !text.chars().any(char::is_control)
        && !another_type(text)
}

/// Whether some YAML reader takes the word for something else than text.
fn another_type(text: &str) -> bool {
    let word = text.to_ascii_lowercase();
    if [
        "true", "false", "null", "~", "yes", "no", "on", "off", "y", "n",
    ]
    .contains(&word.as_str())
    {
        return true;
    }
    let number = word.trim_start_matches(['-', '+']);
    let digits = number.replace('_', "");
    digits.parse::<f64>().is_ok()
        || [".inf", ".nan"].contains(&number)
        || ["0x", "0o", "0b"]
            .iter()
            .any(|base| number.starts_with(base))
}
