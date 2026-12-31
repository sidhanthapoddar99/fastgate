use super::{ConfigInputs, Job, Kind, Scope, Tool, UnitScope, named, selected, short_capture_jobs};
use fastgate_workspace::check::Unit;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, test_project};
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
        let named = named(Kind::Lint, &loaded, LINT, changes, false, &[], &configs).unwrap();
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
        assert_eq!(named.units.len(), usize::from(!changes.paths.is_empty()));
        let owned = changes.paths.iter().any(|path| path == "app/a.py");
        assert_eq!(selected.len(), usize::from(owned));
        for pick in named.units.iter().chain(&selected) {
            assert_eq!(pick.name, LINT);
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

const LINT: &str = "fixture.lint";

/// The worker and its retry bind the same selection. The file stamps it checks
/// during either attempt still include the ignored candidates of a native list.
#[test]
fn an_ignored_candidate_can_change_between_attempts_only_for_listing_owners() {
    use fastgate_lint::inputs::snapshot::Snapshot;
    use fastgate_lint::run::CommandBaseline;

    let (_dir, mut loaded, _) = fallback_fixture();
    let mut pick = super::full(Kind::Lint, &loaded, &[], &[]);
    let mut other = loaded.config.checks[LINT].clone();
    other.unit.tool = Tool::Oxfmt;
    other.unit.name = "other.format".into();
    pick.units
        .push(super::UnitPick::new(other.unit.name.clone(), true));
    loaded.config.checks.insert(other.unit.name.clone(), other);
    let name = "app/ignored.item".to_owned();
    let file = loaded.root.join(&name);
    let observe = |text| {
        fs::write(&file, text).unwrap();
        CommandBaseline {
            identities: Snapshot::take(&loaded.root, [&name]).unwrap(),
            units: [
                (LINT.to_owned(), BTreeSet::from([name.clone()])),
                ("other.format".to_owned(), BTreeSet::new()),
            ]
            .into(),
            configs: Default::default(),
        }
    };
    let bind = |seen: &CommandBaseline| pick.binding(&loaded, seen, None, "HEAD").unwrap();
    let mut first = observe("one");
    let mut next = observe("longer");
    assert_ne!(first.identities, next.identities);
    assert_eq!(bind(&first), bind(&next));
    for seen in [&mut first, &mut next] {
        seen.units
            .get_mut("other.format")
            .unwrap()
            .insert(name.clone());
    }
    assert_ne!(bind(&first), bind(&next));
}

/// A project below the checkout's top, with a lint of two files and a test that reads a third.
fn fallback_fixture() -> (tempfile::TempDir, Loaded, Repo) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let package = root.join("package");
    fs::create_dir_all(package.join("app")).unwrap();
    for file in ["app/a.py", "app/b.py"] {
        fs::write(package.join(file), "").unwrap();
    }
    test_project::write(
        &package,
        &[
            ("languages/python.yaml", "tools: { lint: ruff@0.17.6 }\n"),
            (
                "boundaries/fixture.yaml",
                "language: python\nroot: app\npaths: [app/a.py, app/b.py]\ntest: false\n\
                 custom:\n  tests: { type: test, run: ['true'], reads: [app/table.txt] }\n",
            ),
        ],
    );
    let options = LoadOptions::files_only(Find::Upward(package));
    let loaded = fastgate_workspace::config::load(&options).unwrap();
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
        "app/table.txt",
        ".fastgate/fastgate.yaml",
        "app/.fastignore",
    ]
    .map(str::to_owned);
    let project_rules = [
        ("app/.fastignore".to_owned(), "*".to_owned()),
        (
            ".fastignore".to_owned(),
            "/.fastgate/fastgate.yaml".to_owned(),
        ),
    ];
    loaded.project.fastignore =
        fastgate_workspace::config::FastIgnore::parse(project_rules.into()).unwrap();
    let pick = super::full(Kind::Lint, &loaded, &files, &files);
    let kept = [
        "app/a.py",
        "app/table.txt",
        ".fastgate/fastgate.yaml",
        "app/.fastignore",
    ];
    assert_eq!(pick.files, kept);
    assert_eq!(pick.tracked, pick.files);
    assert!(pick.configuration.contains("app/.fastignore"));
}

fn observe_project_baseline(
    root: &std::path::Path,
    unit: &str,
    log: &str,
    tsconfig: &str,
    log_text: Option<&str>,
    tsconfig_text: Option<&str>,
) -> fastgate_lint::run::CommandBaseline {
    use fastgate_lint::inputs::snapshot::Snapshot;
    use fastgate_lint::run::CommandBaseline;

    if let Some(text) = tsconfig_text {
        fs::write(root.join(tsconfig), text).unwrap();
    }
    let mut names = BTreeSet::from([tsconfig.to_owned()]);
    if let Some(text) = log_text {
        fs::write(root.join(log), text).unwrap();
        names.insert(log.to_owned());
    } else {
        let _ = fs::remove_file(root.join(log));
    }
    CommandBaseline {
        identities: Snapshot::take(root, &names).unwrap(),
        units: [(unit.to_owned(), names)].into(),
        configs: [(unit.to_owned(), BTreeSet::from([tsconfig.to_owned()]))].into(),
    }
}

#[test]
fn a_loose_ignored_file_for_project_file_check_does_not_change_binding() {
    crate::languages::register_lint();
    let (_dir, mut loaded, _) = fallback_fixture();
    let mut tsc = loaded.config.checks[LINT].clone();
    tsc.unit.tool = Tool::Tsc;
    tsc.unit.name = "fixture.typecheck".into();
    loaded.config.checks.insert(tsc.unit.name.clone(), tsc);
    let pick = super::full(Kind::Typecheck, &loaded, &[], &[]);
    let (log, tsconfig) = ("log/run.json", "app/tsconfig.json");
    fs::create_dir_all(loaded.root.join("log")).unwrap();
    fs::write(loaded.root.join(tsconfig), "{}").unwrap();
    let observe =
        |l, c| observe_project_baseline(&loaded.root, "fixture.typecheck", log, tsconfig, l, c);
    let bind = |seen: &_| pick.binding(&loaded, seen, None, "HEAD").unwrap();

    let absent = observe(None, None);
    let created = observe(Some("{\"a\":1}"), None);
    let edited = observe(Some("{\"a\":2}"), None);
    assert_eq!(bind(&absent), bind(&created));
    assert_eq!(bind(&created), bind(&edited));

    let changed_cfg = observe(Some("{\"a\":2}"), Some("{\"strict\":true}"));
    assert_ne!(bind(&edited), bind(&changed_cfg));
}

#[test]
fn a_tool_with_known_whole_inputs_is_never_loose() {
    crate::languages::register_lint();
    assert!(!fastgate_lint::run::has_loose_candidates(Tool::Clippy));
    assert!(fastgate_lint::run::has_loose_candidates(Tool::Tsc));

    let (_dir, mut loaded, _) = fallback_fixture();
    let mut clippy = loaded.config.checks[LINT].clone();
    clippy.unit.tool = Tool::Clippy;
    clippy.unit.name = "fixture.clippy".into();
    loaded
        .config
        .checks
        .insert(clippy.unit.name.clone(), clippy);
    let pick = super::full(Kind::Lint, &loaded, &[], &[]);
    let (log, manifest) = ("log/run.json", "app/Cargo.toml");
    fs::create_dir_all(loaded.root.join("log")).unwrap();
    fs::write(loaded.root.join(manifest), "[package]\nname = \"a\"\n").unwrap();

    let absent =
        observe_project_baseline(&loaded.root, "fixture.clippy", log, manifest, None, None);
    let created = observe_project_baseline(
        &loaded.root,
        "fixture.clippy",
        log,
        manifest,
        Some("{}"),
        None,
    );
    assert_ne!(
        pick.binding(&loaded, &absent, None, "HEAD").unwrap(),
        pick.binding(&loaded, &created, None, "HEAD").unwrap()
    );
}
