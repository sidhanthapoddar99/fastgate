use super::{Tree, reached, tree, wide};
use crate::imports::{Reach, js};

pub(super) fn scan(tree: &Tree<'_>) -> Reach {
    js::scan(&tree.sources(), false)
}

/// What `src/a.test.ts` with this text reaches in a package of a few modules.
#[track_caller]
fn reaches(text: &str, expected: &[&str]) {
    let files = [
        (
            "package.json",
            r#"{ "name": "app", "devDependencies": { "left": "1", "@types/right": "1" } }"#,
        ),
        ("src/one.ts", ""),
        ("src/two.tsx", ""),
        ("src/deep/index.ts", ""),
        ("src/a.test.ts", text),
    ];
    assert_eq!(
        reached(&scan(&tree(&files)), "src/a.test.ts"),
        expected,
        "{text}"
    );
}

#[test]
fn every_text_that_leads_to_code_counts() {
    for text in [
        "import { one } from './one'",
        "import './one.ts'",
        "import one from \"./one.js\"",
        "export * from './one'",
        "import {\n  one,\n} from './one'",
        "import one from\n  './one'",
        "const one = await import('./one')",
        "const one = require(\"./one\")",
        "vi.mock('./one', () => ({}))",
        "new URL('./one.ts', import.meta.url)",
        "import Work from './one.ts?worker'",
        "const path = 'src/one.ts'",
        "const path = `${root}/src/one.ts`",
        "join(root, 'src', 'one.ts')",
        "it('is not \"closed'); import './one'",
        "import type { A } from './two'; import './one'",
        "import { type A } from './one'",
    ] {
        reaches(text, &["src/one.ts"]);
    }
    reaches(
        "import './two'; import './deep'",
        &["src/deep/index.ts", "src/two.tsx"],
    );
}

#[test]
fn types_and_installed_packages_lead_to_no_file() {
    for text in [
        "import type { A } from './one'",
        "import type A from './one'",
        "import type {\n  A,\n  B as C,\n} from './one'",
        "export type { A } from './one'",
        "import left from 'left'; import x from 'left/inside'; import 'right'",
        "import fs from 'fs'; import 'node:path'; import 'node:fs/promises'",
        "// import './lost'",
        "/** import './lost'",
        " * import 'lost'",
        "const code = `\nimport './lost'\n`",
        "const from = 'a word from \"lost\"'",
    ] {
        reaches(text, &[]);
    }
}

#[test]
fn what_leads_nowhere_is_everything() {
    for (line, why) in [
        ("import x from 'lost'", "no known file"),
        ("import x from '#lost'", "no known file"),
        ("import x from '../../lost'", "no known file"),
        ("vi.mock('lost')", "no known file"),
        ("await import(name)", "computed"),
        ("await import(/* here */ name)", "computed"),
        ("await import(`./${name}`)", "computed"),
        ("await import('./' + name)", "imports a name"),
        ("await import(\n  name)", "computed"),
        ("/* here */ await import(name)", "computed"),
        ("const tick = '`'; import 'lost'", "no known file"),
        ("require(name)", "computed"),
        ("await vi.importActual(name)", "computed"),
        ("const load = createRequire(import.meta.url)", "computed"),
        ("import.meta.glob('./*.ts')", "computed"),
        ("require.context('.')", "computed"),
        ("fs.readdirSync(dir)", "walks"),
        ("await glob('*.ts')", "walks"),
    ] {
        let text = format!("\n{line}\n");
        let files = [
            ("package.json", "{}"),
            ("src/one.ts", ""),
            ("src/a.test.ts", text.as_str()),
        ];
        let found = scan(&tree(&files));
        assert!(found.wide("src/a.test.ts").is_some(), "{line}");
        wide(&found, "src/a.test.ts", ("src/a.test.ts", 2), why);
    }
    let files = [
        ("src/one.ts", ""),
        ("src/a.test.ts", "const here = import.meta.url"),
    ];
    wide(
        &scan(&tree(&files)),
        "src/a.test.ts",
        ("src/a.test.ts", 0),
        "own path",
    );
}

#[test]
fn an_import_that_leads_nowhere_in_own_code_is_left_to_the_tools_report() {
    let files = [
        ("src/one.ts", "import 'lost'\nimport(name)"),
        ("src/two.ts", ""),
        ("src/a.test.ts", "import './one'"),
        ("test/b.test.ts", "import './help'"),
        ("test/help.ts", "import 'lost'"),
    ];
    let tree = tree(&files);
    wide(
        &scan(&tree),
        "src/a.test.ts",
        ("src/one.ts", 1),
        "no known file",
    );
    let told = js::scan(&tree.sources(), true);
    assert_eq!(reached(&told, "src/a.test.ts"), ["src/one.ts"]);
    wide(
        &told,
        "test/b.test.ts",
        ("test/help.ts", 1),
        "no known file",
    );
}

#[test]
fn configs_above_a_test_and_mocks_belong_to_it() {
    let files = [
        (
            "package.json",
            r#"{ "jest": { "setupFiles": ["<rootDir>/setup.js"] } }"#,
        ),
        ("setup.js", ""),
        (
            "vitest.config.ts",
            "export default { test: { setupFiles: './early.ts' } }",
        ),
        ("early.ts", "import './deeper'"),
        ("deeper.ts", ""),
        ("app/vite.config.ts", ""),
        ("other/vite.config.ts", ""),
        ("__mocks__/fs.js", ""),
        ("app/a.test.ts", ""),
    ];
    let found = scan(&tree(&files));
    let expected = [
        "__mocks__/fs.js",
        "app/vite.config.ts",
        "deeper.ts",
        "early.ts",
        "setup.js",
        "vitest.config.ts",
    ];
    assert_eq!(reached(&found, "app/a.test.ts"), expected);
    assert_eq!(found.everywhere().collect::<Vec<_>>(), ["__mocks__/fs.js"]);
}

#[test]
fn a_config_that_gives_an_installed_name_to_a_file_takes_its_word_back() {
    let files = |config, jest| {
        [
            ("package.json", jest),
            ("vitest.config.ts", config),
            ("src/fake.ts", ""),
            ("a.test.ts", "import 'left'"),
        ]
    };
    let needs = r#"{ "dependencies": { "left": "1" } }"#;
    let mapped =
        r#"{ "dependencies": { "left": "1" }, "jest": { "moduleNameMapper": { "^left$": "x" } } }"#;
    let plain = files("export default { test: {} }", needs);
    assert_eq!(
        reached(&scan(&tree(&plain)), "a.test.ts"),
        ["vitest.config.ts"]
    );
    for (config, jest) in [
        ("resolve: { alias: { left: fake() } }", needs),
        ("alias: [{ find: 'left', replacement: fake }]", needs),
        ("", mapped),
    ] {
        wide(
            &scan(&tree(&files(config, jest))),
            "a.test.ts",
            ("a.test.ts", 1),
            "no known file",
        );
    }
}
