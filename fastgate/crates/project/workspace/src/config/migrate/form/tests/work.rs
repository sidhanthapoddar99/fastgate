//! Each new check does the same work as the old one did.

use super::super::steps;
use super::{of, project, text};

/// A lint of the folder `web`.
const OXLINT: &str = "\n[target.oxlint]\nrunner = \"oxlint\"\nrung = \"lint\"\nversion = \"1.95.0\"\n\
    executable = \"node_modules/.bin/oxlint\"\nroot = \"web\"\n";

/// A language's file that has a check off is the last word where the boundary says nothing, so
/// files to leave out must not switch it on.
#[test]
fn a_check_that_nobody_had_stays_off_beside_files_to_leave_out() {
    let of_folder = |name: &str| {
        format!(
            "paths = [\"{name}/**\"]\n\n[target.{name}-tests]\nrunner = \"bun\"\ncwd = \"{name}\"\n"
        )
    };
    let form = of(&[
        (
            "fastgate.toml",
            "[gate]\nwithout-paths = { lint = [\"site/gen.ts\"] }\n",
        ),
        (
            ".fastgate/boundaries/web.toml",
            &format!("{}{OXLINT}", of_folder("web")),
        ),
        (".fastgate/boundaries/site.toml", &of_folder("site")),
        (".fastgate/boundaries/shop.toml", &of_folder("shop")),
        ("web/a.test.ts", ""),
        ("site/gen.ts", ""),
        ("site/a.test.ts", ""),
        ("shop/a.test.ts", ""),
    ]);
    let language = text(&form, ".fastgate/languages/typescript.yaml");
    assert!(language.contains("lint: false"), "{language}");
    let site = text(&form, ".fastgate/boundaries/site.yaml");
    assert!(!site.contains("lint") && !site.contains("format"), "{site}");
}

/// The old checks of one package stood in its folder, and a tool found its tests by itself. The
/// new config must cover the same packages and the same tests.
#[test]
fn each_check_does_the_same_work() {
    let crates = "paths = [\"crates/**\"]\n\n\
        [target.core]\nrunner = \"rust\"\nmanifest = \"crates/core/Cargo.toml\"\n\n\
        [target.wide]\nrunner = \"rust\"\nrun-ignored = \"only\"\n\n\
        [target.clippy-core]\nrunner = \"clippy\"\nrung = \"lint\"\nversion = \"0.1.100\"\nroot = \"crates/core\"\n\n\
        [target.clippy-util]\nrunner = \"clippy\"\nrung = \"lint\"\nversion = \"0.1.100\"\nroot = \"crates/util\"\n\n\
        [target.rustfmt]\nrunner = \"rustfmt\"\nrung = \"format\"\nversion = \"1.11.0-stable\"\n";
    let web = "paths = [\"web/**\"]\nignore = [\"web/menu.test.ts\"]\n\n\
               [target.web-tests]\nrunner = \"bun\"\ncwd = \"web\"\n";
    let package = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    let folder = project(&[
        ("fastgate.toml", ""),
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/core/Cargo.toml", &package("core")),
        ("crates/core/src/lib.rs", ""),
        ("crates/util/Cargo.toml", &package("util")),
        ("crates/util/src/lib.rs", ""),
        (".fastgate/boundaries/crates.toml", crates),
        (".fastgate/boundaries/web.toml", web),
        ("web/package.json", "{}"),
        ("web/a.test.ts", ""),
        ("web/menu.test.ts", ""),
    ]);
    let moved = steps::project(folder.path(), steps::Step::Show).expect("a new form");
    assert_eq!(moved.faults, []);
    let same = |check: &&steps::Compared| check.outcome == steps::Outcome::Same;
    let other: Vec<_> = moved.checks.iter().filter(|check| !same(check)).collect();
    assert_eq!(other, Vec::<&steps::Compared>::new());
    assert_eq!(moved.checks.len(), 6);
}

/// Python brings no format check, so the command that made one goes on, and nothing says `format`.
#[test]
fn a_format_check_for_python_stays_a_command() {
    let py = "paths = [\"py/**\"]\n\n[target.ruff]\nrunner = \"ruff\"\nrung = \"lint\"\nversion = \"0.17.0\"\nroot = \"py\"\n\n\
              [target.shape]\nrunner = \"command\"\nrung = \"format\"\ncommand = [\"ruff\", \"format\", \"--check\", \"py\"]\n\n\
              [target.unit]\nrunner = \"pytest\"\ncwd = \"py\"\n";
    let folder = project(&[
        (
            "fastgate.toml",
            "[gate]\nwithout-paths = { lint = [\"py/made.py\", \"doc/**\"] }\n",
        ),
        (".fastgate/boundaries/py.toml", py),
        ("py/pyproject.toml", "[tool.ruff]\n"),
        ("py/test_a.py", ""),
        ("py/made.py", ""),
    ]);
    let moved = steps::project(folder.path(), steps::Step::Show).expect("a new form");
    assert_eq!(moved.faults, []);
    let same = |check: &steps::Compared| check.outcome == steps::Outcome::Same;
    assert!(moved.checks.iter().all(same), "{:?}", moved.checks);
    assert_eq!(moved.checks.len(), 3);
    let texts: Vec<_> = moved.files.iter().map(steps::NewFile::shown).collect();
    let texts = texts.join("\n");
    assert!(!texts.contains("format:"), "{texts}");
    assert!(texts.contains("except: [py/made.py]"), "{texts}");
    let gone = |note: &&super::super::Note| note.text.contains("`doc/**`");
    assert_eq!(
        moved.notes.iter().filter(gone).count(),
        1,
        "{:?}",
        moved.notes
    );
    assert!(
        texts.contains("type: format\n    run: [ruff, format, --check, py]"),
        "{texts}"
    );
}
