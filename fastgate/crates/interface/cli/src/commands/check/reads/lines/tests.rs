use super::{found, key, lines};
use fastgate_run::verdict_cache::Unclaimed;
use fastgate_workspace::config::migrate::write_test_project;
use fastgate_workspace::config::{Find, LoadOptions, load};

/// `ui` in `front`, which uses `shared`; `server` in `back`.
fn project() -> (tempfile::TempDir, fastgate_workspace::config::Loaded) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    let text = "\
        [boundary.front]\npaths = ['web/**']\nuses = ['shared']\n\
        [boundary.shared]\npaths = ['lib/**']\n[boundary.back]\npaths = ['api/**']\n\
        [target.ui]\nboundary = 'front'\nrunner = 'command'\ncommand = ['true']\n\
        [target.server]\nboundary = 'back'\nrunner = 'command'\ncommand = ['true']\n";
    write_test_project(&file, text).unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(file))).unwrap();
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

/// A file in the target's lane or a lane it uses goes in that lane's `include`, a file Git ignores
/// there too; a file elsewhere goes in the target's `reads`; a file outside the project's folder
/// has no line. Each place gets one line with every path, sorted.
#[test]
fn each_file_gets_the_line_of_the_lane_that_owns_it_or_the_targets_reads() {
    let (_dir, loaded) = project();
    let files = [
        opened("p/api/input", Some("api/input"), true, false),
        opened("p/lib/README.md", Some("lib/README.md"), true, false),
        opened("p/web/dist/out", Some("web/dist/out"), false, true),
        opened("p/web/README.md", Some("web/README.md"), true, false),
        opened("elsewhere/x", None, true, false),
        opened("p/notes.md", Some("notes.md"), true, false),
    ];
    let found = found(&loaded.project, "ui", &files);
    let places: Vec<Option<String>> = found
        .iter()
        .map(|file| {
            file.place
                .as_ref()
                .map(|p| format!("{} {}", p.table, p.key))
        })
        .collect();
    assert_eq!(
        places,
        [
            Some("target.ui reads".into()),
            Some("boundary.shared include".into()),
            Some("boundary.front include".into()),
            Some("boundary.front include".into()),
            None,
            Some("target.ui reads".into()),
        ]
    );
    assert!(found[2].counted_on_linux && found[2].git == "ignored");
    let lines: Vec<_> = lines(&loaded, &found)
        .into_iter()
        .map(|line| (line.file.display().to_string(), line.section, line.line))
        .collect();
    let file = |name: &str| format!(".fastgate/boundaries/{name}.toml");
    assert_eq!(
        lines,
        [
            (
                file("front"),
                None,
                r#"include = ["web/README.md", "web/dist/out"]"#.into()
            ),
            (
                file("front"),
                Some("target.ui".into()),
                r#"reads = ["api/input", "notes.md"]"#.into()
            ),
            (
                file("shared"),
                None,
                r#"include = ["lib/README.md"]"#.into()
            ),
        ]
    );
}

/// A name TOML cannot write bare in a table header is quoted there; a plain one stays bare.
#[test]
fn a_name_that_needs_quotes_gets_them() {
    assert_eq!(key("odd name"), r#""odd name""#);
    assert_eq!(key("web-ui_2"), "web-ui_2");
}
