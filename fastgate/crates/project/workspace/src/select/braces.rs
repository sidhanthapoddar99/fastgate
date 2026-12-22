//! What the braces of a glob stand for.

/// Past this many alternatives a glob is a mistake, and expanding it costs more than it is worth.
pub const MAX_ALTERNATIVES: usize = 256;

/// Every string a glob's braces stand for, nested braces included, or `None` past
/// [`MAX_ALTERNATIVES`]. A `{` with no matching `}` stays literal, as the glob compiler then
/// refuses it, and so does a brace behind a `\`.
pub fn alternatives(glob: &str) -> Option<Vec<String>> {
    let mut done = Vec::new();
    let mut todo = vec![glob.to_owned()];
    while let Some(one) = todo.pop() {
        let Some((open, close, parts)) = outer_braces(&one) else {
            done.push(one);
            continue;
        };
        // Every string still to expand yields at least one alternative, so the count is known
        // before any copy is made.
        if done.len() + todo.len() + parts.len() > MAX_ALTERNATIVES {
            return None;
        }
        for part in parts {
            todo.push(format!("{}{part}{}", &one[..open], &one[close + 1..]));
        }
    }
    Some(done)
}

/// The first balanced brace group: where it opens and closes, and its top-level alternatives.
fn outer_braces(glob: &str) -> Option<(usize, usize, Vec<&str>)> {
    let mut chars = glob.char_indices();
    let (mut open, mut depth, mut start, mut parts) = (0, 0usize, 0, Vec::new());
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => _ = chars.next(),
            '{' => {
                if depth == 0 {
                    (open, start) = (at, at + 1);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    parts.push(&glob[start..at]);
                    return Some((open, at, parts));
                }
            }
            ',' if depth == 1 => {
                parts.push(&glob[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::alternatives;

    #[test]
    fn braces_nest_and_a_backslash_keeps_one() {
        for (glob, all) in [
            ("a/*", &["a/*"][..]),
            ("{a,b/c}/x", &["a/x", "b/c/x"]),
            ("{a,{b,c}d}", &["a", "bd", "cd"]),
            (r"\{a,b\}/{c,d}", &[r"\{a,b\}/c", r"\{a,b\}/d"]),
            ("{a,b", &["{a,b"]),
        ] {
            let mut found = alternatives(glob).unwrap();
            found.sort();
            assert_eq!(found, all, "{glob}");
        }
        assert_eq!(alternatives(&"{a,b}".repeat(9)), None);
    }
}
