use super::{found, key, lines};
use fastgate_run::verdict_cache::Unclaimed;
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};

/// `front.ui`, whose boundary uses `shared`; `back.server`.
fn project() -> (tempfile::TempDir, fastgate_workspace::config::Loaded) {
    let dir = tempfile::tempdir().unwrap();
    test_project::write(
        dir.path(),
        &[
            (
                "boundaries/front.yaml",
                "paths: ['web/**']\nuses: [shared]\n\
                 custom:\n  ui: { type: test, run: ['true'], reads: [] }\n",
            ),
            ("boundaries/shared.yaml", "paths: ['lib/**']\n"),
            (
                "boundaries/back.yaml",
                "paths: ['api/**']\ncustom:\n  server: { type: test, run: ['true'], reads: [] }\n",
            ),
        ],
    );
    let loaded = load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap();
    (dir, loaded)
}

fn opened(path: &str, own: Option<&str>, listed: bool, watched: bool) -> Unclaimed {
    Unclaimed {
        path: path.into(),
        own: own.map(Into::into),
        listed,
        watched,
        program: false,
    }
}

/// Every file in the project goes in the check's own `reads`, whichever boundary has it, and a file
/// Git ignores too; a file outside the project's folder has no line. There is one line with every
/// path, sorted.
#[test]
fn each_file_gets_the_line_of_the_check_that_opened_it() {
    let (_dir, loaded) = project();
    let files = [
        opened("p/api/input", Some("api/input"), true, false),
        opened("p/lib/README.md", Some("lib/README.md"), true, false),
        opened("p/web/dist/out", Some("web/dist/out"), false, true),
        opened("p/web/README.md", Some("web/README.md"), true, false),
        opened("elsewhere/x", None, true, false),
        opened("p/notes.md", Some("notes.md"), true, false),
    ];
    let found = found(&loaded, "front.ui", &files);
    let places: Vec<Option<String>> = found
        .iter()
        .map(|file| {
            file.place
                .as_ref()
                .map(|p| format!("{} {}", p.table, p.key))
        })
        .collect();
    let own = || Some("custom.ui reads".to_owned());
    assert_eq!(places, [own(), own(), own(), own(), None, own()]);
    assert!(found[2].counted_on_linux && found[2].git == "ignored");
    let lines = lines(&loaded, &found);
    let [line] = lines.as_slice() else {
        panic!("one line for the one check: {lines:?}");
    };
    assert_eq!(line.file.to_str(), Some(".fastgate/boundaries/front.yaml"));
    assert_eq!(line.section.as_deref(), Some("custom.ui"));
    assert_eq!(
        line.line,
        r#"reads: ["api/input", "lib/README.md", "notes.md", "web/README.md", "web/dist/out"]"#
    );
}

/// A name TOML cannot write bare in a table header is quoted there; a plain one stays bare.
#[test]
fn a_name_that_needs_quotes_gets_them() {
    assert_eq!(key("odd name"), r#""odd name""#);
    assert_eq!(key("web-ui_2"), "web-ui_2");
}
