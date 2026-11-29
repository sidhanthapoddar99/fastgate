//! Each rule in each first language: a planted long or branching test is found, and the same test
//! with an allow comment and a reason is not.

use fast_gate_findings::{Finding, Level};
use fast_gate_testcode::{Enforce, Lang, Policy, check_file};

/// One language's way of writing a test of some lines, and a comment.
struct Writer {
    lang: Lang,
    path: &'static str,
    comment: &'static str,
    open: fn(&str) -> String,
    step: fn(usize) -> String,
    branch: fn(usize) -> String,
    close: &'static str,
}

const WRITERS: [Writer; 3] = [
    Writer {
        lang: Lang::Rust,
        path: "crates/x/tests/long.rs",
        comment: "//",
        open: |name| format!("#[test]\nfn {name}() {{\n"),
        step: |i| format!("    let a{i} = {i};\n"),
        branch: |i| format!("    if a{i} > 0 {{ go(); }}\n"),
        close: "}\n",
    },
    Writer {
        lang: Lang::Python,
        path: "app/tests/test_long.py",
        comment: "#",
        open: |name| format!("def test_{name}():\n"),
        step: |i| format!("    a{i} = {i}\n"),
        branch: |i| format!("    if a{i} > 0:\n        go()\n"),
        close: "\n",
    },
    Writer {
        lang: Lang::TypeScript,
        path: "src/long.test.ts",
        comment: "//",
        open: |name| format!("test('{name}', () => {{\n"),
        step: |i| format!("  const a{i} = {i};\n"),
        branch: |i| format!("  if (a{i} > 0) {{ go(); }}\n"),
        close: "});\n",
    },
];

impl Writer {
    fn test(&self, name: &str, lines: usize, line: fn(usize) -> String) -> String {
        let body: String = (0..lines).map(line).collect();
        format!("{}{body}{}", (self.open)(name), self.close)
    }

    fn allow(&self, rule: &str, reason: &str) -> String {
        format!("{} fast-gate: allow {rule}{reason}\n", self.comment)
    }
}

fn found(w: &Writer, src: &str, policy: &Policy) -> Vec<Finding> {
    check_file(w.path, w.lang, src, policy)
        .expect("a tree")
        .findings
}

fn rules(findings: &[Finding]) -> Vec<&str> {
    findings.iter().filter_map(|f| f.rule.as_deref()).collect()
}

#[test]
fn a_test_over_its_lines_of_code_is_found_and_an_allowed_one_is_not() {
    for w in &WRITERS {
        let long = w.test("long", 45, w.step);
        let short = w.test("short", 10, w.step);
        let found_long = found(w, &format!("{short}\n{long}"), &Policy::default());
        assert_eq!(rules(&found_long), ["test-length"], "{}", w.lang.name());
        assert_eq!(found_long[0].level, Level::Warning, "warn by default");
        assert!(
            found_long[0].message.contains("`long`")
                || found_long[0].message.contains("`test_long`")
        );
        let allowed = format!("{}{long}", w.allow("test-length", " -- one long scenario"));
        assert!(
            found(w, &allowed, &Policy::default()).is_empty(),
            "{}",
            w.lang.name()
        );
    }
}

#[test]
fn an_allow_with_no_reason_allows_nothing_and_is_found() {
    for w in &WRITERS {
        let src = format!(
            "{}{}",
            w.allow("test-length", ""),
            w.test("long", 45, w.step)
        );
        let f = found(w, &src, &Policy::default());
        assert_eq!(rules(&f), ["test-length", "allow"], "{}", w.lang.name());
    }
}

#[test]
fn a_case_table_is_not_counted_as_steps() {
    for w in WRITERS.iter().filter(|w| w.lang != Lang::Python) {
        let rows: String = (0..30).map(|i| format!("        ({i}, {i}),\n")).collect();
        let (open, close) = if w.lang == Lang::Rust {
            ("    let cases = [\n", "    ];\n")
        } else {
            ("  const cases = [\n", "  ];\n")
        };
        let table = format!("{open}{}{close}", rows.replace('(', "[").replace(')', "]"));
        let src = format!(
            "{}{table}{}{}",
            (w.open)("tabled"),
            (0..20).map(w.step).collect::<String>(),
            w.close
        );
        assert!(
            found(w, &src, &Policy::default()).is_empty(),
            "{}",
            w.lang.name()
        );
    }
}

#[test]
fn a_branching_test_is_found_and_an_allowed_one_is_not() {
    for w in &WRITERS {
        let branching = w.test("branching", 11, w.branch);
        let f = found(w, &branching, &Policy::default());
        assert_eq!(rules(&f), ["test-logic"], "{}", w.lang.name());
        assert!(
            f[0].message.contains("cyclomatic complexity 12"),
            "{}: {}",
            w.lang.name(),
            f[0].message
        );
        let allowed = format!(
            "{}{branching}",
            w.allow("test-logic", " -- a state machine walk")
        );
        assert!(
            found(w, &allowed, &Policy::default()).is_empty(),
            "{}",
            w.lang.name()
        );
    }
}

#[test]
fn a_long_test_file_is_found_and_an_allowed_one_is_not() {
    let policy = Policy {
        test_file_length: 30,
        ..Policy::default()
    };
    for w in &WRITERS {
        let tests: String = (0..4)
            .map(|i| w.test(&format!("t{i}"), 8, w.step))
            .collect();
        assert_eq!(
            rules(&found(w, &tests, &policy)),
            ["test-file-length"],
            "{}",
            w.lang.name()
        );
        let allowed = format!(
            "{}\n{tests}",
            w.allow("test-file-length", " -- one suite per protocol")
        );
        assert!(found(w, &allowed, &policy).is_empty(), "{}", w.lang.name());
    }
}

#[test]
fn a_rust_source_file_is_measured_by_its_test_module() {
    let w = &WRITERS[0];
    let policy = Policy {
        test_file_length: 30,
        ..Policy::default()
    };
    let tests: String = (0..4)
        .map(|i| w.test(&format!("t{i}"), 8, w.step))
        .collect();
    let code: String = (0..60).map(|i| format!("pub fn f{i}() {{}}\n")).collect();
    let src = format!("{code}#[cfg(test)]\nmod tests {{\n{tests}}}\n");
    let f = check_file("crates/x/src/lib.rs", Lang::Rust, &src, &policy)
        .expect("a tree")
        .findings;
    assert_eq!(rules(&f), ["test-file-length"]);
    assert!(
        f[0].message.starts_with("test module `tests` has"),
        "{}",
        f[0].message
    );
    assert_eq!(f[0].line, Some(62));
}

#[test]
fn a_rule_set_to_off_gives_nothing() {
    let w = &WRITERS[1];
    let src = w.test("long", 45, w.step);
    assert_eq!(found(w, &src, &Policy::default())[0].level, Level::Warning);
    let off = Policy {
        test_length_level: Enforce::Off,
        ..Policy::default()
    };
    assert!(found(w, &src, &off).is_empty());
}

#[test]
fn forty_lines_of_code_pass_and_forty_one_are_found() {
    for w in &WRITERS {
        // The rows a test takes besides its steps: Rust's and TypeScript's opening and closing
        // lines, Python's `def` line.
        let frame = if w.lang == Lang::Python { 1 } else { 2 };
        let forty = w.test("forty", 40 - frame, w.step);
        assert!(
            found(w, &forty, &Policy::default()).is_empty(),
            "{}",
            w.lang.name()
        );
        let forty_one = w.test("forty_one", 41 - frame, w.step);
        let f = found(w, &forty_one, &Policy::default());
        assert_eq!(rules(&f), ["test-length"], "{}", w.lang.name());
        assert!(
            f[0].message.contains("has 41 lines of code"),
            "{}",
            f[0].message
        );
    }
}

#[test]
fn a_public_policy_cannot_make_a_heuristic_fail() {
    let policy = Policy {
        test_sleep_level: Enforce::Fail,
        ..Policy::default()
    };
    let invalid = policy.validate().expect_err("warning-only rule");
    assert_eq!(invalid.code.id, "FG9011");
    let cause = check_file(
        "test_a.py",
        Lang::Python,
        "def test_a():\n    time.sleep(1)\n",
        &policy,
    )
    .expect_err("direct caller must validate the same policy");
    assert_eq!(cause, invalid.cause);
}

#[test]
fn both_length_rules_refuse_fail_at_every_policy_entry() {
    use fast_gate_testcode::{Patch, Settings};

    for (rule, policy, patch) in [
        (
            "test-length",
            Policy {
                test_length_level: Enforce::Fail,
                ..Policy::default()
            },
            Patch {
                test_length_level: Some(Enforce::Fail),
                ..Patch::default()
            },
        ),
        (
            "test-file-length",
            Policy {
                test_file_length_level: Enforce::Fail,
                ..Policy::default()
            },
            Patch {
                test_file_length_level: Some(Enforce::Fail),
                ..Patch::default()
            },
        ),
    ] {
        let invalid = policy.validate().expect_err(rule);
        assert!(invalid.cause.contains(rule));
        assert_eq!(Settings::new(policy).expect_err(rule).code.id, "FG9011");
        let override_error = Settings::default()
            .with_override("**", patch)
            .expect_err(rule);
        assert_eq!(override_error.cause, invalid.cause);
        assert_eq!(
            check_file("test_a.py", Lang::Python, "def test_a(): pass", &policy).expect_err(rule),
            invalid.cause
        );
    }
}
