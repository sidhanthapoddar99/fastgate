//! One boundary's settings file changed as text, for a writer that changes one list or one
//! setting: the header, the comments and every other section stay as written. The loader checks
//! the result before it is written.

use super::parse::{self, SETTINGS};

/// The pattern lines of list section `key` as written, or `None` when the file has no such
/// section.
pub fn lines_of(text: &str, key: &str) -> Option<Vec<String>> {
    let (parsed, _) = parse::parse(text);
    let section = parsed.sections.get(key)?;
    Some(section.lines.iter().map(|l| l.text.clone()).collect())
}

/// The text with list section `key` holding `items`, one pattern per line, or without the section
/// when `items` is `None`. A pattern that would read as a comment or a header is refused.
pub fn with_list(text: &str, key: &str, items: Option<&[String]>) -> Result<String, String> {
    if let Some(items) = items {
        items.iter().try_for_each(|item| writable(item))?;
    }
    let mut lines = owned(text);
    match (span(&lines, key), items) {
        (Some((head, end)), None) => drop(lines.drain(head..end)),
        (Some((head, end)), Some(items)) => {
            let body = listed(&lines[head + 1..end], items);
            lines.splice(head + 1..end, body);
        }
        (None, None) => {}
        (None, Some(items)) => append(&mut lines, key, items),
    }
    Ok(joined(&lines))
}

/// The text with `key = value` in `[settings]`, or without that line when `value` is `None`. A
/// `[settings]` left with nothing in it goes too.
pub fn with_setting(text: &str, key: &str, value: Option<&str>) -> String {
    let mut lines = owned(text);
    let (parsed, _) = parse::parse(text);
    let at = parsed.settings.iter().find(|s| s.key == key);
    let at = at.map(|s| usize::try_from(s.line).unwrap_or(usize::MAX) - 1);
    match (at, value) {
        (Some(at), Some(value)) => lines[at] = format!("{key} = {value}"),
        (Some(at), None) => drop(lines.remove(at)),
        (None, None) => {}
        (None, Some(value)) => match span(&lines, SETTINGS) {
            Some((head, end)) => {
                let last = last_written(&lines, head, end);
                lines.insert(last + 1, format!("{key} = {value}"));
            }
            None => append(&mut lines, SETTINGS, &[format!("{key} = {value}")]),
        },
    }
    if let Some((head, end)) = span(&lines, SETTINGS)
        && lines[head + 1..end].iter().all(|l| l.trim().is_empty())
    {
        lines.drain(head..end);
    }
    joined(&lines)
}

/// Why a pattern cannot be written as a line of its own.
fn writable(item: &str) -> Result<(), String> {
    let trimmed = item.trim();
    if trimmed.is_empty() || item.contains(['\n', '\r']) {
        return Err("a pattern is one line with something on it".to_owned());
    }
    if trimmed.starts_with('#') {
        return Err(format!(
            "`{item}` would read as a comment; write `\\{trimmed}` for a name that starts with #"
        ));
    }
    if parse::header(trimmed).is_some() {
        return Err(format!("`{item}` would read as a section's header"));
    }
    Ok(())
}

fn owned(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

fn joined(lines: &[String]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// The line of section `key`'s header and the line after its last, both counted from 0.
fn span(lines: &[String], key: &str) -> Option<(usize, usize)> {
    let is_header = |l: &String| parse::header(l.trim_end()).is_some();
    let head = lines
        .iter()
        .position(|l| parse::header(l.trim_end()) == Some(key))?;
    let end = lines[head + 1..].iter().position(is_header);
    Some((head, end.map_or(lines.len(), |n| head + 1 + n)))
}

/// The last line of a section with something on it: its header when it has none.
fn last_written(lines: &[String], head: usize, end: usize) -> usize {
    (head..end)
        .rev()
        .find(|&n| !lines[n].trim().is_empty())
        .unwrap_or(head)
}

/// A pattern line, as the reader takes one: not blank and not a comment.
fn is_pattern(line: &str) -> bool {
    let text = line.trim_end();
    !text.trim_start().is_empty() && !text.starts_with('#')
}

/// A section's body with `items` as its patterns. When the change only drops patterns and adds
/// new ones at the end, every comment stays beside the line it was written by; otherwise the
/// comments come first and the patterns follow in their new order.
fn listed(body: &[String], items: &[String]) -> Vec<String> {
    let old: Vec<&str> = body
        .iter()
        .filter(|l| is_pattern(l))
        .map(|l| l.trim_end())
        .collect();
    let kept: Vec<&str> = old
        .iter()
        .copied()
        .filter(|o| items.iter().any(|i| i == o))
        .collect();
    let in_place = items.len() >= kept.len() && items[..kept.len()].iter().eq(kept.iter());
    let trailing = body
        .iter()
        .rev()
        .take_while(|l| l.trim().is_empty())
        .count();
    let (body, blanks) = body.split_at(body.len() - trailing);
    let mut out: Vec<String> = match in_place {
        true => body
            .iter()
            .filter(|l| !is_pattern(l) || kept.contains(&l.trim_end()))
            .cloned()
            .collect(),
        false => body.iter().filter(|l| !is_pattern(l)).cloned().collect(),
    };
    let added = if in_place {
        &items[kept.len()..]
    } else {
        items
    };
    out.extend(added.iter().cloned());
    out.extend(blanks.iter().cloned());
    out
}

/// A new section at the end, a blank line before it.
fn append(lines: &mut Vec<String>, key: &str, items: &[String]) {
    if lines.last().is_some_and(|l| !l.trim().is_empty()) {
        lines.push(String::new());
    }
    lines.push(format!("[{key}]"));
    lines.extend(items.iter().cloned());
}
