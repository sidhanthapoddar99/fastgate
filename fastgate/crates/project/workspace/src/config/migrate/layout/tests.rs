//! Conversions of whole projects, as texts.

use super::{New, Old, OnDisk, Project, Role, convert};
use std::path::Path;

fn old(path: &str, text: &str) -> Old {
    let role = match path {
        "fastgate.toml" => Role::Main,
        _ if path.ends_with("/settings") => Role::Settings,
        _ if path.starts_with(".fastgate/targets/") => Role::Targets,
        _ => Role::Include,
    };
    Old {
        path: path.into(),
        role,
        text: text.to_owned(),
    }
}

fn converted(files: &[(&str, &str)]) -> Result<Vec<New>, String> {
    let files: Vec<Old> = files.iter().map(|(path, text)| old(path, text)).collect();
    let on_disk = |path: &str| match path {
        "src" => OnDisk::Folder,
        "Cargo.toml" => OnDisk::File,
        _ => OnDisk::Nothing,
    };
    let project = Project {
        on_disk: &on_disk,
        version: Some("0.3.3"),
    };
    convert(&files, &project)
}

#[track_caller]
fn text<'a>(new: &'a [New], path: &str) -> &'a str {
    let file = new.iter().find(|file| file.path == Path::new(path));
    let file = file.unwrap_or_else(|| panic!("no {path} in {new:#?}"));
    file.text.as_deref().unwrap_or("(gone)")
}

const T: &str = "runner = 'command'\ncommand = ['true']\n";

#[test]
fn a_project_in_one_file_is_split_and_every_comment_stays() {
    let new = converted(&[(
        "fastgate.toml",
        &format!(
            "# Ours.\n\n# notes\nignore = ['**/*.md', 'docs/**'] # no test reads them\n\n[test]\nbudget = '2m' # slow\n\n# The API.\n[boundary.api] # a service\n# its code\npaths = ['src/**', 'Cargo.toml']\nenv = {{ A = '1' }}\n[boundary.api.case-wrap]\nx = ['y']\n\n# Its suite.\n[target.unit]\nboundary = 'api' # as above\n{T}[target.unit.env]\nB = '2'\n\n[boundary.web]\npaths = ['web/**']\n# the end\n"
        ),
    )]);
    let new = new.unwrap();
    assert_eq!(
        text(&new, "fastgate.toml"),
        "# Ours.\n\n[test]\nbudget = '2m' # slow\n\n[general]\nmin-version = \"0.3.3\"\n# the end\n"
    );
    assert_eq!(
        text(&new, ".fastignore"),
        "# notes\n# no test reads them\n*.md\n/docs/\n"
    );
    assert_eq!(
        text(&new, ".fastgate/boundaries/api.toml"),
        format!(
            "# The API.\n# a service\n\n# its code\npaths = [\n    \"src/**\",\n    \"Cargo.toml\",\n]\nenv = {{ A = '1' }}\n[case-wrap]\nx = ['y']\n\n# Its suite.\n# as above\n[target.unit]\n{T}[target.unit.env]\nB = '2'\n"
        )
    );
    assert_eq!(
        text(&new, ".fastgate/boundaries/web.toml"),
        "paths = ['web/**']\n"
    );
}

#[test]
fn settings_files_give_their_lists_and_values_with_their_comments() {
    let settings = "[paths]\n# the code\n/src/\n/Cargo.toml\n# any lock\nuv.lock\n[settings]\n# every doc\ndocs = include\nthreads = 3\n";
    let new = converted(&[
        (
            "fastgate.toml",
            "[general]\nmin-version = \"0.3.2\"\ninclude = [\".fastgate/areas.toml\", \"more.toml\"]\n",
        ),
        (
            ".fastgate/areas.toml",
            "# The areas.\n\n[boundary]\n# The API.\napi = { paths = \"fastgate.file\", docs = \"fastgate.settings\", threads = \"fastgate.settings\" }\n",
        ),
        ("more.toml", "[test]\nbudget = '2m'\n"),
        (".fastgate/boundaries/api/settings", settings),
    ]);
    let new = new.unwrap();
    assert_eq!(
        text(&new, "fastgate.toml"),
        "[general]\nmin-version = \"0.3.3\"\ninclude = [\"more.toml\"]\n\n# The areas.\n"
    );
    assert_eq!(text(&new, ".fastgate/areas.toml"), "(gone)");
    assert_eq!(text(&new, ".fastgate/boundaries/api/settings"), "(gone)");
    assert!(new.iter().all(|file| file.path != Path::new("more.toml")));
    assert_eq!(
        text(&new, ".fastgate/boundaries/api.toml"),
        "# The API.\n\npaths = [\n    # the code\n    \"src/**\",\n    \"Cargo.toml\",\n    # any lock\n    \"**/uv.lock\",\n    \"**/uv.lock/**\",\n]\n# every doc\ndocs = \"include\"\nthreads = 3\n"
    );
}

#[test]
fn a_target_of_the_targets_folder_keeps_how_it_was_selected() {
    let extra = format!(
        "[target.slow]\nboundary = 'api'\n{T}\n[target.usual]\nboundary = 'api'\nselection = 'default'\n{T}\n[[rule]]\npaths = ['x/**']\nignore = true\n"
    );
    let new = converted(&[
        ("fastgate.toml", "[boundary.api]\npaths = ['src/**']\n"),
        (".fastgate/targets/extra.toml", &extra),
        (".fastgate/targets/example.toml", super::OLD_EXAMPLE),
    ]);
    let new = new.unwrap();
    assert_eq!(text(&new, ".fastgate/targets/example.toml"), "(gone)");
    assert_eq!(text(&new, ".fastgate/targets/extra.toml"), "(gone)");
    assert!(text(&new, "fastgate.toml").contains("[[rule]]\npaths = ['x/**']"));
    assert_eq!(
        text(&new, ".fastgate/boundaries/api.toml"),
        format!(
            "paths = ['src/**']\n\n[target.slow]\n{T}selection = \"opt-in\"\n\n[target.usual]\n{T}"
        )
    );
}

#[test]
fn a_target_beside_an_include_that_names_none_keeps_its_selection() {
    let new = converted(&[
        (
            "fastgate.toml",
            &format!(
                "[general]\ninclude = ['ci.toml', 'empty.toml']\n[boundary.app]\npaths = ['src/**']\n[target.t]\nboundary = 'app'\n{T}"
            ),
        ),
        ("ci.toml", "[test]\nbudget = '4m'\n"),
        ("empty.toml", "# nothing yet\n"),
    ]);
    let new = new.unwrap();
    assert!(!text(&new, ".fastgate/boundaries/app.toml").contains("selection"));
    assert!(text(&new, "fastgate.toml").contains("include = ['ci.toml', 'empty.toml']"));
    assert!(new.iter().all(|file| file.text.is_some()), "{new:#?}");
}

#[test]
fn a_default_that_overrides_the_boundary_stays() {
    let target = format!("[target.usual]\nboundary = 'api'\nselection = 'default'\n{T}");
    let new = converted(&[
        (
            "fastgate.toml",
            "[boundary.api]\npaths = ['src/**']\nselection = 'opt-in'\n",
        ),
        (".fastgate/targets/extra.toml", &target),
    ]);
    let new = new.unwrap();
    assert!(text(&new, ".fastgate/boundaries/api.toml").contains("selection = 'default'"));
}

#[test]
fn a_converted_project_has_nothing_left_to_convert() {
    assert_eq!(
        converted(&[("fastgate.toml", "[test]\nthreads = 2\n")]),
        Ok(Vec::new())
    );
}

#[test]
fn what_cannot_be_moved_exactly_is_refused_by_name() {
    let api = "[boundary.api]\npaths = ['src/**']\n";
    for (main, says) in [
        (
            format!("{api}[target.t]\n{T}"),
            "target `t` names no boundary",
        ),
        (
            format!("{api}[target.t]\nboundary = 'web'\n{T}"),
            "no `[boundary.web]`",
        ),
        (
            format!("{api}[boundary.API]\npaths = []\n"),
            "differ only in case",
        ),
        (
            "[boundary.api]\npaths = 'fastgate.file'\n".to_owned(),
            "has no `paths`",
        ),
        ("[boundary.api\n".to_owned(), "fastgate.toml"),
    ] {
        let why = converted(&[("fastgate.toml", &main)]).expect_err(&main);
        assert!(why.contains(says), "{why}");
    }
    let unread = (".fastgate/boundaries/web/settings", "[paths]\nweb/\n");
    let why = converted(&[("fastgate.toml", api), unread]).expect_err("read by nothing");
    assert!(why.contains("boundaries/web/settings"), "{why}");
}
