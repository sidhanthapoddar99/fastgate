//! Exact byte-range TOML scanner for comment-preserving configuration migration.
//!
//! Operates on TOML text that has already passed syntax validation, recording the exact byte spans
//! of physical lines, comments, table headers, key-value statements, and inline tables without
//! re-serializing any untouched bytes.

use super::cursor::Cursor;
use std::ops::Range;

/// A physical line of the input text (excluding BOM).
#[derive(Debug, Clone)]
pub(super) struct Line<'a> {
    /// Bytes of the line excluding `\n`, keeping `\r` if CRLF.
    pub text: &'a str,
    /// Byte offset of line start in the body.
    pub start: usize,
    /// Byte offset of line end including trailing `\n` when present.
    pub end_with_lf: usize,
    /// Whether this line is outside every header and statement and holds only a `#...` comment.
    pub is_comment_only: bool,
}

impl Line<'_> {
    /// Whether the line is a standalone `#...` comment line (never part of a multiline string or
    /// array).
    pub(super) fn is_comment_only(&self) -> bool {
        self.is_comment_only
    }
}

/// One parsed TOML section (section 0 is the implicit root table).
#[derive(Debug, Clone)]
pub(super) struct Section {
    pub header: Option<Header>,
    pub stmts: Vec<Stmt>,
    pub line_start: usize,
    pub line_end: usize,
}

/// A `[table]` or `[[array]]` header line.
#[derive(Debug, Clone)]
pub(super) struct Header {
    pub is_array: bool,
    pub path: Vec<String>,
    pub bracket_span: Range<usize>,
    pub line_idx: usize,
    pub inline_comment: Option<Range<usize>>,
}

/// A top-level `key = value` statement inside a section.
#[derive(Debug, Clone)]
pub(super) struct Stmt {
    pub rel_path: Vec<String>,
    pub full_path: Vec<String>,
    pub key_span: Range<usize>,
    pub first_line: usize,
    pub last_line: usize,
    pub inline_comment: Option<Range<usize>>,
    pub inline_table: Option<InlineTableInfo>,
}

/// Entries and inner comments inside a `{ ... }` inline table.
#[derive(Debug, Clone)]
pub(super) struct InlineTableInfo {
    pub entries: Vec<InlineEntry>,
    pub inner_comments: Vec<Range<usize>>,
}

/// One `key = value` entry inside an inline table.
#[derive(Debug, Clone)]
pub(super) struct InlineEntry {
    pub full_path: Vec<String>,
    pub val_span: Range<usize>,
    pub nested: Option<InlineTableInfo>,
}

/// Scanned structure of a TOML document body (without leading UTF-8 BOM).
#[derive(Debug, Clone)]
pub(super) struct Doc<'a> {
    pub src: &'a str,
    pub lines: Vec<Line<'a>>,
    pub sections: Vec<Section>,
}

/// Strips a leading UTF-8 BOM, returning `(has_bom, body)`.
pub(super) fn strip_bom(raw: &str) -> (bool, &str) {
    match raw.strip_prefix('\u{feff}') {
        Some(rest) => (true, rest),
        None => (false, raw),
    }
}

/// Picks the dominant line ending for newly inserted lines (`"\r\n"` or `"\n"`).
pub(super) fn default_eol(body: &str) -> &'static str {
    let mut crlf = 0usize;
    let mut lf = 0usize;
    let bytes = body.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            if i > 0 && bytes[i - 1] == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
        }
    }
    if crlf > 0 && crlf >= lf { "\r\n" } else { "\n" }
}

/// Splits `body` into physical lines, keeping `\r` on each line's `text`.
pub(super) fn split_lines(body: &str) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, b) in body.bytes().enumerate() {
        if b == b'\n' {
            lines.push(Line {
                text: &body[start..i],
                start,
                end_with_lf: i + 1,
                is_comment_only: false,
            });
            start = i + 1;
        }
    }
    if start < body.len() {
        lines.push(Line {
            text: &body[start..],
            start,
            end_with_lf: body.len(),
            is_comment_only: false,
        });
    }
    lines
}

/// Extracts every `#...` comment in `body` (outside all TOML string literal kinds), excluding
/// trailing `\r` and `\n`.
pub(super) fn extract_comments(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut cur = Cursor::new(body);
    while !cur.eof() {
        match cur.peek() {
            Some(b'#') => {
                let span = cur.scan_comment();
                out.push(&body[span]);
            }
            Some(b'"') => cur.skip_basic_or_multiline(),
            Some(b'\'') => cur.skip_literal_or_multiline(),
            _ => cur.advance_char(),
        }
    }
    out
}

/// Extracts every `#...` comment in `body` together with its physical line index.
pub(super) fn extract_comments_with_lines<'a>(
    body: &'a str,
    lines: &[Line<'a>],
) -> Vec<(usize, &'a str)> {
    let mut out = Vec::new();
    let mut cur = Cursor::new(body);
    while !cur.eof() {
        match cur.peek() {
            Some(b'#') => {
                let span = cur.scan_comment();
                let line_idx = line_of_offset(lines, span.start);
                out.push((line_idx, &body[span]));
            }
            Some(b'"') => cur.skip_basic_or_multiline(),
            Some(b'\'') => cur.skip_literal_or_multiline(),
            _ => cur.advance_char(),
        }
    }
    out
}

/// Returns the exclusive end line of `sec`'s own body, stopping before any contiguous comment-only
/// block directly attached above the next section's header.
pub(super) fn section_body_end(doc: &Doc<'_>, sec: &Section) -> usize {
    if sec.line_end >= doc.lines.len() {
        return doc.lines.len();
    }
    let floor = sec.stmts.last().map_or_else(
        || {
            sec.header
                .as_ref()
                .map_or(sec.line_start, |h| h.line_idx + 1)
        },
        |s| s.last_line + 1,
    );
    let mut end = sec.line_end;
    while end > floor && doc.lines[end - 1].is_comment_only() {
        end -= 1;
    }
    end
}

/// Scans a validated TOML document body into lines, sections, headers, statements, and inline
/// tables.
pub(super) fn scan(body: &str) -> Doc<'_> {
    let mut lines = split_lines(body);
    let mut sections = vec![Section {
        header: None,
        stmts: Vec::new(),
        line_start: 0,
        line_end: lines.len(),
    }];
    let mut cur = Cursor::new(body);
    while !cur.eof() {
        cur.skip_ws_and_empty_lines();
        if cur.eof() {
            break;
        }
        if cur.peek() == Some(b'[') {
            let line_idx = line_of_offset(&lines, cur.pos);
            if let Some(last) = sections.last_mut() {
                last.line_end = line_idx;
            }
            let header = parse_header(&mut cur, line_idx);
            sections.push(Section {
                header: Some(header),
                stmts: Vec::new(),
                line_start: line_idx,
                line_end: lines.len(),
            });
        } else {
            let prefix = sections
                .last()
                .and_then(|s| s.header.as_ref())
                .map_or(&[][..], |h| h.path.as_slice());
            let stmt = parse_stmt(&mut cur, &lines, prefix);
            if let Some(sec) = sections.last_mut() {
                sec.stmts.push(stmt);
            }
        }
    }
    let mut in_code = vec![false; lines.len()];
    for sec in &sections {
        if let Some(header) = &sec.header
            && header.line_idx < in_code.len()
        {
            in_code[header.line_idx] = true;
        }
        for stmt in &sec.stmts {
            let end = stmt.last_line.min(in_code.len().saturating_sub(1));
            for flag in &mut in_code[stmt.first_line..=end] {
                *flag = true;
            }
        }
    }
    for (idx, line) in lines.iter_mut().enumerate() {
        line.is_comment_only =
            !in_code[idx] && line.text.trim_matches([' ', '\t', '\r']).starts_with('#');
    }
    Doc {
        src: body,
        lines,
        sections,
    }
}

fn line_of_offset(lines: &[Line<'_>], offset: usize) -> usize {
    if lines.is_empty() {
        return 0;
    }
    let idx = lines.partition_point(|l| l.end_with_lf <= offset);
    idx.min(lines.len() - 1)
}

fn parse_header(cur: &mut Cursor<'_>, line_idx: usize) -> Header {
    let start = cur.pos;
    let is_array = cur.starts_with(b"[[");
    cur.pos += if is_array { 2 } else { 1 };
    let (path, _) = parse_dotted_key(cur);
    cur.skip_hws();
    if is_array && cur.starts_with(b"]]") {
        cur.pos += 2;
    } else if cur.peek() == Some(b']') {
        cur.pos += 1;
    }
    let bracket_span = start..cur.pos;
    cur.skip_hws();
    let inline_comment = if cur.peek() == Some(b'#') {
        Some(cur.scan_comment())
    } else {
        None
    };
    cur.skip_to_next_line();
    Header {
        is_array,
        path,
        bracket_span,
        line_idx,
        inline_comment,
    }
}

fn parse_stmt(cur: &mut Cursor<'_>, lines: &[Line<'_>], section_path: &[String]) -> Stmt {
    let first_line = line_of_offset(lines, cur.pos);
    let (rel_path, key_span) = parse_dotted_key(cur);
    cur.skip_hws();
    if cur.peek() == Some(b'=') {
        cur.pos += 1;
    }
    cur.skip_hws();
    let mut full_path = section_path.to_vec();
    full_path.extend(rel_path.iter().cloned());
    let (val_span, inline_table) = parse_value(cur, &full_path);
    let end_ref = val_span.end.saturating_sub(1).max(val_span.start);
    let last_line = line_of_offset(lines, end_ref);
    cur.skip_hws();
    let inline_comment = if cur.peek() == Some(b'#') {
        Some(cur.scan_comment())
    } else {
        None
    };
    cur.skip_to_next_line();
    Stmt {
        rel_path,
        full_path,
        key_span,
        first_line,
        last_line,
        inline_comment,
        inline_table,
    }
}

fn parse_dotted_key(cur: &mut Cursor<'_>) -> (Vec<String>, Range<usize>) {
    cur.skip_hws();
    let start = cur.pos;
    let mut parts = Vec::new();
    let mut end = start;
    loop {
        cur.skip_hws();
        let Some((seg, seg_end)) = parse_key_segment(cur) else {
            break;
        };
        parts.push(seg);
        end = seg_end;
        cur.skip_hws();
        if cur.peek() == Some(b'.') {
            cur.pos += 1;
        } else {
            break;
        }
    }
    (parts, start..end)
}

fn parse_key_segment(cur: &mut Cursor<'_>) -> Option<(String, usize)> {
    match cur.peek()? {
        b'"' => {
            let start = cur.pos;
            cur.skip_basic_single();
            let raw = &cur.src[start + 1..cur.pos.saturating_sub(1)];
            Some((unescape_basic(raw), cur.pos))
        }
        b'\'' => {
            let start = cur.pos;
            cur.skip_literal_single();
            let raw = &cur.src[start + 1..cur.pos.saturating_sub(1)];
            Some((raw.to_owned(), cur.pos))
        }
        _ => {
            let start = cur.pos;
            while let Some(b) = cur.peek() {
                if matches!(
                    b,
                    b' ' | b'\t' | b'\r' | b'\n' | b'.' | b'=' | b']' | b'}' | b',' | b'#'
                ) {
                    break;
                }
                cur.advance_char();
            }
            if cur.pos == start {
                None
            } else {
                Some((cur.src[start..cur.pos].to_owned(), cur.pos))
            }
        }
    }
}

fn parse_value(
    cur: &mut Cursor<'_>,
    full_path: &[String],
) -> (Range<usize>, Option<InlineTableInfo>) {
    let start = cur.pos;
    match cur.peek() {
        Some(b'"') => {
            cur.skip_basic_or_multiline();
            (start..cur.pos, None)
        }
        Some(b'\'') => {
            cur.skip_literal_or_multiline();
            (start..cur.pos, None)
        }
        Some(b'[') => {
            cur.skip_array();
            (start..cur.pos, None)
        }
        Some(b'{') => {
            let info = parse_inline_table(cur, full_path);
            (start..cur.pos, Some(info))
        }
        _ => {
            while let Some(b) = cur.peek() {
                if matches!(b, b'#' | b'\r' | b'\n' | b',' | b'}' | b']') {
                    break;
                }
                cur.advance_char();
            }
            let end = cur.src[start..cur.pos].trim_end_matches([' ', '\t']).len() + start;
            (start..end, None)
        }
    }
}

fn parse_inline_table(cur: &mut Cursor<'_>, base_path: &[String]) -> InlineTableInfo {
    let mut entries = Vec::new();
    let mut inner_comments = Vec::new();
    cur.pos += 1; // '{'
    loop {
        skip_inline_trivia(cur, &mut inner_comments);
        match cur.peek() {
            None => break,
            Some(b'}') => {
                cur.pos += 1;
                break;
            }
            Some(b',') => {
                cur.pos += 1;
                continue;
            }
            _ => {}
        }
        let (rel, _) = parse_dotted_key(cur);
        cur.skip_hws();
        if cur.peek() == Some(b'=') {
            cur.pos += 1;
        }
        cur.skip_hws();
        let mut entry_path = base_path.to_vec();
        entry_path.extend(rel);
        let (val_span, nested) = parse_value(cur, &entry_path);
        entries.push(InlineEntry {
            full_path: entry_path,
            val_span,
            nested,
        });
        skip_inline_trivia(cur, &mut inner_comments);
        if cur.peek() == Some(b',') {
            cur.pos += 1;
        }
    }
    InlineTableInfo {
        entries,
        inner_comments,
    }
}

fn skip_inline_trivia(cur: &mut Cursor<'_>, comments: &mut Vec<Range<usize>>) {
    loop {
        match cur.peek() {
            Some(b' ' | b'\t' | b'\r' | b'\n') => cur.pos += 1,
            Some(b'#') => comments.push(cur.scan_comment()),
            _ => break,
        }
    }
}

fn unescape_basic(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('b') => out.push('\u{0008}'),
            Some('e') => out.push('\u{001B}'),
            Some('f') => out.push('\u{000C}'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('x') => push_hex_escape(&mut chars, 2, &mut out),
            Some('u') => push_hex_escape(&mut chars, 4, &mut out),
            Some('U') => push_hex_escape(&mut chars, 8, &mut out),
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

fn push_hex_escape(chars: &mut std::str::Chars<'_>, digits: usize, out: &mut String) {
    let hex: String = chars.take(digits).collect();
    if let Ok(code) = u32::from_str_radix(&hex, 16)
        && let Some(ch) = char::from_u32(code)
    {
        out.push(ch);
    }
}
