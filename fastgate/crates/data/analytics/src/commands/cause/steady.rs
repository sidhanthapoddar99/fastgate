//! A failure's line with everything that differs between two runs of one failure taken out.
//!
//! Only what is known to vary goes: places in a file, the checkout's own path, a run's ID and the
//! folders it names, temporary names,
//! colours, ports, addresses, process IDs, moments and measured times. Every other number stays,
//! because `409` and `500`, or a limit of `10000` and one of `30000`, are two causes. Where a
//! number could be either, it stays too: one cause shown twice costs a glance, and two causes
//! shown as one hide a fault.

/// Folders that hold temporary files.
const TEMPORARY: [&str; 6] = [
    "/private/tmp",
    "/private/var/folders",
    "/var/folders",
    "/var/tmp",
    "/dev/shm",
    "/tmp",
];

/// The moments a run can happen in, as seconds since 1970: 2020 to 2036. A 32-bit limit such as
/// 2147483647 is past them.
const MOMENTS: std::ops::Range<u64> = 1_577_000_000..2_100_000_000;

/// The lowest port a system hands out by itself. A port a test names is most often below it.
const HANDED_OUT: u64 = 32_768;

/// `line` of a failure in the checkout at `root`.
pub(super) fn steady(line: &str, root: &str) -> String {
    let plain = without_colours(line);
    let mut line = plain.trim();
    let mut out = String::with_capacity(line.len());
    // A compiler's and a test tool's source excerpts start with the line's number.
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0 && line[digits..].trim_start().starts_with('|') {
        out.push('#');
        line = line[digits..].trim_start();
    }
    let mut rest = line;
    while let Some(c) = rest.chars().next() {
        let (kept, used) = piece(&out, rest, root).unwrap_or_else(|| {
            let end = c.len_utf8();
            (rest[..end].to_owned(), end)
        });
        out.push_str(&kept);
        rest = &rest[used..];
    }
    out
}

/// What stands for the start of `rest` after `before`, and how many bytes it stands for. `None`
/// keeps the next character.
fn piece(before: &str, rest: &str, root: &str) -> Option<(String, usize)> {
    let inside = before
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || c == '_');
    if inside {
        return None;
    }
    if let Some(used) = under(rest, root) {
        // The path goes on from the checkout, as a relative one would.
        let slash = usize::from(rest[used..].starts_with(['/', '\\']));
        return Some((String::new(), used + slash));
    }
    if rest.starts_with(['/', 'C', 'D']) {
        return passing_path(rest);
    }
    if let Some(used) = temporary_name(rest)
        .or_else(|| uuid(rest))
        .or_else(|| run_id(rest))
    {
        return Some(("<id>".into(), used));
    }
    if !rest.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if let Some(used) = moment(rest) {
        return Some(("<time>".into(), used));
    }
    Some(number(before, rest))
}

/// `text` without terminal colours, also where a report wrote their first byte as `#x1B`.
fn without_colours(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((at, sign)) = ["\u{1b}[", "#x1B["]
        .iter()
        .filter_map(|sign| Some((rest.find(sign)?, *sign)))
        .min()
    {
        out.push_str(&rest[..at]);
        let code = &rest[at + sign.len()..];
        let end = code
            .find(|c: char| !(c.is_ascii_digit() || c == ';'))
            .unwrap_or(code.len());
        rest = code[end..].get(1..).unwrap_or("");
    }
    out.push_str(rest);
    out
}

/// The length of `root` when `rest` starts with it or with a path below it.
fn under(rest: &str, root: &str) -> Option<usize> {
    let after = rest.strip_prefix(root).filter(|_| root.len() > 1)?;
    let ends = !after.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
    ends.then_some(root.len())
}

/// A path that is there for one run: to a temporary file, as its last name where that is one a
/// person chose, or into a run's own folder, such as its logs, as its last name.
fn passing_path(rest: &str) -> Option<(String, usize)> {
    let end = rest
        .find(|c: char| c.is_whitespace() || "'\"`()[]{}<>,;:|".contains(c) && c != ':')
        .unwrap_or(rest.len());
    let drive = usize::from(rest.as_bytes().get(1) == Some(&b':')) * 2;
    let end = rest[drive..end].find(':').map_or(end, |at| drive + at);
    let path = &rest[..end];
    let mut names = path.rsplit(['/', '\\']);
    let name = names.next().unwrap_or("");
    if names.any(|folder| run_id(folder) == Some(folder.len())) {
        return Some((format!("<run>/{name}"), end));
    }
    let temporary = TEMPORARY.iter().any(|dir| under(path, dir).is_some())
        || (drive > 0 && path.contains("\\Temp\\"));
    if !temporary {
        return None;
    }
    let (stem, extension) = name.split_once('.').unwrap_or((name, ""));
    let chosen = !stem.is_empty()
        && !stem.starts_with("tmp")
        && !stem.contains(|c: char| c.is_ascii_digit())
        && (!extension.is_empty() || !stem.contains(|c: char| c.is_ascii_uppercase()));
    let kept = if chosen { name } else { "" };
    Some((format!("<tmp>/{kept}"), end))
}

/// A name that Rust's `tempfile` or Python's `tempfile` made up.
fn temporary_name(rest: &str) -> Option<usize> {
    let end = word(rest.strip_prefix('.').unwrap_or(rest)) + usize::from(rest.starts_with('.'));
    let name = &rest[..end];
    let rust = name.strip_prefix(".tmp").is_some_and(|id| id.len() == 6);
    let python = name.strip_prefix("tmp").is_some_and(|id| {
        id.len() == 8
            && id.contains(|c: char| c.is_ascii_digit())
            && !id.contains(|c: char| c.is_ascii_uppercase())
    });
    (rust || python).then_some(end)
}

/// The ID fastgate gives a run: the moment in milliseconds, then its process, and in the other form
/// a counter, with the first two in hexadecimal.
fn run_id(rest: &str) -> Option<usize> {
    let end = rest
        .find(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .unwrap_or(rest.len());
    let parts: Vec<&str> = rest[..end].split('-').collect();
    let radix = match parts.as_slice() {
        [_, process] if !process.is_empty() => 10,
        [_, process, n] if !process.is_empty() && !n.is_empty() => 16,
        _ => return None,
    };
    let ms = u64::from_str_radix(parts[0], radix).ok()?;
    (MOMENTS.contains(&(ms / 1000)) && word(&rest[end..]) == 0).then_some(end)
}

fn word(text: &str) -> usize {
    text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len())
}

fn uuid(rest: &str) -> Option<usize> {
    let shape = "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx";
    shaped(rest, shape, |c| c.is_ascii_hexdigit()).filter(|end| word(&rest[*end..]) == 0)
}

/// The length of `shape` when `rest` starts with it, where each `x` stands for a byte `fits` takes.
fn shaped(rest: &str, shape: &str, fits: impl Fn(u8) -> bool) -> Option<usize> {
    let given = rest.as_bytes().get(..shape.len())?;
    shape
        .bytes()
        .zip(given)
        .all(|(want, got)| {
            if want == b'x' {
                fits(*got)
            } else {
                want == *got
            }
        })
        .then_some(shape.len())
}

/// A date with its time, or a time of day with its seconds. A date alone stays, because a test may
/// check it.
fn moment(rest: &str) -> Option<usize> {
    let shape = |text: &str, shape: &str| shaped(text, shape, |c| c.is_ascii_digit());
    let seconds = |at: usize| {
        let end = at + digits(rest[at..].strip_prefix('.').unwrap_or("")) + 1;
        if rest[at..].starts_with('.') && end > at + 1 {
            end
        } else {
            at
        }
    };
    let Some(date) = shape(rest, "xxxx-xx-xx") else {
        let end = shape(rest, "xx:xx:xx")?;
        let ends = !rest[end..].starts_with(|c: char| c.is_ascii_digit() || c == ':');
        return ends.then(|| seconds(end));
    };
    let time = rest[date..].strip_prefix(['T', ' '])?;
    let minutes = date + 1 + shape(time, "xx:xx")?;
    let end = seconds(minutes + shape(&rest[minutes..], ":xx").unwrap_or(0));
    let zone = &rest[end..];
    let zone = if zone.starts_with('Z') {
        1
    } else {
        shape(zone, "+xx:xx")
            .or_else(|| shape(zone, "-xx:xx"))
            .or_else(|| shape(zone, "+xxxx"))
            .unwrap_or(0)
    };
    Some(end + zone)
}

fn digits(text: &str) -> usize {
    text.find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len())
}

/// The number `rest` starts with, or what stands for it when it varies.
fn number(before: &str, rest: &str) -> (String, usize) {
    if let Some(hex) = rest.strip_prefix("0x") {
        let len = hex
            .find(|c: char| !c.is_ascii_hexdigit())
            .unwrap_or(hex.len());
        // A constant of a program has at most 8 digits most often, and an address more.
        if len > 8 || (len > 0 && before.ends_with("at ")) {
            return ("<address>".into(), 2 + len);
        }
        return (rest[..2 + len].to_owned(), 2 + len);
    }
    let whole = digits(rest);
    let fraction = rest[whole..].strip_prefix('.').map_or(0, digits);
    let end = if fraction > 0 {
        whole + 1 + fraction
    } else {
        whole
    };
    if let Some(unit) = unit(&rest[end..]) {
        let measured = fraction > 0 || matches!(unit, "µs" | "us" | "ns") || after(before, &TOOK);
        if measured {
            return ("<duration>".into(), end + unit.len());
        }
    }
    let value: Option<u64> = rest[..whole].parse().ok();
    if is_epoch(value, whole) {
        return ("<time>".into(), end);
    }
    let varies = is_place(before, &rest[whole..])
        || (whole > 2 && is_process(before))
        || (value >= Some(HANDED_OUT) && after(before, &["port"]));
    if varies {
        return ("#".into(), whole);
    }
    (rest[..end].to_owned(), end)
}

/// Words before a time that was measured, not one that was set.
const TOOK: [&str; 3] = ["took", "elapsed", "lasted"];

fn unit(after: &str) -> Option<&'static str> {
    ["ms", "µs", "us", "ns", "s"].into_iter().find(|unit| {
        after
            .strip_prefix(unit)
            .is_some_and(|next| !next.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    })
}

/// Whether the last word of `before` is one of `words`, with or without a `:` or `=` after it.
fn after(before: &str, words: &[&str]) -> bool {
    let before = before.trim_end_matches([' ', ':', '=']);
    let start = before
        .rfind(|c: char| !c.is_alphanumeric())
        .map_or(0, |at| {
            at + before[at..].chars().next().map_or(1, char::len_utf8)
        });
    words
        .iter()
        .any(|w| before[start..].eq_ignore_ascii_case(w))
}

/// Whether a number of `digits` digits is a moment in seconds, or in a finer unit.
fn is_epoch(value: Option<u64>, digits: usize) -> bool {
    let finer = match digits {
        10 => 1,
        13 => 1_000,
        16 => 1_000_000,
        19 => 1_000_000_000,
        _ => return false,
    };
    value.is_some_and(|value| MOMENTS.contains(&(value / finer)))
}

/// Whether a number after `before` is a process or thread ID.
fn is_process(before: &str) -> bool {
    // Rust prints a panicking thread as `thread 'name' (id)`.
    after(before, &["pid", "process"]) || (before.ends_with("' (") && before.contains("thread '"))
}

/// Whether a number after `before` is a line or a column of a file, or the port of a host.
fn is_place(before: &str, next: &str) -> bool {
    if after(before, &["line"]) {
        return true;
    }
    if let Some(owner) = before.strip_suffix(':') {
        return is_file_or_host(owner.strip_suffix(":#").unwrap_or(owner));
    }
    // TypeScript prints a place as `file.ts(12,5)`.
    if let Some(file) = before.strip_suffix('(') {
        return is_typescript(file) && next.starts_with(',');
    }
    before
        .strip_suffix("(#,")
        .is_some_and(|file| is_typescript(file) && next.starts_with(')'))
}

fn is_typescript(text: &str) -> bool {
    [".ts", ".tsx", ".mts", ".cts"]
        .iter()
        .any(|end| text.ends_with(end))
}

/// Whether `text` ends in a file's name with its extension, or in a host.
fn is_file_or_host(text: &str) -> bool {
    let start = text
        .rfind(|c: char| c.is_whitespace() || "'\"`(){}<>,;=".contains(c))
        .map_or(0, |at| {
            at + text[at..].chars().next().map_or(1, char::len_utf8)
        });
    let name = &text[start..];
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let extension = last.rsplit_once('.').is_some_and(|(stem, end)| {
        !stem.is_empty()
            && (1..=5).contains(&end.len())
            && end.bytes().all(|b| b.is_ascii_alphanumeric())
    });
    extension || name.contains("://") || name.ends_with(']') || last == "localhost"
}

#[cfg(test)]
mod tests {
    use super::steady;

    const ROOT: &str = "/home/dev/api/.worktrees/slot-1";

    #[test]
    fn what_varies_between_two_runs_is_taken_out() {
        for (line, kept) in [
            (
                "bad /home/dev/api/.worktrees/slot-1/py/a.toml",
                "bad py/a.toml",
            ),
            (
                "no '/tmp/pytest-0/test_a0/settings.json'",
                "no '<tmp>/settings.json'",
            ),
            ("nothing in /var/tmp/x/tmpj_j2xe_j", "nothing in <tmp>/"),
            ("no .tmpAb3dE9 here", "no <id> here"),
            (
                "job fd6f2780-b6c3-47cb-b8a1-0134dfd06f8f lost",
                "job <id> lost",
            ),
            (
                "`x` could not be executed; see /home/dev/.fastgate/logs/p-1/1797108978050-408/t1.log",
                "`x` could not be executed; see <run>/t1.log",
            ),
            ("run 1a26b95109f-8a040-17 is gone", "run <id> is gone"),
            ("at 2026-12-12T19:42:32.976561+00:00", "at <time>"),
            ("at 2026-12-12 19:42:43.753Z.", "at <time>."),
            ("at 19:42:43", "at <time>"),
            ("at 1797104552977", "at <time>"),
            ("http://127.0.0.1:45665/health", "http://127.0.0.1:#/health"),
            (
                "bind [::1]:4100 or localhost:4100",
                "bind [::1]:# or localhost:#",
            ),
            ("port 45665 is in use", "port # is in use"),
            ("process 3704318 did not stop", "process # did not stop"),
            (
                "thread 'main' (81234) panicked",
                "thread 'main' (#) panicked",
            ),
            (
                "<object object at 0x72cb07d81710>",
                "<object object at <address>>",
            ),
            (
                "\u{1b}[1;31mred\u{1b}[0m and #x1B[31mred#x1B[0m",
                "red and red",
            ),
            ("took 812ms, then 1.24s", "took <duration>, then <duration>"),
            ("  --> src/lib.rs:12:20", "--> src/lib.rs:#:#"),
            ("12 |     a()", "#|     a()"),
            (
                "py/test_api.py:19: RuntimeError",
                "py/test_api.py:#: RuntimeError",
            ),
            (
                "src/a.ts(12,5): error TS2322",
                "src/a.ts(#,#): error TS2322",
            ),
            ("parse error on line 12", "parse error on line #"),
        ] {
            assert_eq!(steady(line, ROOT), kept, "{line}");
        }
    }

    #[test]
    fn what_tells_two_causes_apart_stays() {
        for line in [
            "assert 409 == 201",
            "see /etc/fastgate/2026-12-12/a.log",
            "range 10-20-30",
            "assert 10000 == 30000",
            "expected api.get(409) to be 201",
            "timed out after waiting: limit 5000ms",
            "Test timed out in 150ms.",
            "timed out after 5000ms",
            "connection refused on port 5432",
            "got 2147483647 and 0xdeadbeef",
            "due on 2026-12-12",
            "version 1.100.1 is not 1.2.3",
            "the tmp_path_factory of test_case0",
            "/home/dev/api/.worktrees/slot-10/a and /tmpfs/a",
            "naïve — 3 µ ✓",
        ] {
            assert_eq!(steady(line, ROOT), line);
        }
    }
}
