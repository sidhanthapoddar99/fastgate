use super::{found, key, lines};
use fastgate_run::verdict_cache::Unclaimed;
use fastgate_workspace::config::{Find, LoadOptions, load};

/// `ui` in `front`, which uses `shared`; `server` in `back`.
fn project() -> (tempfile::TempDir, fastgate_workspace::config::Loaded) {
    project_with("", None)
}

/// The same project with `front` given `extra` keys, and `settings` as its settings file.
fn project_with(
    extra: &str,
    settings: Option<&str>,
) -> (tempfile::TempDir, fastgate_workspace::config::Loaded) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    if let Some(settings) = settings {
        let folder = dir.path().join(".fastgate/boundaries/front");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("settings"), settings).unwrap();
    }
    let text = format!("[boundary.front]\npaths = ['web/**']\nuses = ['shared']\n{extra}")
        + "\
                [boundary.shared]\npaths = ['lib/**']\n[boundary.back]\npaths = ['api/**']\n\
                [target.ui]\nboundary = 'front'\nrunner = 'command'\ncommand = ['true']\n\
                [target.server]\nboundary = 'back'\nrunner = 'command'\ncommand = ['true']\n";
    std::fs::write(&file, text).unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(file))).unwrap();
    (dir, loaded)
}

fn opened(path: &str, own: Option<&str>, listed: bool, watched: bool) -> Unclaimed {
    Unclaimed {
        path: path.into(),
        own: own.map(Into::into),
        listed,
        watched,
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
    let lines: Vec<(String, String)> = lines(&loaded, &found)
        .into_iter()
        .map(|line| {
            assert_eq!(line.file, std::path::Path::new("fastgate.toml"));
            assert_eq!(line.section, line.place.table);
            (line.place.table, line.line)
        })
        .collect();
    assert_eq!(
        lines,
        [
            (
                "boundary.front".into(),
                r#"include = ["web/README.md", "web/dist/out"]"#.into()
            ),
            (
                "boundary.shared".into(),
                r#"include = ["lib/README.md"]"#.into()
            ),
            (
                "target.ui".into(),
                r#"reads = ["api/input", "notes.md"]"#.into()
            ),
        ]
    );
}

/// A boundary whose `include` its settings file holds gets the paths there, in `[include]`, one
/// pattern per line; the target's `reads` still goes in fastgate.toml.
#[test]
fn an_include_kept_in_the_settings_file_gets_its_lines_there() {
    let settings = "[include]\nweb/fixtures/\n";
    let (_dir, loaded) = project_with("include = \"fastgate.file\"\n", Some(settings));
    let files = [
        opened("p/web/README.md", Some("web/README.md"), true, false),
        opened("p/web/dist/out", Some("web/dist/out"), false, true),
        opened("p/api/input", Some("api/input"), true, false),
    ];
    let found = found(&loaded.project, "ui", &files);
    let lines: Vec<(String, String, String)> = lines(&loaded, &found)
        .into_iter()
        .map(|line| (line.file.display().to_string(), line.section, line.line))
        .collect();
    assert_eq!(
        lines,
        [
            (
                ".fastgate/boundaries/front/settings".into(),
                "include".into(),
                "web/README.md\nweb/dist/out".into()
            ),
            (
                "fastgate.toml".into(),
                "target.ui".into(),
                r#"reads = ["api/input"]"#.into()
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
