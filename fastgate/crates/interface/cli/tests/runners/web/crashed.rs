//! A test that crashes the process it runs in, with the tools themselves.

use super::real::{project, run};

/// Alone, so Jest and Bun run the file in their own process, and then beside another one.
fn fails(runner: &str, modules: &str, import: &str, alone: &str) {
    let dies =
        format!("{import}test('fine', () => {{}});\ntest('dies', () => {{ process.abort(); }});\n");
    let fine = format!("{import}test('fine', () => {{}});\n");
    let sample = project(runner, modules, &[("a.test.js", &dies)]);
    let (exit, _, _, failures, doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(
        failures.get(alone).map(String::as_str),
        Some("failed"),
        "{doc:#}"
    );
    sample.write("b.test.js", &fine);
    let (exit, passed, _, failures, doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc:#}");
    let (name, why) = failures.first_key_value().expect("a failed file");
    assert!(name.starts_with("a.test.js") && why == "failed", "{doc:#}");
    // Vitest 3 stops at a crash, and then the other file may not have ended.
    let other = failures.get("b.test.js").map(String::as_str);
    assert!(passed > 0 || other == Some("failed"), "{doc:#}");
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn a_crash_fails_its_file_in_vitest() {
    let import = "import { test } from 'vitest';\n";
    fails("vitest", "FG_WEB_VITEST", import, "a.test.js");
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn a_crash_fails_its_case_in_jest() {
    fails("jest", "FG_WEB_JEST", "", "a.test.js dies");
}

#[test]
#[ignore = "requires bun"]
fn a_crash_fails_its_file_in_bun() {
    let import = "import { test } from 'bun:test';\n";
    fails("bun", "", import, "a.test.js");
}
