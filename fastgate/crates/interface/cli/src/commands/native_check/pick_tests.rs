use super::{ConfigInputs, Job, Kind, Scope, Tool, UnitScope, named, selected, short_capture_jobs};
use fastgate_workspace::check::Unit;
use fastgate_workspace::config::{Find, LoadOptions, Loaded};
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Changes;
use std::collections::BTreeSet;
use std::fs;
use std::time::Duration;

#[test]
fn a_short_rust_batch_can_share_the_lease_with_changed_file_formatting() {
    let clippy = unit(Tool::Clippy);
    let format = unit(Tool::Rustfmt);
    let files = BTreeSet::from(["src/lib.rs".into()]);
    let job = |unit, scope| Job {
        unit,
        scope,
        limit: Duration::from_secs(5),
    };
    assert!(short_capture_jobs(&[
        job(&clippy, Scope::Full),
        job(&format, Scope::Changed(&files)),
    ]));
    assert!(!short_capture_jobs(&[
        job(&clippy, Scope::Full),
        job(&format, Scope::Full),
    ]));
}

fn unit(tool: Tool) -> Unit {
    Unit {
        name: tool.name().into(),
        tool,
        root: String::new(),
        paths: vec![],
        launcher: vec![],
        executable: None,
        version: String::new(),
        project_file: None,
        args: vec![],
        clippy: Default::default(),
        incremental: false,
    }
}

#[test]
fn outside_changes_never_widen_lint_or_select_an_automatic_unit() {
    let (_dir, loaded, repo) = fallback_fixture();
    let configs = ConfigInputs::default();
    let assert_scope = |changes: &Changes| {
        let named = named(Kind::Lint, &loaded, "python", changes, false, &[], &configs).unwrap();
        let selected = selected(
            Kind::Lint,
            &loaded,
            changes,
            &repo,
            None,
            super::selection::Unlisted {
                unverified: &[],
                unseen: &[],
                settled: &Default::default(),
            },
            &configs,
            &mut None,
        )
        .unwrap()
        .units;
        assert_eq!(named.len(), usize::from(!changes.paths.is_empty()));
        let owned = changes.paths.iter().any(|path| path == "app/a.py");
        assert_eq!(selected.len(), usize::from(owned));
        for pick in named.iter().chain(&selected) {
            assert_eq!(pick.name, "python");
            assert!(matches!(pick.scope, UnitScope::Changed), "{changes:?}");
        }
    };
    for mut paths in [vec![], vec!["app/a.py".to_owned()]] {
        assert_scope(&Changes {
            paths: paths.clone(),
            outside: vec!["shared.txt".into()],
            ..Changes::default()
        });
        paths.push("README.md".into());
        assert_scope(&Changes {
            paths,
            ..Changes::default()
        });
    }
}

fn fallback_fixture() -> (tempfile::TempDir, Loaded, Repo) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let package = root.join("package");
    fs::create_dir_all(package.join("app")).unwrap();
    let path = package.join("fastgate.toml");
    fastgate_workspace::config::migrate::write_test_project(
        &path,
        r#"[boundary.fixture]
paths = ['app/*.py']
[target.app-tests]
boundary = 'fixture'
runner = "command"
command = ["true"]
[[rule]]
paths = ["app/*.py"]
owner = "app-tests"
[target.python]
boundary = 'fixture'
runner = "ruff"
rung = "lint"
version = "0.17.6"
root = "app"
paths = ["a.py", "b.py"]
reads = ["app/*.py"]
"#,
    )
    .unwrap();
    let loaded =
        fastgate_workspace::config::load(&LoadOptions::files_only(Find::File(path))).unwrap();
    let repo = Repo {
        top: root.to_owned(),
        prefix: "package/".into(),
        index: None,
        git_dir: root.join(".git"),
        common: None,
    };
    (dir, loaded, repo)
}

#[test]
fn fastignore_prunes_incidental_inventory_but_keeps_readers_and_config() {
    let (_dir, mut loaded, _) = fallback_fixture();
    let files = [
        "app/a.py",
        "app/data.txt",
        "fastgate.toml",
        "app/.fastignore",
    ]
    .map(str::to_owned);
    let project_rules = [
        ("app/.fastignore".to_owned(), "*".to_owned()),
        (".fastignore".to_owned(), "/fastgate.toml".to_owned()),
    ];
    loaded.project.fastignore =
        fastgate_workspace::config::FastIgnore::parse(project_rules.into()).unwrap();
    let pick = super::full(Kind::Lint, &loaded, &files, &files);
    assert_eq!(pick.files, ["app/a.py", "fastgate.toml", "app/.fastignore"]);
    assert_eq!(pick.tracked, pick.files);
    assert!(pick.configuration.contains("app/.fastignore"));
}
