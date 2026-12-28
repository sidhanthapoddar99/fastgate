//! Tests that crash their process or prevent its exit, with the tools themselves.

use super::real::{configure, project, run};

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

#[test]
#[ignore = "requires node and FG_WEB_JEST with Jest 29 or 30"]
fn jest_with_an_open_handle_keeps_its_real_exit_status() {
    let test = "test('timer', () => { setInterval(() => {}, 1000); });";
    let sample = project("jest", "FG_WEB_JEST", &[("timer.test.js", test)]);
    configure(&sample, "jest", "parallel: false, limit: 12s");
    let (exit, passed, _, _, doc) = run(&sample, &["--no-cache"]);
    assert_eq!((exit, passed), (0, 1), "{doc:#}");
    assert!(doc["diagnostics"].to_string().contains("FG6050"), "{doc:#}");
    sample.write(
        "timer.test.js",
        &format!("{test}\ntest('bad', () => expect(1).toBe(2));"),
    );
    let (exit, _, _, failures, doc) = run(&sample, &["--no-cache"]);
    assert_eq!((exit, failures.len()), (1, 1), "{doc:#}");

    // Coverage can fail after the reporter has written a complete set of passing cases.
    sample.write("timer.test.js", &format!("require('./math');\n{test}"));
    sample.write("math.js", "module.exports = () => {\n return 2;\n};");
    sample.write(
        "jest.config.cjs",
        "module.exports = {collectCoverage:true, coverageThreshold:{global:{lines:100}}};",
    );
    let (exit, passed, _, _, doc) = run(&sample, &["--no-cache"]);
    assert_eq!((exit, passed), (3, 1), "{doc:#}");
    assert!(doc["diagnostics"].to_string().contains("FG6022"), "{doc:#}");
}
