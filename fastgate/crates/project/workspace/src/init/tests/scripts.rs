//! How a test script becomes a target.

use super::{all_built, left, targets};

/// The targets of one package with this `test` script, without the first line.
fn of(script: &str) -> String {
    let manifest = serde_json::json!({ "scripts": { "test": script } }).to_string();
    let files = [
        ("package.json", manifest.as_str()),
        ("test/a.test.js", ""),
        ("jest.json", "{}"),
    ];
    targets(&all_built(&files))
}

const WHOLE: &str = "[target.js]\nrunner = \"command\"\ncommand = [\"npm\", \"run\", \"test\"]";

#[test]
fn a_plain_call_of_a_test_tool_is_its_target() {
    for (line, want) in [
        ("vitest", "runner = \"vitest\""),
        ("vitest run --passWithNoTests test", WHOLE),
        (
            "vitest run test --passWithNoTests",
            "runner = \"vitest\"\nargs = [\"--passWithNoTests\"]\npaths = [\"test\"]",
        ),
        (
            "jest --ci --config jest.json",
            "runner = \"jest\"\nargs = [\"--ci\", \"--config\", \"jest.json\"]",
        ),
        (
            "jest --testTimeout=9 test",
            "runner = \"jest\"\nargs = [\"--testTimeout=9\"]\npaths = [\"test\"]",
        ),
        ("bun test ./test", "runner = \"bun\"\npaths = [\"./test\"]"),
        ("tsc --noEmit && eslint . && jest", "runner = \"jest\""),
    ] {
        let want = if want == WHOLE {
            want.to_owned()
        } else {
            format!("[target.js]\n{want}")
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
    let found = all_built(&[("package.json", manifest)]);
    assert!(
        left(&found)[0].contains("also runs `tsc --noEmit`, `oxlint`, and no target does"),
        "{:?}",
        left(&found)
    );
}

#[test]
fn a_package_that_tests_nothing_gives_no_target() {
    assert_eq!(of("echo \"Error: no test specified\" && exit 1"), "");
    assert_eq!(of(" "), "");
}

#[test]
fn a_manifest_with_a_byte_order_mark_is_read() {
    let found = all_built(&[(
        "package.json",
        "\u{feff}{\"scripts\": {\"test\": \"jest\"}}",
    )]);
    assert_eq!((found.targets.len(), left(&found).len()), (1, 0));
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
        let found = all_built(&files);
        let names: Vec<_> = found
            .targets
            .iter()
            .map(|target| target.name.clone())
            .collect();
        (names.join(" "), left(&found).join(" "))
    };
    let (names, left) = of(r#"{"workspaces": [], "scripts": {"test": "jest"}}"#, "x");
    assert_eq!(names, "js");
    assert!(left.contains("2 `test` scripts below it"), "{left}");
    assert_eq!(of(jest, "pnpm-workspace.yaml").0, "js");
    // Without a script at its root, or without a workspace, each package speaks for itself.
    assert_eq!(of(r#"{"workspaces": []}"#, "x").0, "js-a js-b");
    assert_eq!(of(jest, "x").0, "js js-a js-b");
}

#[test]
fn several_lockfiles_give_no_guess() {
    let of = |manifest: &str| {
        let locks = [("package-lock.json", "{}"), ("bun.lock", "")];
        let found = all_built(&[("package.json", manifest), locks[0], locks[1]]);
        (targets(&found), left(&found).join(" "))
    };
    let (none, left) = of(r#"{"scripts": {"test": "mocha"}}"#);
    assert!(
        none.is_empty() && left.contains("several lockfiles"),
        "{none} {left}"
    );
    let (named, _) = of(r#"{"packageManager": "bun@1.3.0", "scripts": {"test": "mocha"}}"#);
    assert!(
        named.ends_with("command = [\"bun\", \"run\", \"test\"]"),
        "{named}"
    );
}
