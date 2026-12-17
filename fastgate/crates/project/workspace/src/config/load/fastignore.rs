//! `.fastgate/.fastignore` as text, for a writer that changes its lines: every comment stays as
//! written. The loader checks the result before it is written.

/// The lines that name paths, in order.
pub fn lines_of(text: &str) -> Vec<String> {
    let lines = text.lines().filter(|line| names(line));
    lines.map(|line| line.trim_end().to_owned()).collect()
}

/// The text with `items` as its lines. When the change only drops lines and adds new ones at the
/// end, every comment stays beside the line it was written by; otherwise the comments come first
/// and the lines follow in their new order. A line that would read as a comment is refused.
pub fn with_lines(text: &str, items: &[String]) -> Result<String, String> {
    items.iter().try_for_each(|item| writable(item))?;
    let old = lines_of(text);
    let kept: Vec<&String> = old.iter().filter(|line| items.contains(line)).collect();
    let in_place = items.len() >= kept.len() && items[..kept.len()].iter().eq(kept.iter().copied());
    let stays =
        |line: &&str| !names(line) || (in_place && items.iter().any(|i| i == line.trim_end()));
    let mut out: Vec<&str> = text.lines().filter(stays).collect();
    let blank = out.iter().rev().take_while(|line| line.trim().is_empty());
    out.truncate(out.len() - blank.count());
    let added = if in_place {
        &items[kept.len()..]
    } else {
        items
    };
    out.extend(added.iter().map(String::as_str));
    let mut text = out.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    Ok(text)
}

/// Whether the reader takes the line as a name: it is neither blank nor a comment.
fn names(line: &str) -> bool {
    !line.trim().is_empty() && !line.starts_with('#')
}

fn writable(item: &str) -> Result<(), String> {
    if item.trim().is_empty() || item.contains(['\n', '\r']) {
        return Err("each path is one line with something on it".to_owned());
    }
    if item.starts_with('#') {
        return Err(format!(
            "`{item}` would read as a comment; write `\\{item}` for a name that starts with #"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{lines_of, with_lines};

    fn with(text: &str, items: &[&str]) -> String {
        let items: Vec<String> = items.iter().map(|item| (*item).to_owned()).collect();
        with_lines(text, &items).expect("written")
    }

    const TEXT: &str = "# notes\n*.md\n\n# output\nout/\n";

    #[test]
    fn a_dropped_line_and_a_new_one_leave_the_comments_in_place() {
        assert_eq!(lines_of(TEXT), ["*.md", "out/"]);
        assert_eq!(with(TEXT, &["*.md", "out/"]), TEXT);
        assert_eq!(
            with(TEXT, &["out/", "!a"]),
            "# notes\n\n# output\nout/\n!a\n"
        );
        assert_eq!(with("", &["a"]), "a\n");
    }

    #[test]
    fn a_new_order_keeps_every_comment() {
        assert_eq!(
            with(TEXT, &["out/", "*.md"]),
            "# notes\n\n# output\nout/\n*.md\n"
        );
    }

    #[test]
    fn a_line_that_would_name_nothing_is_refused() {
        for item in ["", "  ", "a\nb", "# a"] {
            assert!(with_lines("", &[item.to_owned()]).is_err(), "{item:?}");
        }
    }
}
