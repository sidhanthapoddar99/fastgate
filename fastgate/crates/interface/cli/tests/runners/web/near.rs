//! A run over a change starts the test files nearest it first, through the tools' own sequencers.

use super::real::{configure, project};
use super::*;
use std::path::Path;

/// Each test file notes its name in a log as it runs. Every file but `z.test.js` is larger and
/// spends a while, so the tool's own order, which runs the largest first and then the longest,
/// puts `z.test.js` last. Only `z.test.js` imports `shop.js`. The config waits a second as the tool reads it, so the scan always ends
/// before the tool sorts the files.
/// With `own`, the config names the project's own sequencer, which runs the files by name, and that
/// order stays.
fn ordered(runner: &str, modules: &str, import: &str, config: &[(&str, &str)], own: bool) {
    let folder = tempfile::tempdir().expect("a folder for the log");
    let log = folder.path().join("order");
    let note = |name: &str, spend: u32| note(&log, import, name, spend);
    let shop = "module.exports = { price: 1 };\n";
    let near = format!("{}require('./shop.js');\n", note("z", 0));
    let names = ["a", "b", "c", "d", "e"];
    let pad = format!("// {}\n", "x".repeat(400));
    let slow: Vec<_> = names.iter().map(|name| note(name, 150) + &pad).collect();
    let mut files: Vec<(String, &str)> = names
        .iter()
        .zip(&slow)
        .map(|(name, text)| (format!("{name}.test.js"), text.as_str()))
        .collect();
    files.extend([
        ("z.test.js".to_owned(), near.as_str()),
        ("shop.js".to_owned(), shop),
    ]);
    files.extend(
        config
            .iter()
            .map(|(name, text)| ((*name).to_owned(), *text)),
    );
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (name.as_str(), *text))
        .collect();
    let sample = one_worker(runner, modules, &files);
    let order = || std::fs::read_to_string(&log).unwrap_or_default();
    let (exit, passed, .., doc) = super::real::run(&sample, &[]);
    assert_eq!((exit, passed), (0, 6), "{doc:#}");
    assert!(
        order().ends_with("z\n"),
        "the tool's own order: {}",
        order()
    );
    std::fs::remove_file(&log).expect("a log");
    let doc = edited(&sample, 2);
    assert_eq!(doc["cases"]["passed"], 6, "{doc:#}");
    let first = if own { "a\n" } else { "z\n" };
    assert!(order().starts_with(first), "{}\n{doc:#}", order());
    assert_eq!(order().lines().count(), 6, "{}", order());
}

/// A test file that notes its name in `log` and spends `spend` milliseconds.
fn note(log: &Path, import: &str, name: &str, spend: u32) -> String {
    format!(
        "{import}const fs = require('node:fs');\n\
         fs.appendFileSync({log:?}, '{name}\\n');\n\
         test('{name}', () => {{ const end = Date.now() + {spend}; while (Date.now() < end); }});\n"
    )
}

/// The project with one worker, so the files run in the order the tool sorted them.
fn one_worker(runner: &str, modules: &str, files: &[(&str, &str)]) -> Sample {
    let sample = project(runner, modules, files);
    configure(&sample, runner, "parallel: false");
    commit(&sample, "one worker");
    sample
}

/// A green run over a commit that sets the price in `shop.js`.
fn edited(sample: &Sample, price: u32) -> Value {
    sample.write(
        "shop.js",
        &format!("module.exports = {{ price: {price} }};\n"),
    );
    commit(sample, "an edit");
    let args = [
        "run",
        "--only",
        "tests",
        "--json",
        "--no-fail-fast",
        "--changed",
        "HEAD~1",
    ];
    let (doc, out) = sample.json_env(&args, &[LIGHT_JOBS]);
    assert_eq!(code(&out), 0, "{doc:#}");
    doc
}

/// Three files import the change, and `long.test.js`, the smallest and the longest, does not. The
/// tool knows no times in its first run, so the three run first. In the next it does, and the long
/// file takes the second turn instead of the last.
fn in_turn(runner: &str, modules: &str, import: &str, config: (&str, &str)) {
    let folder = tempfile::tempdir().expect("a folder for the log");
    let log = folder.path().join("order");
    let pad = format!("// {}\n", "x".repeat(400));
    let near = |name: &str| note(&log, import, name, 0) + "require('./shop.js');\n" + &pad;
    let (a, b, c) = (near("a"), near("b"), near("c"));
    let other = note(&log, import, "other", 0) + &pad;
    // Far longer than a busy machine needs to load one of the others.
    let long = note(&log, import, "long", 3000);
    let files = [
        ("a.test.js", a.as_str()),
        ("b.test.js", &b),
        ("c.test.js", &c),
        ("other.test.js", &other),
        ("long.test.js", &long),
        ("shop.js", "module.exports = { price: 1 };\n"),
        config,
    ];
    let sample = one_worker(runner, modules, &files);
    let order = |price: u32| {
        let doc = edited(&sample, price);
        let text = std::fs::read_to_string(&log).expect("a log");
        std::fs::remove_file(&log).expect("a log");
        assert_eq!(text.lines().count(), 5, "{text}\n{doc:#}");
        text.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    let mut first = order(2);
    first[..3].sort();
    assert_eq!(first, ["a", "b", "c", "other", "long"], "no times yet");
    let next = order(3);
    assert_eq!(next[1], "long", "{next:?}");
    for near in [&next[0], &next[2]] {
        assert!(["a", "b", "c"].contains(&near.as_str()), "{next:?}");
    }
}

fn commit(sample: &Sample, message: &str) {
    let dir = sample.dir.path();
    git_command(dir, &["add", "-A"]).status().expect("git add");
    git_command(dir, &["commit", "-qm", message])
        .status()
        .expect("git commit");
}

/// Waits a second as Jest reads it. `own` is the project's own sequencer, which runs files by name.
fn jest_config(own: bool) -> String {
    let sequencer = "testSequencer: require.resolve('./by-name.js')";
    format!(
        "const end = Date.now() + 1000;\nwhile (Date.now() < end);\nmodule.exports = {{ {} }};\n",
        if own { sequencer } else { "" }
    )
}

const JEST_BY_NAME: &str = "const Own = require('@jest/test-sequencer').default;\n\
    module.exports = class extends Own { sort(tests) { return [...tests].sort((a, b) => (a.path < b.path ? -1 : 1)); } };\n";

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_starts_the_file_that_imports_the_change_first() {
    ordered(
        "jest",
        "FG_WEB_JEST",
        "",
        &[("jest.config.js", &jest_config(false))],
        false,
    );
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_runs_near_files_and_long_files_in_turn() {
    let config = jest_config(false);
    in_turn("jest", "FG_WEB_JEST", "", ("jest.config.js", &config));
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_keeps_the_projects_own_sequencer() {
    let own = jest_config(true);
    let config = [
        ("jest.config.js", own.as_str()),
        ("by-name.js", JEST_BY_NAME),
    ];
    ordered("jest", "FG_WEB_JEST", "", &config, true);
}

const VITEST_IMPORT: &str = "import { test } from 'vitest';\nimport { createRequire } from 'node:module';\n\
                             const require = createRequire(import.meta.url);\n";

/// Waits a second as Vitest reads it. `own` is the project's own sequencer, which runs files by name.
fn vitest_config(own: bool) -> String {
    let sequencer = "import { BaseSequencer } from 'vitest/node';\n\
        class ByName extends BaseSequencer {\n\
          async sort(files) { return [...files].sort((a, b) => (a.moduleId < b.moduleId ? -1 : 1)); }\n\
        }\n";
    let (head, key) = if own {
        (sequencer, "sequence: { sequencer: ByName }")
    } else {
        ("", "")
    };
    format!(
        "{head}await new Promise((done) => setTimeout(done, 1000));\nexport default {{ test: {{ {key} }} }};\n"
    )
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_starts_the_file_that_imports_the_change_first() {
    let config = vitest_config(false);
    ordered(
        "vitest",
        "FG_WEB_VITEST",
        VITEST_IMPORT,
        &[("vitest.config.mjs", &config)],
        false,
    );
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_runs_near_files_and_long_files_in_turn() {
    let config = vitest_config(false);
    let config = ("vitest.config.mjs", config.as_str());
    in_turn("vitest", "FG_WEB_VITEST", VITEST_IMPORT, config);
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_keeps_the_projects_own_sequencer() {
    let config = vitest_config(true);
    ordered(
        "vitest",
        "FG_WEB_VITEST",
        VITEST_IMPORT,
        &[("vitest.config.mjs", &config)],
        true,
    );
}
