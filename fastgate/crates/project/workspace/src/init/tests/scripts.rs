//! How a test script becomes a boundary.

use super::{boundaries, given, left, parts};

/// What the boundary of one package with this `test` script says below its paths and language.
fn of(script: &str) -> String {
    let manifest = serde_json::json!({ "scripts": { "test": script } }).to_string();
    let files = [
        ("package.json", manifest.as_str()),
        ("test/a.test.js", ""),
        ("jest.json", "{}"),
    ];
    let text = boundaries(&given(&files));
    let start = "== javascript\npaths: [\"**\"]\nlanguage: javascript\n";
    text.strip_prefix(start).unwrap_or(&text).to_owned()
}

const WHOLE: &str = "
custom:
  test:
    type: test
    run: [npm, run, test]
    reads: []  # more files that the tests read, outside of paths
";

#[test]
fn a_plain_call_of_a_test_tool_is_its_group() {
    for (line, want) in [
        ("vitest", "    tool: vitest\n"),
        ("vitest run --passWithNoTests test", WHOLE),
        (
            "vitest run test --passWithNoTests",
            "    files: [test]\n    tool: vitest\n    flags: [--passWithNoTests]\n",
        ),
        (
            "jest --ci --config jest.json",
            "    tool: jest\n    flags: [--ci, --config, jest.json]\n",
        ),
        (
            "jest --testTimeout=9 test",
            "    files: [test]\n    tool: jest\n    flags: [--testTimeout=9]\n",
        ),
        ("bun test ./test", "    files: [test]\n    tool: bun\n"),
        ("tsc --noEmit && eslint . && jest", "    tool: jest\n"),
    ] {
        let want = match want {
            WHOLE => WHOLE.to_owned(),
            _ => format!("\ntest:\n  unit:\n{want}"),
        };
        assert_eq!(of(line), want, "{line}");
    }
}

#[test]
fn every_other_script_stays_the_projects_command() {
    for line in [
        "mocha",
        "vitest run || true",
        "vitest run; echo done",
        "vitest run | tee log",
        "vitest run & wait",
        "jest $FLAGS",
        // A flag is taken as it is, so a shell sign in one must refuse the line.
        "jest --ci=$CI",
        "jest --ci='true'",
        "vitest --silent|tee",
        "vitest --silent;true",
        "oxlint --quiet;./build && jest",
        "jest 'a b'",
        "jest test/*.js",
        "CI=1 jest",
        "npx jest",
        "vitest bench",
        // Arguments that fastgate gives the tool itself, or that pick the tests.
        "jest --onlyChanged",
        "vitest --shard=1/2",
        // What runs before may make what the tests read.
        "node build.js && vitest",
        "npm run build && jest",
        "tsc -b && jest",
        "eslint $(cat list) && jest",
        // What runs after is a part of the script too.
        "jest && node smoke.js",
    ] {
        assert_eq!(of(line), WHOLE, "{line}");
    }
}

#[test]
fn the_checks_before_the_tests_are_named() {
    let manifest = r#"{"scripts": {"test": "tsc --noEmit && oxlint && jest"}}"#;
    let found = given(&[("package.json", manifest), ("a.test.js", "")]);
    assert!(
        left(&found)[0].contains("also runs `tsc --noEmit`, `oxlint`, and no check here does"),
        "{:?}",
        left(&found)
    );
}

#[test]
fn a_package_that_tests_nothing_gives_no_boundary() {
    assert_eq!(of("echo \"Error: no test specified\" && exit 1"), "");
    assert_eq!(of(" "), "");
}

#[test]
fn a_manifest_with_a_byte_order_mark_is_read() {
    let found = given(&[(
        "package.json",
        "\u{feff}{\"scripts\": {\"test\": \"jest\"}}",
    )]);
    assert_eq!((found.parts.len(), left(&found).len()), (1, 0));
}

#[test]
fn the_script_of_a_workspace_stands_for_its_packages() {
    let jest = r#"{"scripts": {"test": "jest"}}"#;
    let of = |root: &str, marker: &str| {
        let files = [
            ("package.json", root),
            (marker, ""),
            ("a/package.json", jest),
            ("b/package.json", jest),
        ];
        let found = given(&files);
        (parts(&found).join(" "), left(&found).join(" "))
    };
    let (names, left) = of(r#"{"workspaces": [], "scripts": {"test": "jest"}}"#, "x");
    assert_eq!(names, "javascript");
    assert!(left.contains("2 `test` scripts below it"), "{left}");
    assert_eq!(of(jest, "pnpm-workspace.yaml").0, "javascript");
    // Without a script at its root, or without a workspace, each package speaks for itself.
    assert_eq!(of(r#"{"workspaces": []}"#, "x").0, "a b");
    assert_eq!(of(jest, "x").0, "javascript a b");
}

#[test]
fn several_lockfiles_give_no_guess() {
    let of = |manifest: &str| {
        let locks = [("package-lock.json", "{}"), ("bun.lock", "")];
        let found = given(&[("package.json", manifest), locks[0], locks[1]]);
        (boundaries(&found), left(&found).join(" "))
    };
    let (none, left) = of(r#"{"scripts": {"test": "mocha"}}"#);
    assert!(
        none.is_empty() && left.contains("several lockfiles"),
        "{none} {left}"
    );
    let (named, _) = of(r#"{"packageManager": "bun@1.3.0", "scripts": {"test": "mocha"}}"#);
    assert!(named.contains("    run: [bun, run, test]\n"), "{named}");
}

/// A first test needs no second init. Only the tool knows every test name it accepts.
#[test]
fn a_plain_test_script_keeps_its_group_before_the_first_file() {
    for script in ["vitest", "vitest run", "jest", "bun test"] {
        let manifest = serde_json::json!({ "scripts": { "test": script } }).to_string();
        let config = |file| boundaries(&given(&[("package.json", &manifest), (file, "")]));
        assert_eq!(config("index.js"), config("test/all.spec.js"), "{script}");
    }
    for script in ["vitest run test", "eslint . && jest", "bun test --only"] {
        let manifest = serde_json::json!({ "scripts": { "test": script } }).to_string();
        let found = given(&[("package.json", &manifest), ("test/all.js", "")]);
        assert!(
            boundaries(&found).contains("run: [npm, run, test]"),
            "{script}"
        );
    }
}

/// A nested project makes the outer boundary name its files with more than one glob.
fn jest_regex(settings: &str) -> super::Found {
    let config = format!(r#"module.exports = {{ {settings} testRegex: '\\.test\\.ts$' }};"#);
    given(&[
        ("package.json", r#"{"scripts": {"test": "jest"}}"#),
        ("jest.config.js", &config),
        ("src/main.ts", ""),
        ("tests/a.test.ts", ""),
        ("more/b.test.ts", ""),
        ("native/Cargo.toml", "[package]\nname = 'native'\n"),
        ("native/src/lib.rs", super::RUST_TEST),
    ])
}

#[test]
fn jest_regex_writes_every_literal_root() {
    let found = jest_regex("roots: ['./tests', '<rootDir>/more'],");
    let text = boundaries(&found);
    assert!(text.contains("files: [tests, more]"), "{text}");
    assert!(found.left_out.is_empty(), "{found:?}");
}

#[test]
fn jest_regex_leaves_discovery_to_jest_when_a_root_is_unknown() {
    for settings in [
        "",
        "roots: ['./tests', other],",
        "roots: ['tests'], ...options,",
        "projects: ['other'], roots: ['tests'],",
    ] {
        let found = jest_regex(settings);
        let text = boundaries(&found);
        assert!(text.contains("# files: [tests]"), "{text}");
        assert!(text.contains("files: [\"**\"]"), "{text}");
        assert!(left(&found).iter().any(|why| why.contains("testRegex")));
    }
}
