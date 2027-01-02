//! A type check that reads what a recipe makes and does not name the recipe.

use super::{Project, lock, package};

/// Clippy takes one exact release only.
const PIN: &str = include_str!("../../../../../../rust-toolchain.toml");
/// It lists the files that are there, and is red without `types.ts`.
const TSC: &str = r#"
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
list() { for file in a.ts types.ts; do [ ! -e "$file" ] || echo "$PWD/$file"; done; }
case "$*" in *--listFilesOnly*) list; exit 0 ;; esac
if [ -e types.ts ]; then list; exit 0; fi
echo "a.ts(1,19): error TS2307: Cannot find module './types' or its corresponding type declarations."
list
exit 1
"#;

const TOOL: &str = "tools:\n  typecheck: { name: tsc, version: 7.0.2, run: [sh, ./tsc] }\n";

/// The check of `kind` reads `made`, first an old one, then none, and then the one of its recipe. The first of
/// `files` reads it, and the second is what the recipe copies.
fn takes_no_old_file(files: &[(&str, &str)], made: &str, kind: &str, boundary: (&str, &str)) {
    let (path, text) = boundary;
    let [(reader, code), (_, seed), ..] = files else {
        panic!("two files")
    };
    let recipe = format!("run: [cp, seed, {made}]\nreads: [seed]\nwrites: [{made}]\n");
    let mut all = files.to_vec();
    all.extend([
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/recipes/types.yaml", recipe.as_str()),
        (path, text),
        (".gitignore", "target\ntypes.ts\nmade.rs\n"),
    ]);
    let project = Project::new(&all);
    project.write(made, seed);
    // A check looks at a change.
    project.write(reader, &format!("{code}// one\n"));
    let line = |does: &str| {
        format!(
            "{does} {made}, which the recipe `types` makes. Add `recipes: [types]` under `typecheck`"
        )
    };
    let ask = ["run", "--only", kind, "--delta", "HEAD"];
    for _ in 0..2 {
        let (report, exit) = project.ask(&ask);
        assert_eq!(exit, 3, "{report:#}");
        assert!(report.to_string().contains(&line("reads")), "{report:#}");
    }
    std::fs::remove_file(project.root().join(made)).expect("it was there");
    let (report, exit) = project.ask(&ask);
    assert_eq!(exit, 1, "{report:#}");
    assert!(report.to_string().contains(&line("lacks")), "{report:#}");
    project.write(path, &format!("{text}typecheck: {{ recipes: [types] }}\n"));
    project.commit("the check names the recipe");
    project.write(reader, &format!("{code}// two\n"));
    let state = |seen: &str| {
        let (report, exit) = project.ask(&ask);
        assert_eq!(exit, 0, "{report:#}");
        assert_eq!(report["targets"][0]["cache"]["state"], seen, "{report:#}");
    };
    state("fresh");
    state("reused");
    // What the recipe copies says something else, so the check looks at the new file.
    project.write("seed", &format!("{seed}// two\n"));
    state("fresh");
    let now = std::fs::read_to_string(project.root().join(made));
    assert_eq!(now.expect("the file"), format!("{seed}// two\n"));
    state("reused");
}

#[test]
fn a_typescript_check_names_the_recipe_of_each_file_that_it_reads() {
    takes_no_old_file(
        &[
            ("web/a.ts", "import { A } from './types';\nexport { A };\n"),
            ("seed", "export const A = 1;\n"),
            ("web/tsc", TSC),
            ("web/tsconfig.json", "{}"),
            (".fastgate/languages/typescript.yaml", TOOL),
        ],
        "web/types.ts",
        "types",
        (
            ".fastgate/boundaries/web.yaml",
            "language: typescript\npaths: [web/**]\nroot: web\nlint: false\nformat: false\n",
        ),
    );
}

/// Clippy's lint stands for the type check.
#[test]
fn a_rust_lint_that_checks_the_types_needs_the_recipe_too() {
    takes_no_old_file(
        &[
            ("app/src/lib.rs", "mod made;\npub use made::A;\n"),
            ("seed", "pub const A: u8 = 1;\n"),
            ("app/Cargo.toml", &package("app")),
            ("app/Cargo.lock", &lock("app")),
            ("rust-toolchain.toml", PIN),
        ],
        "app/src/made.rs",
        "lint",
        (
            ".fastgate/boundaries/app.yaml",
            "language: rust\npaths: [app/**]\nformat: false\n",
        ),
    );
}
