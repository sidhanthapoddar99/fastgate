//! The files of a project's config, read through a whole load: `fastgate.toml`, one file for each
//! boundary, the ignore list, and what is left of the old layout.

use super::{Find, LoadOptions, Loaded, load};
use crate::boundary::{Owners, Scope, Tracking::Tracked};
use fastgate_diag::Diagnostic;
use std::path::Path;
use tempfile::TempDir;

const API: &str = ".fastgate/boundaries/api.toml";
const WEB: &str = ".fastgate/boundaries/web.toml";
const TARGET: &str = "\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";

fn project(files: &[(&str, &str)]) -> (TempDir, Result<Loaded, Vec<Diagnostic>>) {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("fastgate.toml");
    std::fs::write(&main, "").unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let loaded = load(&LoadOptions::files_only(Find::File(main)));
    (dir, loaded)
}

fn loads(files: &[(&str, &str)]) -> Loaded {
    let (_dir, loaded) = project(files);
    loaded.unwrap_or_else(|faults| panic!("{faults:#?}"))
}

/// Each refusal's code, file, line and words.
fn refused(files: &[(&str, &str)]) -> Vec<(&'static str, String, Option<u32>, String)> {
    let (_dir, loaded) = project(files);
    let Err(faults) = loaded else {
        panic!("the load is refused")
    };
    let told = faults.into_iter().map(|fault| {
        let at = fault.location.as_ref();
        let file = at.map(|at| at.file.to_string_lossy().replace('\\', "/"));
        let line = at.and_then(|at| at.line);
        (fault.code.id, file.unwrap_or_default(), line, fault.cause)
    });
    told.collect()
}

#[track_caller]
fn one(files: &[(&str, &str)]) -> (&'static str, String, Option<u32>, String) {
    let mut all = refused(files);
    assert_eq!(all.len(), 1, "{all:#?}");
    all.remove(0)
}

fn api(text: &str) -> String {
    format!("{text}{TARGET}")
}

#[test]
fn a_file_is_one_boundary_with_its_targets_and_is_named_after_it() {
    let loaded = loads(&[
        (API, &api("paths = ['api/**']\nuses = ['web']\n")),
        (WEB, "paths = ['web/**']\n"),
    ]);
    let boundaries: Vec<_> = loaded.project.boundary.keys().collect();
    assert_eq!(boundaries, ["api", "web"]);
    let owners = Owners::new(&loaded.project).unwrap();
    assert_eq!(owners.owners("api/a.rs"), ["api"]);
    let target = &loaded.project.target["t"].value;
    let boundary = target.boundary.as_ref().unwrap();
    assert_eq!(boundary.value, "api");
    // A target in a boundary's file is in every run, with no word about it.
    assert!(loaded.tree.at(&["target", "t", "selection"]).is_none());
    let paths = loaded.tree.at(&["boundary", "api", "paths"]).unwrap();
    assert_eq!(paths.source.file(), Some(Path::new(API)));
}

#[test]
fn what_does_not_belong_in_a_boundarys_file_is_refused_at_its_line() {
    let paths = "paths = ['api/**']\n";
    for (text, line, says) in [
        (
            format!("{paths}[cache]\nreuse = false\n"),
            2,
            "set it in fastgate.toml",
        ),
        (
            format!("{paths}[[rule]]\npaths = ['x']\nignore = true\n"),
            2,
            "`rule`",
        ),
        (
            format!("{paths}{TARGET}boundary = 'api'\n"),
            6,
            "a target in this file tests `api`",
        ),
    ] {
        let (code, file, at, why) = one(&[(API, &text)]);
        assert_eq!(
            (code, file.as_str(), at),
            ("FG2053", API, Some(line)),
            "{why}"
        );
        assert!(why.contains(says), "{why}");
    }
}

#[test]
fn a_target_in_two_files_names_both() {
    let text = api("paths = ['api/**']\n");
    let (code, file, _, why) = one(&[(API, &text), (WEB, &api("paths = ['web/**']\n"))]);
    assert_eq!((code, file.as_str()), ("FG2053", WEB));
    assert!(
        why.contains("`target.t` is defined twice") && why.contains(API),
        "{why}"
    );
}

#[test]
fn a_file_whose_name_is_no_boundarys_and_a_stray_file_are_refused() {
    let text = api("paths = ['api/**']\n");
    let odd = ".fastgate/boundaries/a b.toml";
    let (code, file, _, why) = one(&[(API, &text), (odd, "paths = ['b/**']\n")]);
    assert_eq!((code, file.as_str()), ("FG2053", odd));
    assert!(why.contains("rename the file"), "{why}");
    let stray = ".fastgate/boundaries/notes.txt";
    let (code, file, _, why) = one(&[(API, &text), (stray, "")]);
    assert_eq!((code, file.as_str()), ("FG2053", stray));
    assert!(why.contains("read by nothing"), "{why}");
    loads(&[(API, &text), (".fastgate/boundaries/.api.toml.swp", "")]);
}

#[test]
fn the_ignore_list_reads_like_a_gitignore_and_the_last_line_decides() {
    let text = api("paths = ['**']\nignore = ['api/gen/**']\n");
    let list = "# notes\n*.log\n!/api/keep.log\n/out/\n!/out/\n/out/*\n!/out/kept/\n/out/kept/big.bin\n/a/{b}/\n";
    let loaded = loads(&[(API, &text), (".fastignore", list)]);
    let scope = Scope::new(&loaded.project, "t").unwrap();
    let counted = |path: &str| scope.matches(path, Tracked);
    for path in [
        "api/x.rs",
        "api/keep.log",
        "deep/out/x",
        "out/kept/x",
        "a/b/x",
    ] {
        assert!(counted(path), "{path}");
    }
    for path in [
        "notes.log",
        "api/b.log",
        "out/x",
        "out/kept/big.bin",
        "api/gen/x",
        "a/{b}/x",
    ] {
        assert!(!counted(path), "{path}");
    }
    let ignore = &loaded.project.ignore;
    assert_eq!(ignore[0].source.location("").unwrap().line, Some(2));
}

#[test]
fn a_line_that_cannot_be_kept_is_refused_at_its_place() {
    let text = api("paths = ['api/**']\n");
    let files = [(API, text.as_str()), (".fastignore", "ok\n\na\\\n")];
    let (code, file, line, why) = one(&files);
    assert_eq!(
        (code, file.as_str(), line),
        ("FG2054", ".fastignore", Some(3))
    );
    assert!(why.contains("escape") || why.contains("backslash"), "{why}");
}

#[test]
fn an_ignore_list_in_a_local_file_names_the_files_place() {
    let text = api("paths = ['api/**']\n");
    let files = [
        (API, text.as_str()),
        ("fastgate.local.toml", "ignore = ['x']\n"),
    ];
    let (code, _, _, why) = one(&files);
    assert_eq!(code, "FG2018");
    assert!(why.contains(".fastignore"), "{why}");
}

/// Each part of the old layout gives one error, at its own place, with the command that converts
/// it, and no other fault hides it.
#[test]
fn every_part_of_the_old_layout_names_the_command_that_converts_it() {
    let old = "ignore = ['x']\n[general]\ninclude = ['more.toml']\n[boundary.api]\npaths = 'fastgate.file'\n";
    let all = refused(&[
        ("fastgate.toml", old),
        (
            "more.toml",
            &format!("[test]\nparallel = true\n{TARGET}boundary = 'api'\n"),
        ),
        (".fastgate/targets/more.toml", TARGET),
        (".fastgate/boundaries/api/settings", "[paths]\napi/\n"),
    ]);
    let told: Vec<_> = all
        .iter()
        .map(|(code, file, line, _)| (*code, file.as_str(), *line))
        .collect();
    assert_eq!(
        told,
        [
            ("FG2057", "fastgate.toml", Some(4)),
            ("FG2057", "more.toml", Some(4)),
            ("FG2057", ".fastgate/targets/more.toml", None),
            ("FG2057", ".fastgate/boundaries/api", None),
        ]
    );
    for (.., why) in &all {
        assert!(why.contains("`fastgate config migrate` converts"), "{why}");
    }
    assert!(
        all[0].3.contains("`[boundary.<name>]`, `ignore`"),
        "{}",
        all[0].3
    );
}

#[test]
fn a_boundary_in_both_places_names_both() {
    let files = [
        (
            "fastgate.toml",
            "[test]\nparallel = true\n[boundary.api]\npaths = ['x/**']\n",
        ),
        (API, &api("paths = ['api/**']\n")),
    ];
    let (code, file, line, why) = one(&files);
    assert_eq!(
        (code, file.as_str(), line),
        ("FG2053", "fastgate.toml", Some(3))
    );
    assert!(
        why.contains("defined twice: here as `[boundary.api]`") && why.contains(API),
        "{why}"
    );
}

#[test]
fn a_local_file_still_changes_a_boundary_and_adds_a_target_of_its_own() {
    let mine = "[boundary.api]\ndocs = 'include'\n[target.mine]\nboundary = 'api'\nrunner = 'command'\ncommand = ['true']\n";
    let loaded = loads(&[
        (API, &api("paths = ['api/**']\n")),
        (".fastgate/local/mine.toml", mine),
    ]);
    assert!(loaded.project.boundary["api"].value.docs.is_some());
    let selection = loaded.tree.at(&["target", "mine", "selection"]).unwrap();
    assert_eq!(selection.to_json(), "opt-in");
}

#[test]
fn removed_ignore_settings_point_to_the_migration_at_their_source() {
    let api = api("paths = ['api/**']\n");
    for (file, text, key) in [
        (
            ".fastgate/.fastignore",
            "logs".into(),
            ".fastgate/.fastignore",
        ),
        (
            "fastgate.toml",
            "[cache]\nexclude = []".into(),
            "cache.exclude",
        ),
        (
            "fastgate.local.toml",
            "[cache]\ninclude-ignored = []".into(),
            "cache.include-ignored",
        ),
        (
            API,
            format!("include-ignored = []\n{api}"),
            "boundary.api.include-ignored",
        ),
        (
            API,
            format!("{api}include-ignored = []"),
            "target.t.include-ignored",
        ),
    ] {
        let (_, at, _, why) = one(&[(API, &api), (file, &text)]);
        assert_eq!(at, file);
        assert!(
            why.contains(key) && why.contains("fastgate config migrate"),
            "{why}"
        );
    }
}

mod resources;
