//! Fixed-seed random property test for `fastgate config migrate`.
//!
//! Generates 240 valid TOML files mixing headers with comments, inline tables, dotted keys, arrays
//! of tables, CRLF, UTF-8 BOM, and missing trailing newlines, asserting all three pre-write
//! invariants, exact comment multiset equality, line-ending/BOM retention, and idempotency.

use super::{rewrite, scan, verify};
use std::collections::BTreeMap;
use std::path::Path;

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        (self.next_u64() % den) < num
    }

    fn pick(&mut self, len: usize) -> usize {
        (self.next_u64() as usize) % len
    }

    fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.pick(i + 1);
            slice.swap(i, j);
        }
    }
}

struct CommentGen {
    next_id: usize,
}

impl CommentGen {
    fn tag(&mut self, rng: &mut Rng, kind: &str, num: u64, den: u64) -> Option<String> {
        if rng.chance(num, den) {
            self.next_id += 1;
            Some(format!("# {kind}{}", self.next_id))
        } else {
            None
        }
    }
}

#[test]
fn fixed_seed_random_files_preserve_all_comments_formatting_and_semantics() {
    let mut rng = Rng(0x5EED_FA57_6A7E_0218);
    let mut total_comments = 0usize;
    let mut rewritten_count = 0usize;

    for case_idx in 0..240 {
        let mut cgen = CommentGen { next_id: 0 };
        let (input, pure_crlf) = generate_file(&mut rng, &mut cgen);
        total_comments += cgen.next_id;

        let output = rewrite::rewrite_toml(&input, false, "fastgate.toml").unwrap_or_else(|e| {
            panic!("case {case_idx} failed rewrite: {e:?}\n--- INPUT ---\n{input:?}")
        });
        if output != input {
            rewritten_count += 1;
        }
        verify::verify_migration(&input, &output, false, Path::new("fastgate.toml")).unwrap_or_else(
            |e| {
                panic!(
                    "case {case_idx} failed verify: {e:?}\n--- INPUT ---\n{input:?}\n--- OUTPUT ---\n{output:?}"
                )
            },
        );

        // Exact comment multiset equality.
        let (_, old_body) = scan::strip_bom(&input);
        let (_, new_body) = scan::strip_bom(&output);
        let old_comments = multiset(scan::extract_comments(old_body));
        let new_comments = multiset(scan::extract_comments(new_body));
        assert_eq!(
            old_comments, new_comments,
            "case {case_idx} comment mismatch\n--- INPUT ---\n{input}\n--- OUTPUT ---\n{output}"
        );

        // BOM, pure CRLF, and trailing newline preserved (when the final line stayed at EOF).
        assert_eq!(
            input.starts_with('\u{feff}'),
            output.starts_with('\u{feff}'),
            "case {case_idx} BOM changed"
        );
        let old_last = scan::split_lines(old_body).last().map(|l| l.text);
        let new_last = scan::split_lines(new_body).last().map(|l| l.text);
        if old_last == new_last {
            assert_eq!(
                input.ends_with('\n'),
                output.ends_with('\n'),
                "case {case_idx} trailing newline changed\n--- INPUT ---\n{input:?}\n--- OUTPUT ---\n{output:?}"
            );
        }
        if pure_crlf {
            let bare_lf = output
                .as_bytes()
                .windows(2)
                .filter(|w| w[1] == b'\n' && w[0] != b'\r')
                .count();
            assert_eq!(
                bare_lf, 0,
                "case {case_idx} introduced bare LF in CRLF file:\n{output:?}"
            );
        }

        // Idempotent on second run.
        let second = rewrite::rewrite_toml(&output, false, "fastgate.toml")
            .unwrap_or_else(|e| panic!("case {case_idx} second rewrite failed: {e:?}\n{output}"));
        assert_eq!(second, output, "case {case_idx} not idempotent");
    }

    assert!(rewritten_count >= 200, "rewritten_count={rewritten_count}");
    assert!(total_comments >= 800, "total_comments={total_comments}");
}

fn generate_file(rng: &mut Rng, cgen: &mut CommentGen) -> (String, bool) {
    let pure_crlf = rng.chance(1, 3);
    let eol = if pure_crlf { "\r\n" } else { "\n" };
    let mut root_parts: Vec<String> = Vec::new();
    let mut sections: Vec<String> = Vec::new();

    let style = rng.pick(4);
    let has_test = rng.chance(1, 3);
    let has_testing = !has_test && rng.chance(1, 4);
    let has_rust_test = rng.chance(1, 3);

    match style {
        0 => add_inline_style(
            rng,
            cgen,
            has_rust_test,
            eol,
            &mut root_parts,
            &mut sections,
        ),
        1 => add_dotted_style(rng, cgen, has_rust_test, eol, &mut root_parts),
        _ => add_table_style(rng, cgen, style == 2, eol, &mut sections),
    }
    add_common_sections(
        rng,
        cgen,
        has_test,
        has_testing,
        has_rust_test,
        eol,
        &mut sections,
    );
    rng.shuffle(&mut sections);
    assemble_file(rng, cgen, &root_parts, &sections, eol, pure_crlf)
}

fn add_inline_style(
    rng: &mut Rng,
    cgen: &mut CommentGen,
    has_rust_test: bool,
    eol: &str,
    root_parts: &mut Vec<String>,
    sections: &mut Vec<String>,
) {
    if rng.chance(3, 4) {
        root_parts.push(make_inline_defaults(rng, cgen, eol));
    }
    if !has_rust_test && rng.chance(2, 3) {
        root_parts.push(make_inline_rust(rng, cgen, eol));
    }
    if rng.chance(1, 2) {
        sections.push(make_table(
            rng,
            cgen,
            "project",
            &["id = \"x\"", "show-insights = true"],
            eol,
        ));
    }
}

fn add_dotted_style(
    rng: &mut Rng,
    cgen: &mut CommentGen,
    has_rust_test: bool,
    eol: &str,
    root_parts: &mut Vec<String>,
) {
    let candidates = [
        (true, 2, 3, "defaults.budget = \"5s\""),
        (true, 2, 3, "defaults.tier = \"fast\""),
        (!has_rust_test, 2, 3, "rust.build-once = true"),
        (true, 1, 2, "project.id = \"x\""),
    ];
    for (allowed, num, den, line) in candidates {
        if !allowed || !rng.chance(num, den) {
            continue;
        }
        let mut s = String::new();
        if let Some(c) = cgen.tag(rng, "abovekey", 2, 5) {
            s.push_str(&c);
            s.push_str(eol);
        }
        s.push_str(line);
        if let Some(c) = cgen.tag(rng, "key", 2, 5) {
            s.push(' ');
            s.push_str(&c);
        }
        s.push_str(eol);
        root_parts.push(s);
    }
}

fn add_table_style(
    rng: &mut Rng,
    cgen: &mut CommentGen,
    dotted_in_rust: bool,
    eol: &str,
    sections: &mut Vec<String>,
) {
    if rng.chance(3, 5) {
        sections.push(make_table(
            rng,
            cgen,
            "project",
            &["id = \"x\"", "show-insights = true"],
            eol,
        ));
    }
    if rng.chance(4, 5) {
        sections.push(make_table(
            rng,
            cgen,
            "defaults",
            &["tier = \"fast\"", "budget = \"5s\"", "fail_fast = false"],
            eol,
        ));
    }
    if dotted_in_rust && rng.chance(2, 3) {
        sections.push(make_table(
            rng,
            cgen,
            "rust",
            &["test-profile.debug = 0", "threads = 3"],
            eol,
        ));
        return;
    }
    if rng.chance(3, 5) {
        sections.push(make_table(
            rng,
            cgen,
            "rust",
            &["build-once = true", "one-target = \"group\"", "threads = 3"],
            eol,
        ));
    }
    if rng.chance(1, 2) {
        sections.push(make_table(
            rng,
            cgen,
            "rust.test-profile",
            &["debug = 0", "opt-level = 1", "incremental = true"],
            eol,
        ));
    }
}

fn add_common_sections(
    rng: &mut Rng,
    cgen: &mut CommentGen,
    has_test: bool,
    has_testing: bool,
    has_rust_test: bool,
    eol: &str,
    sections: &mut Vec<String>,
) {
    if has_test {
        sections.push(make_table_all(rng, cgen, "test", &["threads = 2"], eol));
    } else if has_testing {
        sections.push(make_table_all(rng, cgen, "testing", &["threads = 2"], eol));
    }
    if has_rust_test {
        sections.push(make_table_all(
            rng,
            cgen,
            "rust.test",
            &["threads = 2"],
            eol,
        ));
    }
    sections.push(make_table_all(
        rng,
        cgen,
        "target.t",
        &["runner = \"command\"", "command = [\"true\"]"],
        eol,
    ));
    if rng.chance(1, 2) {
        sections.push(make_array_table(rng, cgen, eol));
    }
}

fn assemble_file(
    rng: &mut Rng,
    cgen: &mut CommentGen,
    root_parts: &[String],
    sections: &[String],
    eol: &str,
    pure_crlf: bool,
) -> (String, bool) {
    let sep = if rng.chance(1, 2) { eol } else { "" };
    let mut out = String::new();
    if rng.chance(1, 4) {
        out.push('\u{feff}');
    }
    for part in root_parts {
        out.push_str(part);
    }
    if !out.is_empty() && !out.ends_with('\u{feff}') && rng.chance(1, 2) {
        out.push_str(eol);
    }
    out.push_str(&sections.join(sep));
    if let Some(c) = cgen.tag(rng, "end", 2, 5) {
        out.push_str(&c);
        out.push_str(eol);
    }
    if rng.chance(1, 4) && out.ends_with(eol) {
        let trimmed = out.len() - eol.len();
        out.truncate(trimmed);
    }
    (out, pure_crlf)
}

fn make_inline_defaults(rng: &mut Rng, cgen: &mut CommentGen, eol: &str) -> String {
    let mut s = String::new();
    if let Some(c) = cgen.tag(rng, "above", 1, 2) {
        s.push_str(&c);
        s.push_str(eol);
    }
    if rng.chance(1, 2) {
        // Multi-line inline table with inner comments.
        s.push_str("defaults = {");
        if let Some(c) = cgen.tag(rng, "in", 2, 3) {
            s.push(' ');
            s.push_str(&c);
        }
        s.push_str(eol);
        s.push_str("  budget = \"5s\",");
        if let Some(c) = cgen.tag(rng, "in", 2, 3) {
            s.push(' ');
            s.push_str(&c);
        }
        s.push_str(eol);
        s.push_str("  tier = \"fast\",");
        s.push_str(eol);
        s.push('}');
    } else {
        s.push_str("defaults = { budget = \"5s\", tier = \"fast\" }");
    }
    if let Some(c) = cgen.tag(rng, "tail", 1, 2) {
        s.push(' ');
        s.push_str(&c);
    }
    s.push_str(eol);
    s
}

fn make_inline_rust(rng: &mut Rng, cgen: &mut CommentGen, eol: &str) -> String {
    let mut s = String::new();
    if let Some(c) = cgen.tag(rng, "above", 1, 2) {
        s.push_str(&c);
        s.push_str(eol);
    }
    s.push_str("rust = { build-once = true, threads = 3 }");
    if let Some(c) = cgen.tag(rng, "tail", 1, 2) {
        s.push(' ');
        s.push_str(&c);
    }
    s.push_str(eol);
    s
}

fn make_table(
    rng: &mut Rng,
    cgen: &mut CommentGen,
    header: &str,
    keys: &[&str],
    eol: &str,
) -> String {
    let mut picked: Vec<&str> = keys.iter().copied().filter(|_| rng.chance(7, 10)).collect();
    rng.shuffle(&mut picked);
    format_table(rng, cgen, header, &picked, eol)
}

fn make_table_all(
    rng: &mut Rng,
    cgen: &mut CommentGen,
    header: &str,
    keys: &[&str],
    eol: &str,
) -> String {
    format_table(rng, cgen, header, keys, eol)
}

fn format_table(
    rng: &mut Rng,
    cgen: &mut CommentGen,
    header: &str,
    keys: &[&str],
    eol: &str,
) -> String {
    let mut s = String::new();
    if let Some(c) = cgen.tag(rng, "above", 2, 5) {
        s.push_str(&c);
        s.push_str(eol);
    }
    s.push('[');
    s.push_str(header);
    s.push(']');
    if let Some(c) = cgen.tag(rng, "header", 2, 5) {
        s.push(' ');
        s.push_str(&c);
    }
    s.push_str(eol);
    for k in keys {
        if let Some(c) = cgen.tag(rng, "abovekey", 2, 5) {
            s.push_str(&c);
            s.push_str(eol);
        }
        s.push_str(k);
        if let Some(c) = cgen.tag(rng, "key", 2, 5) {
            s.push(' ');
            s.push_str(&c);
        }
        s.push_str(eol);
    }
    if let Some(c) = cgen.tag(rng, "tableend", 2, 5) {
        s.push_str(&c);
        s.push_str(eol);
    }
    s
}

fn make_array_table(rng: &mut Rng, cgen: &mut CommentGen, eol: &str) -> String {
    let mut s = String::new();
    if let Some(c) = cgen.tag(rng, "above", 2, 5) {
        s.push_str(&c);
        s.push_str(eol);
    }
    s.push_str("[[rule]]");
    if let Some(c) = cgen.tag(rng, "header", 2, 5) {
        s.push(' ');
        s.push_str(&c);
    }
    s.push_str(eol);
    s.push_str("paths = [\"a\"]");
    s.push_str(eol);
    s.push_str("targets = [\"t\"]");
    s.push_str(eol);
    s
}

fn multiset(items: Vec<(usize, &str)>) -> BTreeMap<&str, usize> {
    let mut map = BTreeMap::new();
    for (_, item) in items {
        *map.entry(item).or_insert(0) += 1;
    }
    map
}
