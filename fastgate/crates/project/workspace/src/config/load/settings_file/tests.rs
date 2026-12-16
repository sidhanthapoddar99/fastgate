//! A boundary's settings file, read through a whole load as a project would.

use crate::boundary::{Owners, Scope, Tracking::Tracked};
use crate::config::{Find, LoadOptions, Loaded, load};
use fastgate_diag::Diagnostic;
use std::path::Path;

const TARGET: &str =
    "\n[target.t]\nboundary = \"api\"\nrunner = \"command\"\ncommand = [\"true\"]\n";

/// A project with `toml` as its `fastgate.toml` and `files` beside it.
fn project(
    toml: &str,
    files: &[(&str, &str)],
) -> (tempfile::TempDir, Result<Loaded, Vec<Diagnostic>>) {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let file = dir.path().join("fastgate.toml");
    std::fs::write(&file, format!("{toml}{TARGET}")).unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(file)));
    (dir, loaded)
}

const SETTINGS: &str = ".fastgate/boundaries/api/settings";

fn loads(toml: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, Loaded) {
    let (dir, loaded) = project(toml, files);
    (dir, loaded.unwrap_or_else(|faults| panic!("{faults:#?}")))
}

/// The refusals of a load: code, file shown and line, each cause naming the skill page.
fn refused(toml: &str, files: &[(&str, &str)]) -> Vec<(String, String, Option<u32>, String)> {
    let (_dir, loaded) = project(toml, files);
    let Err(faults) = loaded else {
        panic!("the load is refused")
    };
    faults
        .into_iter()
        .map(|d| {
            let at = d
                .location
                .clone()
                .unwrap_or_else(|| fastgate_diag::Location::file(""));
            let file = at.file.to_string_lossy().replace('\\', "/");
            (d.code.id.to_owned(), file, at.line, d.cause)
        })
        .collect()
}

/// The one refusal of the settings file among the faults of a load. A value that could not be
/// placed may leave a later fault, such as a boundary with no paths, which this ignores.
fn one(toml: &str, files: &[(&str, &str)]) -> (String, String, Option<u32>, String) {
    let mut all = refused(toml, files);
    all.retain(|(code, ..)| code == "FG2053" || code == "FG2054");
    assert_eq!(all.len(), 1, "{all:#?}");
    let fault = all.remove(0);
    assert!(
        fault.3.contains(fastgate_diag::codes::SKILL_PAGE),
        "{fault:?}"
    );
    fault
}

#[test]
fn a_list_is_read_from_its_section_and_counts_from_the_project_root() {
    let file = "# Paths count from the project root.\n[paths]\nservices/api/\nCargo.lock\n";
    let (_dir, loaded) = loads(
        "[boundary.api]\npaths = \"fastgate.file\"\n",
        &[(SETTINGS, file)],
    );
    let owners = Owners::new(&loaded.project).unwrap();
    assert_eq!(owners.owners("services/api/src/lib.rs"), ["api"]);
    assert_eq!(owners.owners("Cargo.lock"), ["api"]);
    assert_eq!(owners.owners("tools/Cargo.lock"), ["api"]);
    assert!(
        owners
            .owners(".fastgate/boundaries/api/services/api/x")
            .is_empty()
    );
    assert!(owners.owners("other/lib.rs").is_empty());
    let paths = &loaded.project.boundary["api"].value.paths;
    let at = paths[0].source.location("").unwrap();
    assert_eq!(at.file, Path::new(SETTINGS));
    assert_eq!(at.line, Some(3));
}

#[test]
fn a_bang_line_takes_back_what_the_lines_before_it_matched() {
    let file = "[paths]\napi/\n[ignore]\napi/fixtures/big/**\n!api/fixtures/big/schema.json\n";
    let (_dir, loaded) = loads(
        "[boundary.api]\npaths = \"fastgate.file\"\nignore = \"fastgate.file\"\n",
        &[(SETTINGS, file)],
    );
    let scope = Scope::new(&loaded.project, "t").unwrap();
    assert!(scope.matches("api/fixtures/big/schema.json", Tracked));
    assert!(!scope.matches("api/fixtures/big/data.bin", Tracked));
    assert!(scope.matches("api/src/main.rs", Tracked));
    assert!(scope.may_contain("api/fixtures/big"));
}

#[test]
fn a_bang_line_in_paths_leaves_the_path_to_no_boundary_in_selection_too() {
    let file = "[paths]\napi/\n!api/generated/\n";
    let (_dir, loaded) = loads(
        "[boundary.api]\npaths = \"fastgate.file\"\n",
        &[(SETTINGS, file)],
    );
    let owners = Owners::new(&loaded.project).unwrap();
    assert!(owners.owners("api/generated/x.rs").is_empty());
    assert!(!owners.owns("api/generated/x.rs"));
    assert_eq!(owners.owners("api/x.rs"), ["api"]);
    let changes = crate::select::Changes {
        paths: vec!["api/generated/x.rs".into()],
        ..Default::default()
    };
    let plan = crate::select::select(&loaded.compiled, &changes).unwrap();
    assert!(plan.run.is_empty(), "{plan:?}");
}

#[test]
fn a_setting_is_read_from_the_settings_section() {
    let file = "[settings]\ndocs = include\nbudget = \"5s\"\n";
    let toml = "[boundary.api]\npaths = [\"api/**\"]\ndocs = \"fastgate.settings\"\nbudget = \"fastgate.settings\"\n";
    let (_dir, loaded) = loads(toml, &[(SETTINGS, file)]);
    let scope = Scope::new(&loaded.project, "t").unwrap();
    assert!(scope.matches("api/README.md", Tracked));
    assert_eq!(
        loaded.config.runs["t"].budget,
        Some(std::time::Duration::from_secs(5))
    );
}

/// The file is config: consulted, kept for the committed check, and an include of the project.
#[test]
fn the_file_joins_the_config_like_an_include() {
    let (dir, loaded) = loads(
        "[boundary.api]\npaths = \"fastgate.file\"\n",
        &[(SETTINGS, "[paths]\napi/\n")],
    );
    let file = dir.path().join(SETTINGS);
    assert!(loaded.consulted_files.contains_key(&file));
    assert_eq!(loaded.loaded_bytes(&file), Some(&b"[paths]\napi/\n"[..]));
    assert!(loaded.includes.contains(&file));
    let layer = loaded
        .layers
        .iter()
        .find(|l| l.file.as_ref() == Some(&file));
    assert!(layer.is_some_and(|l| l.tree.at(&["boundary", "api", "paths"]).is_some()));
    assert!(loaded.keyed_configs().any(|path| *path == file));
}

#[test]
fn a_project_without_the_folder_loads_as_before() {
    let (_dir, loaded) = loads("[boundary.api]\npaths = [\"api/**\"]\n", &[]);
    assert!(loaded.includes.is_empty());
}

#[test]
fn a_list_set_in_both_places_is_refused() {
    let (code, file, line, cause) = one(
        "[boundary.api]\npaths = [\"api/**\"]\n",
        &[(SETTINGS, "[paths]\napi/\n")],
    );
    assert_eq!(
        (code.as_str(), file.as_str(), line),
        ("FG2053", SETTINGS, Some(1))
    );
    assert!(cause.contains("both"), "{cause}");
}

#[test]
fn a_section_or_setting_no_key_points_at_is_refused() {
    let lane = "[boundary.api]\npaths = [\"api/**\"]\n";
    let (code, _, line, cause) = one(lane, &[(SETTINGS, "\n[ignore]\nx/\n")]);
    assert_eq!((code.as_str(), line), ("FG2053", Some(2)));
    assert!(cause.contains("ignore = \"fastgate.file\""), "{cause}");
    let (code, _, line, cause) = one(lane, &[(SETTINGS, "[settings]\ndocs = include\n")]);
    assert_eq!((code.as_str(), line), ("FG2053", Some(2)));
    assert!(cause.contains("docs = \"fastgate.settings\""), "{cause}");
}

#[test]
fn a_file_or_folder_that_names_no_boundary_is_refused() {
    let lane = "[boundary.api]\npaths = [\"api/**\"]\n";
    let (code, file, _, _) = one(
        lane,
        &[(".fastgate/boundaries/web/settings", "[paths]\nweb/\n")],
    );
    assert_eq!(
        (code.as_str(), file.as_str()),
        ("FG2053", ".fastgate/boundaries/web")
    );
    let toml = "[boundary.api]\npaths = \"fastgate.file\"\n";
    let files = [
        (SETTINGS, "[paths]\napi/\n"),
        (".fastgate/boundaries/api/paths", "api/\n"),
    ];
    let (code, file, _, _) = one(toml, &files);
    assert_eq!(
        (code.as_str(), file.as_str()),
        ("FG2053", ".fastgate/boundaries/api/paths")
    );
    let (code, file, _, _) = one(lane, &[(".fastgate/boundaries/README", "x")]);
    assert_eq!(
        (code.as_str(), file.as_str()),
        ("FG2053", ".fastgate/boundaries/README")
    );
}

#[test]
fn a_pointer_with_nothing_to_read_is_refused() {
    let toml = "[boundary.api]\npaths = \"fastgate.file\"\n";
    let (code, file, line, _) = one(toml, &[]);
    assert_eq!(
        (code.as_str(), file.as_str(), line),
        ("FG2053", "fastgate.toml", Some(2))
    );
    let toml = "[boundary.api]\npaths = [\"api/**\"]\nignore = \"fastgate.file\"\n";
    let (code, _, line, cause) = one(toml, &[(SETTINGS, "# nothing yet\n")]);
    assert_eq!((code.as_str(), line), ("FG2053", Some(3)), "{cause}");
}

#[test]
fn the_wrong_word_names_the_right_one() {
    let toml = "[boundary.api]\npaths = \"fastgate.settings\"\n";
    let (code, _, _, cause) = one(toml, &[]);
    assert_eq!(code, "FG2053");
    assert!(
        cause.contains("`paths` takes `\"fastgate.file\"`"),
        "{cause}"
    );
    let toml = "[boundary.api]\npaths = [\"api/**\"]\ndocs = \"fastgate.file\"\n";
    let (_, _, _, cause) = one(toml, &[]);
    assert!(
        cause.contains("`docs` takes `\"fastgate.settings\"`"),
        "{cause}"
    );
    let toml = "[boundaries]\ndocs = \"fastgate.settings\"\n[boundary.api]\npaths = [\"api/**\"]\n";
    let (code, _, _, cause) = one(toml, &[]);
    assert_eq!(code, "FG2053");
    assert!(cause.contains("[boundaries]"), "{cause}");
}

#[test]
fn a_line_the_reader_cannot_place_is_refused_with_its_number() {
    let toml = "[boundary.api]\npaths = \"fastgate.file\"\n";
    let (code, file, line, _) = one(toml, &[(SETTINGS, "api/\n[paths]\napi/\n")]);
    assert_eq!(
        (code.as_str(), file.as_str(), line),
        ("FG2054", SETTINGS, Some(1))
    );
    let (code, _, line, cause) = one(toml, &[(SETTINGS, "[paths]\napi/\n!api/x\napi/x/y\n")]);
    assert_eq!((code.as_str(), line), ("FG2054", Some(4)), "{cause}");
    let (code, _, line, _) = one(toml, &[(SETTINGS, "[paths]\n{a,b}/\n")]);
    assert_eq!((code.as_str(), line), ("FG2054", Some(2)));
    let (code, _, line, _) = one(toml, &[(SETTINGS, "[paths]\na/\n[paths]\nb/\n")]);
    assert_eq!((code.as_str(), line), ("FG2054", Some(3)));
}

#[test]
fn an_unknown_setting_value_is_refused_at_its_line() {
    let toml = "[boundary.api]\npaths = [\"api/**\"]\ndocs = \"fastgate.settings\"\n";
    let (_dir, loaded) = project(toml, &[(SETTINGS, "[settings]\n\ndocs = maybe\n")]);
    let Err(faults) = loaded else {
        panic!("refused")
    };
    let at: Vec<_> = faults
        .iter()
        .map(|d| {
            let at = d.location.as_ref();
            (
                d.code.id,
                at.map(|l| l.file.clone()),
                at.and_then(|l| l.line),
            )
        })
        .collect();
    let file = Some(std::path::PathBuf::from(SETTINGS));
    assert_eq!(at, [("FG2013", file, Some(3))], "{faults:#?}");
}

/// Each settings file the skill's templates ship opens with the header that says how its paths
/// count, so an agent that copies one does not assume Git's own-folder rule.
#[test]
fn every_shipped_settings_file_opens_with_the_header() {
    let templates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/templates");
    let mut seen = 0;
    for template in std::fs::read_dir(&templates).unwrap() {
        let folder = template.unwrap().path().join(super::FOLDER);
        for boundary in std::fs::read_dir(&folder).into_iter().flatten() {
            let file = boundary.unwrap().path().join(super::FILE_NAME);
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(text.starts_with(super::HEADER), "{}", file.display());
            seen += 1;
        }
    }
    assert!(seen > 0, "no template ships a settings file");
}
