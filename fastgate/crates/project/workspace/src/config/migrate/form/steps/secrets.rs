//! New files on a screen or in a log, without the values of variables whose names look like secrets.

use fastgate_base::secret::{MASK, is_secret_name};

/// `text` with a mask for each value that stands behind such a name.
pub(super) fn hidden(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        hide(line, &mut out);
    }
    out
}

/// One line may hold several settings: `env: {PORT: "1", API_KEY: abc}`.
fn hide(line: &str, out: &mut String) {
    let mut rest = line;
    while let Some(at) = rest.find(": ") {
        let (before, value) = (&rest[..at], &rest[at + 2..]);
        let name = before
            .rsplit(['{', ',', ' ', '-'])
            .next()
            .unwrap_or_default();
        out.push_str(&rest[..at + 2]);
        rest = value;
        if is_secret_name(name.trim_matches(['"', '\''])) && !before.trim_start().starts_with('#') {
            let end = end_of(value);
            if !value[..end].trim().is_empty() {
                out.push_str(MASK);
                rest = &value[end..];
            }
        }
    }
    out.push_str(rest);
}

/// Where the value at the start of `text` ends.
fn end_of(text: &str) -> usize {
    let close = match text.chars().next() {
        Some(quote @ ('"' | '\'')) => return text[1..].find(quote).map_or(text.len(), |at| at + 2),
        Some('[') => "]",
        Some('{') if !text.starts_with("{{") => "}",
        _ => "",
    };
    if !close.is_empty() {
        return text.find(close).map_or(text.len(), |at| at + 1);
    }
    let ends = [", ", "}\n", "\n"];
    let first = ends.iter().filter_map(|end| text.find(end)).min();
    first.unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::hidden;

    #[test]
    fn a_value_with_a_secret_name_is_not_shown() {
        for (text, shown) in [
            (
                "env: {PORT: \"1\", API_KEY: abc}\n",
                "env: {PORT: \"1\", API_KEY: MASK}\n",
            ),
            ("  DB_PASSWORD: \"a: b, c\"\n", "  DB_PASSWORD: MASK\n"),
            (
                "  PORT: 80\n# TOKEN: see the wiki\n",
                "  PORT: 80\n# TOKEN: see the wiki\n",
            ),
        ] {
            let shown = shown.replace("MASK", fastgate_base::secret::MASK);
            assert_eq!(hidden(text), shown);
        }
    }
}
