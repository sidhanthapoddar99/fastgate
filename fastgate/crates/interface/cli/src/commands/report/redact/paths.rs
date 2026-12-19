//! Paths in a report: the checkout's become relative, the home's keep only `~`, and every other
//! absolute path outside the system's own folders becomes `<path>`, in Unix and Windows
//! spellings, JSON's doubled backslashes included.

/// Absolute paths under these first folders are the system's own and say nothing about a person.
/// `/opt` is not one, because it often holds a company's own tools.
const SYSTEM: [&str; 11] = [
    "usr", "bin", "sbin", "lib", "lib32", "lib64", "etc", "proc", "sys", "dev", "nix",
];

/// What a folder's path becomes when more of the path follows it.
#[derive(Clone, Copy)]
pub(super) enum Inside {
    /// Drop the folder and keep the rest, relative: the checkout's own files.
    Relative,
    /// Replace the folder and the rest with `mark`: anything under the home.
    Whole(&'static str),
}

/// Each spelling of a folder, longest first: a path inside it as `inside` says, and the folder
/// alone as `itself`.
pub(super) fn folders(
    text: &str,
    spellings: &[String],
    inside: Inside,
    itself: &str,
) -> (String, usize) {
    // A Windows path also appears with its backslashes doubled, as JSON writes it.
    let doubled = spellings
        .iter()
        .filter(|s| s.contains('\\') && !s.contains("\\\\"))
        .map(|s| s.replace('\\', "\\\\"));
    let mut sorted: Vec<String> = spellings.iter().cloned().chain(doubled).collect();
    sorted.retain(|s| s.len() > 1);
    sorted.sort_by_key(|s| std::cmp::Reverse(s.len()));
    sorted.dedup();
    let (mut text, mut count) = (text.to_owned(), 0);
    for folder in sorted {
        let bare = folder.trim_end_matches(['/', '\\']);
        let separator = if bare.contains("\\\\") {
            "\\\\"
        } else if bare.contains('\\') {
            "\\"
        } else {
            "/"
        };
        let (out, n) = within(&text, &format!("{bare}{separator}"), inside);
        let (out, m) = super::replace_bounded(&out, bare, itself, path_edge, path_edge);
        (text, count) = (out, count + n + m);
    }
    (text, count)
}

/// Every place `prefix` starts a path, replaced as `inside` says.
fn within(text: &str, prefix: &str, inside: Inside) -> (String, usize) {
    let (mut out, mut count, mut at) = (String::with_capacity(text.len()), 0, 0);
    while let Some(found) = text[at..].find(prefix) {
        let start = at + found;
        out.push_str(&text[at..start]);
        let after = start + prefix.len();
        if !edge_before(&text[..start]) {
            out.push_str(prefix);
            at = after;
            continue;
        }
        count += 1;
        at = match inside {
            Inside::Relative => after,
            Inside::Whole(mark) => {
                out.push_str(mark);
                after + token_end(&text[after..])
            }
        };
    }
    out.push_str(&text[at..]);
    (out, count)
}

/// Every absolute path outside [`SYSTEM`], every Windows drive, UNC or verbatim path, and every
/// `file://` path becomes `<path>`.
pub(super) fn paths(text: &str) -> (String, usize) {
    let (mut out, mut count, mut rest) = (String::with_capacity(text.len()), 0, text);
    let mut before = None;
    while let Some(c) = rest.chars().next() {
        let done = &text[..text.len() - rest.len()];
        let opens = |b: char| b.is_whitespace() || "\"'(=:,[<`".contains(b);
        let starts = before.is_none_or(opens) || escaped_space(done) || short_flag(done);
        // Only where a path can start is its end looked for, so a long word is read once.
        let end = if starts && may_open(rest) {
            token_end(rest)
        } else {
            0
        };
        let token = &rest[..end];
        if end > 0 && private_path(token) {
            // `file:///x` keeps its scheme's slashes.
            if token.starts_with("///") {
                out.push_str("//");
            }
            out.push_str("<path>");
            count += 1;
            before = Some('>');
            rest = &rest[end..];
            continue;
        }
        out.push(c);
        before = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    (out, count)
}

/// Where a path that starts `rest` ends: at a quote, a bracket, a separator of a list, or
/// whitespace, except a single space followed by another part of the same path, as in
/// `Acme Corp/x`.
fn token_end(rest: &str) -> usize {
    let stop = |c: char| c.is_whitespace() || "\"'),;]>`".contains(c);
    let rest = &rest[..floor(rest, LONGEST)];
    let mut end = rest.find(stop).unwrap_or(rest.len());
    while rest[end..].starts_with(' ') {
        let next = &rest[end + 1..];
        let word = &next[..next.find(stop).unwrap_or(next.len())];
        let continues =
            !word.is_empty() && !word.starts_with(['/', '\\', '-']) && word.contains(['/', '\\']);
        if !continues {
            break;
        }
        end += 1 + word.len();
    }
    // A backslash right before a quote escapes that quote, as JSON in a log writes `\"/x\"`.
    if rest[..end].ends_with('\\') && rest[end..].starts_with(['"', '\'']) {
        end -= 1;
    }
    end
}

/// The longest path a system takes, in bytes; a longer word is no path, so it is read no further.
const LONGEST: usize = 4096;

/// The largest character boundary of `text` at or below `at`.
fn floor(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Whether `rest` starts as a private path can: `/`, a UNC path's `\\`, or a drive such as
/// `C:\` or `C:/`. A lone backslash starts an escape such as `\n`, never a path.
fn may_open(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    bytes.starts_with(b"/")
        || bytes.starts_with(b"\\\\")
        || (bytes.len() > 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'))
}

/// Whether `before` ends in a short flag that takes its path glued on, as in `-I/usr/include`:
/// a dash and one letter at the start of a word.
fn short_flag(before: &str) -> bool {
    let mut back = before.chars().rev();
    let (Some(letter), Some('-')) = (back.next(), back.next()) else {
        return false;
    };
    letter.is_ascii_alphabetic()
        && back
            .next()
            .is_none_or(|c| c.is_whitespace() || "\"'".contains(c))
}

fn private_path(token: &str) -> bool {
    let bytes = token.as_bytes();
    let drive = bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if drive || (token.starts_with("\\\\") && token.len() > 2) {
        return true;
    }
    // `file:///x` is the path `/x`.
    if let Some(local) = token.strip_prefix("//").filter(|t| t.starts_with('/')) {
        return private_path(local);
    }
    let Some(inner) = token.strip_prefix('/') else {
        return false;
    };
    // `//host/…` follows a URL's scheme; a bare `/` is not a path.
    if inner.is_empty() || inner.starts_with('/') {
        return false;
    }
    let first = inner.split('/').next().unwrap_or_default();
    !SYSTEM.contains(&first) || inner.starts_with("dev/shm")
}

/// Whether a path may start right after `before`: at the start, after a character that cannot be
/// part of one, or after an escaped space.
fn edge_before(before: &str) -> bool {
    before.chars().next_back().is_none_or(path_edge) || escaped_space(before)
}

/// `\n`, `\t` or `\r` as JSON and many logs write a line break or a tab: a space between words.
pub(super) fn escaped_space(before: &str) -> bool {
    // Bytes compare only the end; a `&&str` pattern searches the whole text back to its start.
    ["\\n", "\\t", "\\r"]
        .into_iter()
        .any(|e| before.as_bytes().ends_with(e.as_bytes()))
}

/// A path ends where a character that cannot be part of one stands.
pub(super) fn path_edge(c: char) -> bool {
    !(c.is_alphanumeric() || "-_./~\\".contains(c))
}
