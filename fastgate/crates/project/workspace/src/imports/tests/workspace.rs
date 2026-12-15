use super::javascript::scan;
use super::{chain, reached, tree, wide};

#[test]
fn aliases_of_a_tsconfig_lead_to_files() {
    let config = "{\n  // a comment\n  \"compilerOptions\": { \"paths\": {\n    \"@/*\": [\"./src/*\"],\n    \"@/lib/*\": [\"./lib/*\"],\n    \"~one\": [\"./src/one.ts\"],\n  } },\n}";
    let files = [
        ("app/tsconfig.json", config),
        ("app/src/one.ts", ""),
        ("app/src/two.ts", ""),
        ("app/src/lib/three.ts", ""),
        ("app/lib/three.ts", ""),
        ("app/a.test.ts", "import '~one'; import '@/two'"),
        ("app/b.test.ts", "import '@/lib/three'"),
        (
            "based/tsconfig.json",
            r#"{ "compilerOptions": { "baseUrl": "src" } }"#,
        ),
        ("based/src/four.ts", ""),
        ("based/c.test.ts", "import 'four'"),
    ];
    let found = scan(&tree(&files));
    assert_eq!(
        reached(&found, "app/a.test.ts"),
        ["app/src/one.ts", "app/src/two.ts"]
    );
    // Which of two patterns wins differs per tool.
    assert_eq!(
        reached(&found, "app/b.test.ts"),
        ["app/lib/three.ts", "app/src/lib/three.ts"]
    );
    assert_eq!(reached(&found, "based/c.test.ts"), ["based/src/four.ts"]);
}

#[test]
fn packages_of_the_workspace_lead_to_their_entries() {
    let library = r##"{
        "name": "@me/lib",
        "imports": { "#inner/*": "./src/inner/*.ts" },
        "exports": {
            ".": { "types": "./src/types.ts", "node": "./src/node.ts", "default": "./src/web.ts" },
            "./tools/*": "./src/tools/*.ts"
        }
    }"##;
    let files = [
        ("lib/package.json", library),
        ("lib/src/types.ts", ""),
        ("lib/src/node.ts", "import '#inner/a'"),
        ("lib/src/web.ts", ""),
        ("lib/src/inner/a.ts", ""),
        ("lib/src/tools/b.ts", ""),
        ("lib/src/hidden.ts", ""),
        ("app/a.test.ts", "import '@me/lib'"),
        ("app/b.test.ts", "import '@me/lib/tools/b'"),
        ("app/c.test.ts", "import '@me/lib/src/hidden'"),
    ];
    let found = scan(&tree(&files));
    let expected = ["lib/src/inner/a.ts", "lib/src/node.ts", "lib/src/web.ts"];
    assert_eq!(reached(&found, "app/a.test.ts"), expected);
    assert_eq!(reached(&found, "app/b.test.ts"), ["lib/src/tools/b.ts"]);
    wide(
        &found,
        "app/c.test.ts",
        ("app/c.test.ts", 1),
        "no known file",
    );
}

#[test]
fn a_package_with_a_built_entry_is_all_its_code_and_the_output() {
    let files = [
        (
            "lib/package.json",
            r#"{ "name": "lib", "main": "./dist/node/index.js", "bin": { "lib": "bin/run.js" } }"#,
        ),
        ("lib/bin/run.js", "import '../dist/cli.js'"),
        ("lib/src/index.ts", ""),
        ("lib/src/cli.ts", ""),
        ("lib/test/help.ts", ""),
        ("app/package.json", r#"{ "name": "app" }"#),
        ("app/src/own.ts", ""),
        ("app/a.test.ts", "import 'lib'"),
        ("app/b.test.ts", "run('../lib/bin/run.js')"),
        ("app/c.test.ts", "import './src/own'"),
    ];
    let found = scan(&tree(&files));
    let code = ["lib/bin/run.js", "lib/src/cli.ts", "lib/src/index.ts"];
    for test in ["app/a.test.ts", "app/b.test.ts"] {
        assert_eq!(reached(&found, test), code);
        assert_eq!(found.built(test), ["lib/dist"]);
    }
    assert_eq!(reached(&found, "app/c.test.ts"), ["app/src/own.ts"]);
    assert!(found.built("app/c.test.ts").is_empty());
    let way = [
        "app/a.test.ts:1 imports the build output lib/dist",
        "the build output lib/dist:0 loads a build of the code of lib",
        "the code of lib:0 loads a build of lib/src/cli.ts",
    ];
    assert_eq!(chain(&found, "app/a.test.ts", "lib/src/cli.ts"), way);
}

#[test]
fn a_missing_file_inside_a_package_is_an_output_of_its_code() {
    let files = [
        ("app/package.json", "{}"),
        ("app/src/one.ts", ""),
        ("app/a.test.ts", "import './gen/client'"),
        ("other/two.ts", ""),
        ("other/b.test.ts", "import './gen/client'"),
    ];
    let found = scan(&tree(&files));
    assert_eq!(reached(&found, "app/a.test.ts"), ["app/src/one.ts"]);
    assert_eq!(found.built("app/a.test.ts"), ["app/gen"]);
    // No package says whose output this is.
    wide(
        &found,
        "other/b.test.ts",
        ("other/b.test.ts", 1),
        "no known file",
    );
}

#[test]
fn a_test_that_starts_a_program_reaches_its_package_and_what_that_needs() {
    let files = [
        ("lib/package.json", r#"{ "name": "lib" }"#),
        ("lib/index.ts", ""),
        ("lib/test/help.ts", ""),
        ("other/package.json", r#"{ "name": "other" }"#),
        ("other/index.ts", ""),
        (
            "app/package.json",
            r#"{ "name": "app", "dependencies": { "lib": "workspace:*", "execa": "1" } }"#,
        ),
        ("app/src/own.ts", ""),
        ("app/test/program.ts", ""),
        ("app/test/a.test.ts", "import { execa } from 'execa'"),
        (
            "app/test/b.test.ts",
            "import { spawn } from 'node:child_process'",
        ),
        ("app/test/c.test.ts", "new Worker(url)"),
        ("app/test/d.test.ts", "Bun.spawn(['x'])"),
    ];
    let found = scan(&tree(&files));
    for test in ["a", "b", "c", "d"] {
        let test = format!("app/test/{test}.test.ts");
        let expected = ["app/src/own.ts", "app/test/program.ts", "lib/index.ts"];
        assert_eq!(reached(&found, &test), expected, "{test}");
    }
}

#[test]
fn two_packages_with_one_name_both_count() {
    let files = [
        ("lib/package.json", r#"{ "name": "lib", "main": "./a.js" }"#),
        ("lib/a.js", ""),
        (
            "test/copy/package.json",
            r#"{ "name": "lib", "main": "./b.js" }"#,
        ),
        ("test/copy/b.js", ""),
        ("test/c.test.js", "import 'lib'"),
    ];
    let found = scan(&tree(&files));
    assert_eq!(
        reached(&found, "test/c.test.js"),
        ["lib/a.js", "test/copy/b.js"]
    );
}
