//! The new form of whole configs.

use super::{NewForm, new_form};
use crate::config::form::keys::boundary::Boundary;
use crate::config::form::keys::language::{C, CSharp, Go, JavaScript, Python, Rust, TypeScript};
use crate::config::form::keys::project::Project;
use crate::config::form::keys::recipe::Recipe;
use crate::config::form::keys::resource::Resource;
use crate::config::form::keys::skip::Skip;
use crate::config::form::testing::read;
use std::path::{Path, PathBuf};

mod databases;
mod types;
mod work;

/// Prints the new form of the config in `$FASTGATE_SHOW`, for a person who looks at it.
#[test]
#[ignore = "prints the config that FASTGATE_SHOW names"]
fn show() {
    let root = std::env::var("FASTGATE_SHOW").expect("FASTGATE_SHOW names a folder");
    let form = migrated(Path::new(&root));
    print(&form);
    read_back(&form);
}

fn migrated(root: &Path) -> NewForm {
    new_form(root, "0.9.0").unwrap_or_else(|faults| {
        panic!(
            "{}",
            faults
                .iter()
                .map(|f| format!("{f:?}\n"))
                .collect::<String>()
        )
    })
}

/// Reads each new file as the type of its folder, so every key and value in it is one that exists.
fn read_back(form: &NewForm) {
    for (path, text) in &form.files {
        let path = path.to_string_lossy().replace('\\', "/");
        let name = path.strip_prefix(".fastgate/").unwrap_or(&path);
        let name = name.strip_prefix("local/").unwrap_or(name);
        match name.split_once('/') {
            None if name == "fastgate.yaml" => drop(read::<Project>(text)),
            None if name == "skip.yaml" => drop(read::<Vec<Skip>>(text)),
            Some(("boundaries", _)) => drop(read::<Boundary>(text)),
            Some(("recipes", _)) => drop(read::<Recipe>(text)),
            Some(("resources", _)) => drop(read::<Resource>(text)),
            Some(("languages", "rust.yaml")) => drop(read::<Rust>(text)),
            Some(("languages", "python.yaml")) => drop(read::<Python>(text)),
            Some(("languages", "typescript.yaml")) => drop(read::<TypeScript>(text)),
            Some(("languages", "javascript.yaml")) => drop(read::<JavaScript>(text)),
            Some(("languages", "go.yaml")) => drop(read::<Go>(text)),
            Some(("languages", "c.yaml")) => drop(read::<C>(text)),
            Some(("languages", "csharp.yaml")) => drop(read::<CSharp>(text)),
            _ => assert!(
                !path.ends_with(".yaml"),
                "{path} is no file of the new form"
            ),
        }
    }
}

fn print(form: &NewForm) {
    for (path, text) in &form.files {
        println!("=== {}\n{text}", path.display());
    }
    println!("=== NOTES");
    for note in &form.notes {
        let place = note.file.as_ref().map(|file| file.display().to_string());
        let line = note.line.unwrap_or_default();
        println!(
            "{:?} {}:{line}: {}\n    {}",
            note.kind,
            place.unwrap_or_default(),
            note.old,
            note.text
        );
    }
    println!("=== END");
}

/// The new form of a project with these files, its main file first.
fn of(files: &[(&str, &str)]) -> NewForm {
    let folder = project(files);
    let form = migrated(folder.path());
    read_back(&form);
    form
}

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("a folder");
    for (path, text) in files {
        let path = folder.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("its folder");
        std::fs::write(path, text).expect("the file");
    }
    folder
}

fn text<'a>(form: &'a NewForm, path: &str) -> &'a str {
    form.files.get(Path::new(path)).map_or("", String::as_str)
}

/// Only a line with `!` in `.fastignore` counts a doc, so without it an edit of one that a test
/// reads would run nothing.
#[test]
fn a_boundarys_include_of_docs_counts_them_in_fastignore() {
    let suite = "paths = [\"**\"]\ninclude = [\"docs/**\", \"gen/out.json\"]\n\
                 [target.suite]\nrunner = \"pytest\"\n";
    let form = of(&[
        ("fastgate.toml", ""),
        (".fastgate/boundaries/all.toml", suite),
        ("docs/guide.md", ""),
        ("tests/test_a.py", ""),
    ]);
    let ignore = text(&form, ".fastignore");
    assert!(ignore.lines().any(|line| line == "!docs/**"), "{ignore}");
    assert!(
        ignore.lines().any(|line| line == "!gen/out.json"),
        "{ignore}"
    );
    let boundary = text(&form, ".fastgate/boundaries/all.yaml");
    assert!(boundary.contains("paths: [\"**\"]"), "{boundary}");
}

/// A command has one thread unless it says otherwise, and a group of tests has all.
#[test]
fn a_command_keeps_its_threads() {
    let tools = "paths = [\"tools/**\"]\n\
                 [target.wide]\nrunner = \"command\"\ncommand = [\"make\", \"wide\"]\nparallel = true\n\
                 [target.one]\nrunner = \"command\"\ncommand = [\"make\", \"one\"]\nparallel = false\n";
    let form = of(&[
        ("fastgate.toml", ""),
        (".fastgate/boundaries/tools.toml", tools),
    ]);
    let page = text(&form, ".fastgate/boundaries/tools.yaml");
    let (one, wide) = page.split_once("  wide:").expect("both commands");
    assert!(
        wide.contains("parallel: true") && !one.contains("parallel"),
        "{page}"
    );
}

/// What the tests of a boundary share goes to its top only when each command there says so too.
#[test]
fn a_command_gets_no_word_on_threads_from_the_tests_beside_it() {
    let tests = "paths = [\"api/**\"]\nparallel = false\n\
                 [target.one]\nrunner = \"pytest\"\nargs = [\"api/one\"]\n\
                 [target.two]\nrunner = \"pytest\"\nargs = [\"api/two\"]\n";
    let own = "[target.own]\nrunner = \"command\"\ncommand = [\"make\"]\nparallel = true\n";
    let silent = "[target.own]\nrunner = \"command\"\ncommand = [\"make\"]\n";
    let each = "[target.own]\nrunner = \"command\"\n\
                per-file = { files = [\"api/*.sh\"], command = [\"sh\", \"{file}\"] }\n";
    for (own, count, says) in [
        ("", 1, "language: python\nparallel: false\n"),
        (own, 2, "parallel: true"),
        (each, 2, "    reads: []\n    parallel: false"),
        (silent, 2, "    flags: [api/one]\n    parallel: false"),
    ] {
        let api = format!("{tests}{own}");
        let form = of(&[
            ("fastgate.toml", ""),
            (".fastgate/boundaries/api.toml", &api),
            ("api/one/test_a.py", ""),
            ("api/two/test_b.py", ""),
            ("api/a.sh", ""),
        ]);
        let page = text(&form, ".fastgate/boundaries/api.yaml");
        println!("{page}");
        assert!(page.contains(says), "{page}");
        assert_eq!(page.matches("parallel").count(), count, "{page}");
    }
}

/// A file that no boundary has started one target. Now it makes the gate red.
#[test]
fn a_rule_for_files_without_an_owner_becomes_strict() {
    let main =
        "[boundaries]\ndocs = \"include\"\n[[rule]]\npaths = [\"**\"]\nowner = \"helpers\"\n";
    let map = "paths = [\"map/**\", \"apps/*\"]\n[target.helpers]\nrunner = \"command\"\ncommand = [\"make\"]\n";
    let form = of(&[
        ("fastgate.toml", main),
        (".fastgate/boundaries/map.toml", map),
        ("README.md", ""),
        ("apps/run.sh", ""),
        ("apps/web/deep.sh", ""),
        ("stray.sh", ""),
    ]);
    let project = text(&form, ".fastgate/fastgate.yaml");
    assert!(project.contains("strict: [unowned-code]"), "{project}");
    assert!(
        form.notes.iter().any(|note| note
            .text
            .ends_with("these yet: `apps/web/deep.sh`, `stray.sh`")),
        "{:?}",
        form.notes
    );
}

/// Only what the person sets differently goes to the local folder, and Git leaves it out.
#[test]
fn a_persons_own_files_become_local_ones() {
    let area =
        "paths = [\"area/**\"]\n\n[target.one]\nrunner = \"command\"\ncommand = [\"true\"]\n";
    let form = of(&[
        (
            "fastgate.toml",
            "[test]\nbudget = \"15s\"\nfail-fast = true\n",
        ),
        (".fastgate/boundaries/area.toml", area),
        (
            "fastgate.local.toml",
            "[test]\n# this laptop is slow\nbudget = \"60s\"\n",
        ),
    ]);
    let local = text(&form, ".fastgate/local/fastgate.yaml");
    assert_eq!(
        local,
        "checks:\n  # this laptop is slow\n  case-limit: 60s\n"
    );
    assert!(text(&form, ".fastgate/fastgate.yaml").contains("case-limit: 15s"));
    assert_eq!(text(&form, ".fastgate/.gitignore"), "local/\n");
    let locals = form.files.keys();
    let locals = locals.filter(|file| file.starts_with(".fastgate/local"));
    assert_eq!(locals.count(), 1);
    assert!(!form.old.contains(&PathBuf::from("fastgate.local.toml")));
}

/// Tests run where a recipe copies them to, and a boundary owns the tests of its groups.
#[test]
fn tests_that_lie_or_run_elsewhere_keep_their_place() {
    let view = "[target.view]\nrunner = \"bun\"\ncwd = \"out/view/web\"\npaths = [\"src\"]\nneeds = [\"copy\"]\n";
    let shared = "[target.tools]\nrunner = \"bun\"\ncwd = \".\"\npaths = [\"tools/a.test.ts\"]\n";
    let form = of(&[
        (
            "fastgate.toml",
            "[step.copy]\ncommand = [\"sh\", \"copy.sh\"]\n",
        ),
        (
            ".fastgate/boundaries/web.toml",
            &format!("paths = [\"web/**\"]\n\n{view}"),
        ),
        (
            ".fastgate/boundaries/lib.toml",
            &format!("paths = [\"lib/**\"]\n\n{shared}"),
        ),
        ("web/package.json", "{}"),
        ("web/src/b.test.ts", ""),
        ("lib/c.ts", ""),
        ("tools/a.test.ts", ""),
    ]);
    let web = text(&form, ".fastgate/boundaries/web.yaml");
    let (top, group) = web.split_once("test:").expect("a group");
    assert!(top.contains("root: web\n"), "{web}");
    assert!(group.contains("root: out/view/web\n"), "{web}");
    let lib = text(&form, ".fastgate/boundaries/lib.yaml");
    let (paths, _) = lib.split_once("language:").expect("a language");
    assert!(paths.contains("tools/a.test.ts"), "{lib}");
}
