//! Unified line diff for `fastgate config migrate`.
//!
//! Preserves awareness of `\r\n` vs `\n`, trailing newlines, and leading UTF-8 BOM so a line-ending
//! or BOM change is always visible in the printed diff.

use std::fmt::Write;

/// Produces a unified diff between `old` and `new` labelled with `label`, or an empty string when
/// they are identical.
pub(super) fn unified(label: &str, old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let a = split_diff_lines(old);
    let b = split_diff_lines(new);
    let ops = diff_ops(&a, &b);
    let bom_changed = old.starts_with('\u{feff}') != new.starts_with('\u{feff}');
    let mut out = String::new();
    let _ = writeln!(out, "--- {label}");
    let _ = writeln!(out, "+++ {label}");
    for (start, end) in hunk_ranges(&ops, 3) {
        let slice = &ops[start..end];
        let (a_start, a_len, b_start, b_len) = hunk_bounds(slice);
        let show_eol = hunk_has_eol_change(slice, &a, &b);
        let _ = writeln!(out, "@@ -{a_start},{a_len} +{b_start},{b_len} @@");
        for op in slice {
            match *op {
                Op::Keep(i, _) => write_line(&mut out, ' ', a[i], false, bom_changed && i == 0),
                Op::Del(i) => write_line(&mut out, '-', a[i], show_eol, bom_changed && i == 0),
                Op::Add(j) => write_line(&mut out, '+', b[j], show_eol, bom_changed && j == 0),
            }
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DiffLine<'a> {
    text: &'a str,
    crlf: bool,
    has_nl: bool,
}

fn split_diff_lines(s: &str) -> Vec<DiffLine<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let crlf = i > start && bytes[i - 1] == b'\r';
            let text_end = if crlf { i - 1 } else { i };
            out.push(DiffLine {
                text: &s[start..text_end],
                crlf,
                has_nl: true,
            });
            start = i + 1;
        }
    }
    if start < s.len() {
        out.push(DiffLine {
            text: &s[start..],
            crlf: false,
            has_nl: false,
        });
    }
    out
}

fn hunk_has_eol_change(slice: &[Op], a: &[DiffLine<'_>], b: &[DiffLine<'_>]) -> bool {
    let mut del_crlf = false;
    let mut del_lf = false;
    let mut add_crlf = false;
    let mut add_lf = false;
    for op in slice {
        match *op {
            Op::Del(i) if a[i].has_nl => {
                if a[i].crlf {
                    del_crlf = true;
                } else {
                    del_lf = true;
                }
            }
            Op::Add(j) if b[j].has_nl => {
                if b[j].crlf {
                    add_crlf = true;
                } else {
                    add_lf = true;
                }
            }
            _ => {}
        }
    }
    (del_crlf && add_lf) || (del_lf && add_crlf)
}

fn write_line(out: &mut String, prefix: char, line: DiffLine<'_>, show_eol: bool, show_bom: bool) {
    let text = if show_bom && let Some(rest) = line.text.strip_prefix('\u{feff}') {
        let _ = write!(out, "{prefix}<BOM>{rest}");
        ""
    } else {
        let _ = write!(out, "{prefix}{}", line.text);
        ""
    };
    let _ = text;
    if show_eol && line.has_nl {
        let tag = if line.crlf { " [CRLF]" } else { " [LF]" };
        out.push_str(tag);
    }
    out.push('\n');
    if !line.has_nl {
        out.push_str("\\ No newline at end of file\n");
    }
}

#[derive(Clone, Copy)]
enum Op {
    Keep(usize, usize),
    Del(usize),
    Add(usize),
}

fn diff_ops(a: &[DiffLine<'_>], b: &[DiffLine<'_>]) -> Vec<Op> {
    let (n, m) = (a.len(), b.len());
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut ops = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            ops.push(Op::Keep(i, j));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(Op::Del(i));
            i += 1;
        } else {
            ops.push(Op::Add(j));
            j += 1;
        }
    }
    while i < n {
        ops.push(Op::Del(i));
        i += 1;
    }
    while j < m {
        ops.push(Op::Add(j));
        j += 1;
    }
    ops
}

fn hunk_ranges(ops: &[Op], context: usize) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, op) in ops.iter().enumerate() {
        if matches!(op, Op::Keep(_, _)) {
            continue;
        }
        let lo = idx.saturating_sub(context);
        let hi = (idx + context + 1).min(ops.len());
        if let Some(last) = ranges.last_mut()
            && lo <= last.1
        {
            last.1 = last.1.max(hi);
        } else {
            ranges.push((lo, hi));
        }
    }
    ranges
}

fn hunk_bounds(slice: &[Op]) -> (usize, usize, usize, usize) {
    let mut a_start = None;
    let mut b_start = None;
    let mut a_len = 0;
    let mut b_len = 0;
    for op in slice {
        match *op {
            Op::Keep(i, j) => {
                a_start.get_or_insert(i + 1);
                b_start.get_or_insert(j + 1);
                a_len += 1;
                b_len += 1;
            }
            Op::Del(i) => {
                a_start.get_or_insert(i + 1);
                a_len += 1;
            }
            Op::Add(j) => {
                b_start.get_or_insert(j + 1);
                b_len += 1;
            }
        }
    }
    (a_start.unwrap_or(0), a_len, b_start.unwrap_or(0), b_len)
}

#[cfg(test)]
mod tests {
    use super::unified;

    #[test]
    fn line_ending_change_is_shown_explicitly_in_diff() {
        let out = unified("fastgate.toml", "a = 1\r\nb = 2\r\n", "a = 1\nb = 2\n");
        assert!(out.contains("-a = 1 [CRLF]"), "{out}");
        assert!(out.contains("+a = 1 [LF]"), "{out}");
    }

    #[test]
    fn preserved_crlf_does_not_mark_unchanged_lines_as_changed() {
        let out = unified(
            "fastgate.toml",
            "[defaults]\r\nbudget = \"5s\"\r\n",
            "[test]\r\nbudget = \"5s\"\r\n",
        );
        assert!(out.contains("-[defaults]\n+[test]\n"), "{out}");
        assert!(out.contains(" budget = \"5s\"\n"), "{out}");
    }
}
