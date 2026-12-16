//! A run over a change starts the test files nearest it first, through the tools' own sequencers.

use super::real::project;
use super::*;

/// Each test file notes its name in a log as it runs. Every file but `z.test.js` is larger and
/// spends a while, so the tool's own order, which runs the largest first and then the longest,
/// puts `z.test.js` last. Only `z.test.js` imports `shop.js`. The config waits a second as the tool reads it, so the scan always ends
/// before the tool sorts the files.
/// With `own`, the config names the project's own sequencer, which runs the files by name, and that
/// order stays.
fn ordered(runner: &str, modules: &str, import: &str, config: &[(&str, &str)], own: bool) {
    let folder = tempfile::tempdir().expect("a folder for the log");
    let log = folder.path().join("order");
    let note = |name: &str, spend: u32| {
        format!(
            "{import}const fs = require('node:fs');\n\
             fs.appendFileSync({log:?}, '{name}\\n');\n\
             test('{name}', () => {{ const end = Date.now() + {spend}; while (Date.now() < end); }});\n"
        )
    };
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
    let sample = project(runner, modules, &files);
    // One worker, so the files run in the order the tool sorted them.
    let one = format!("[target.web]\nrunner = '{runner}'\nthreads = 1\n");
    sample.write("fastgate.toml", &crate::common::bounded(one));
    commit(&sample, "one worker");
    let order = || std::fs::read_to_string(&log).unwrap_or_default();
    let (exit, passed, .., doc) = super::real::run(&sample, &[]);
    assert_eq!((exit, passed), (0, 6), "{doc:#}");
    assert!(
        order().ends_with("z\n"),
        "the tool's own order: {}",
        order()
    );
    std::fs::remove_file(&log).expect("a log");
    sample.write("shop.js", "module.exports = { price: 2 };\n");
    commit(&sample, "an edit");
    let args = ["run", "--json", "--no-fail-fast", "--changed", "HEAD~1"];
    let (doc, out) = sample.json_env(&args, &[LIGHT_JOBS]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 6, "{doc:#}");
    let first = if own { "a\n" } else { "z\n" };
    assert!(order().starts_with(first), "{}\n{doc:#}", order());
    assert_eq!(order().lines().count(), 6, "{}", order());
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
