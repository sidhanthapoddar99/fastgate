use super::{Reach, Watch};
use fastgate_cache::outputs::Outputs;
use fastgate_workspace::config::FastIgnore;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The outputs in the checkout at `top`, a project at its top, whose tool named `roots` and whose
/// config takes out `exclude`.
fn outputs(top: &Path, roots: &[PathBuf], exclude: &[&str]) -> Arc<Outputs> {
    let files = [(".fastignore".to_owned(), exclude.join("\n"))];
    let exclude = FastIgnore::parse(files.into()).unwrap();
    Arc::new(Outputs::new(top, Path::new(""), roots, &exclude, &[]).unwrap())
}

/// A plan for a target whose reach is the whole checkout.
fn planned(root: &Path, uncovered: &[&str], outputs: &Arc<Outputs>) -> Watch {
    let uncovered: Vec<PathBuf> = uncovered.iter().map(PathBuf::from).collect();
    let everything = Reach {
        prefix: PathBuf::new(),
        scope: None,
    };
    Watch::plan(
        root,
        &uncovered,
        (outputs, Arc::new(|_| false)),
        &everything,
    )
}

/// The real path of a new folder, as a checkout's top is.
fn top() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let real = std::fs::canonicalize(dir.path()).unwrap();
    (dir, real)
}

#[test]
fn nothing_left_to_watch_plans_nothing() {
    let (_dir, root) = top();
    let outputs = outputs(&root, &[root.join("out")], &[]);
    let watch = planned(&root, &[], &outputs);
    assert!(matches!(watch, Watch::Idle));
    let watch = planned(&root, &[".cache", "out/gen"], &outputs);
    assert!(matches!(watch, Watch::Idle));
}

#[test]
fn an_ordinary_route_must_stay_open_from_its_own_watch_entry() {
    let (_dir, root) = top();
    let outputs = outputs(&root, &[root.join("out/build")], &[]);
    let entries = ["out", "out/marked/direct", "out/marked/own"].map(PathBuf::from);
    let mut watched = super::ordinary_routes(
        Reach::checkout(),
        &entries,
        &outputs,
        [PathBuf::from("out/marked")].into(),
    );
    for (file, expected) in [
        ("out/file", true),
        ("out/build/input", false),
        ("out/marked/nested/a", false),
        ("out/marked/nested/b", false),
        ("out/marked/direct", true),
        ("out/marked/own/child", true),
        ("elsewhere/file", false),
    ] {
        assert_eq!(watched(Path::new(file)), expected, "{file}");
    }
}

/// What a plan holds, which only a host that can watch plans at all.
#[cfg(all(test, target_os = "linux"))]
mod plans {
    use super::{Outputs, Reach, Watch, outputs, planned, top};
    use fastgate_workspace::config::load::{Find, LoadOptions, load};
    use fastgate_workspace::config::{FastIgnore, test_project};
    use fastgate_workspace::select::Pattern;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    /// A name of the shared list of caches, a tool's root and a path `.fastignore` takes out are
    /// outputs, so no watch plans them. Every other ignored entry is planned.
    #[test]
    fn caches_tool_roots_and_excluded_names_are_never_watched() {
        let (_dir, root) = top();
        let outputs = outputs(&root, &[root.join("web/build")], &["scratch"]);
        let left_out = [".cache", "web/.pytest_cache", "web/build/x", "web/scratch"];
        let kept = [
            "web/dist",
            "web/builder",
            ".cachefile",
            ".fastgate-settings",
        ];
        let entries = match planned(&root, &[left_out, kept].concat(), &outputs) {
            Watch::Planned(plan) => plan.entries,
            _ => Vec::new(),
        };
        let kept: Vec<PathBuf> = kept.iter().map(|entry| root.join(entry)).collect();
        assert_eq!(entries, kept);
    }

    /// The folder a step says it makes is planned however its glob is written, and so is a file
    /// that it makes beside files Git lists. A folder that the target's own tool writes is not,
    /// although it is named by a glob too.
    #[test]
    fn what_a_step_makes_is_planned_and_what_a_tool_writes_is_not() {
        let (_dir, root) = top();
        let glob = |glob: &str| Pattern::in_file(glob.to_owned(), &root);
        let step = ["web/dist", "lib/*/dist/**", "gen/*", "app/made.txt"].map(glob);
        let made = [&step[..], &[glob("**/artifacts")]].concat();
        let exclude = FastIgnore::default();
        let outputs = Outputs::new(&root, Path::new(""), &[], &exclude, &made).unwrap();
        let makes = fastgate_cache::declared::maker(&root, &step).unwrap();
        let kept = [
            "web/dist",
            "lib/one/dist",
            "gen/x.txt",
            "app/made.txt",
            "other",
        ];
        let left_out = ["web/artifacts", "coverage"];
        let entries = [&kept[..], &left_out[..]].concat();
        let entries: Vec<PathBuf> = entries.iter().map(PathBuf::from).collect();
        let of = (&Arc::new(outputs), Arc::new(makes) as _);
        let planned = match Watch::plan(&root, &entries, of, &Reach::checkout()) {
            Watch::Planned(plan) => plan.entries,
            _ => Vec::new(),
        };
        assert_eq!(planned, kept.map(|entry| root.join(entry)));
    }

    /// A check watches only the ignored entries under its own boundary and the ones that it uses, never
    /// another boundary's, and nothing outside the project in a subfolder of the checkout.
    #[test]
    fn a_check_watches_only_ignored_entries_in_its_reach() {
        let dir = tempfile::tempdir().unwrap();
        let boundary = |name: &str, paths: &str, uses: &str| {
            let text =
                format!("language: go\npaths: [{paths}]\nuses: [{uses}]\ntest: {{ t: {{}} }}\n");
            (format!("boundaries/{name}.yaml"), text)
        };
        let config = [
            (
                "boundaries/shared.yaml".to_owned(),
                "paths: ['lib/**']\n".to_owned(),
            ),
            boundary("a", "'a/**', top.log", "shared"),
            boundary("b", "'b/**'", ""),
        ];
        let config = config.each_ref().map(|(at, text)| (&**at, &**text));
        test_project::write(dir.path(), &config);
        let options = LoadOptions::files_only(Find::Upward(dir.path().into()));
        let loaded = load(&options).unwrap();
        let uncovered: Vec<PathBuf> = [
            "proj/a/dist",
            "proj/a/run.log",
            "proj/b/dist",
            "proj/b/run.log",
            "proj/lib/gen",
            "proj/top.log",
            "proj/other.log",
            "elsewhere/a/dist",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        let plan = |target: &str| {
            let reach = Reach::of(&loaded, "proj/", target);
            let none = outputs(Path::new("/top"), &[], &[]);
            let none = (&none, Arc::new(|_: &Path| false) as _);
            match Watch::plan(Path::new("/top"), &uncovered, none, &reach) {
                Watch::Planned(plan) => plan.entries,
                _ => Vec::new(),
            }
        };
        let under = |paths: &[&str]| {
            paths
                .iter()
                .map(|p| Path::new("/top").join(p))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            plan("a.t"),
            under(&[
                "proj/a/dist",
                "proj/a/run.log",
                "proj/lib/gen",
                "proj/top.log"
            ])
        );
        assert_eq!(plan("b.t"), under(&["proj/b/dist", "proj/b/run.log"]));
    }
}

/// Moves that start a real watch, which only Linux has.
#[cfg(all(test, target_os = "linux"))]
mod moves {
    use super::super::Moment;
    use super::{Watch, outputs, planned};

    /// A plan of a folder, a single file and a path that is not there.
    fn three(root: &tempfile::TempDir) -> Watch {
        std::fs::create_dir_all(root.path().join("dist")).unwrap();
        std::fs::write(root.path().join("loose"), "x").unwrap();
        let none = outputs(root.path(), &[], &[]);
        planned(root.path(), &["dist", "loose", "missing"], &none)
    }

    /// Planned at the decision, armed at the start, ended at the end. No other move changes it.
    #[test]
    fn a_watch_starts_and_ends_with_its_target_only() {
        let root = tempfile::tempdir().unwrap();
        let mut watch = three(&root);
        assert!(matches!(&watch, Watch::Planned(plan) if plan.entries.len() == 3));
        watch.advance(Moment::End);
        assert!(
            matches!(watch, Watch::Planned(_)),
            "a watch that never started cannot end"
        );
        watch.advance(Moment::Start);
        assert!(matches!(watch, Watch::Armed(_)));
        watch.advance(Moment::Start);
        assert!(
            matches!(watch, Watch::Armed(_)),
            "a second start arms nothing more"
        );
        watch.advance(Moment::End);
        assert!(matches!(watch, Watch::Ended(_)));
        watch.advance(Moment::Start);
        watch.advance(Moment::End);
        assert!(
            matches!(watch, Watch::Ended(_)),
            "an ended watch stays ended"
        );
    }

    /// Asking ends a running watch; a watch that never started saw nothing.
    #[test]
    fn asking_what_a_watch_saw_ends_it() {
        let root = tempfile::tempdir().unwrap();
        assert!(three(&root).observed().is_none(), "never started");
        let mut running = three(&root);
        running.advance(Moment::Start);
        assert!(running.observed().is_some_and(|seen| seen.gaps.is_empty()));
        let mut ended = three(&root);
        ended.advance(Moment::Start);
        ended.advance(Moment::End);
        assert!(ended.observed().is_some());
        let mut idle = Watch::Idle;
        idle.advance(Moment::Start);
        assert!(matches!(idle, Watch::Idle) && idle.observed().is_none());
    }
}

/// The wide watch of a read audit, which only Linux has.
#[cfg(all(test, target_os = "linux"))]
mod wide {
    use super::super::Moment;
    use super::{Watch, outputs};
    use fastgate_cache::files::Files;
    use fastgate_workspace::git::Repo;
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// A checkout that lists `src/lib.rs` and `web/README.md`, ignores `data/`, `.cache/` and
    /// `target/`, and holds a file in each.
    fn checkout() -> (tempfile::TempDir, Arc<Files>) {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            (".gitignore", "/data/\n/.cache/\n/target/\n"),
            ("src/lib.rs", "x"),
            ("web/README.md", "x"),
            ("data/input", "x"),
            (".cache/entry", "x"),
            ("target/built", "x"),
        ];
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        fastgate_base::test_git::git(dir.path(), &["init", "-q"]);
        let repo = Repo::open(dir.path()).unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        let index = dir.path().join(".git/index-of-files");
        let files = Files::look(&repo, &index, &Default::default(), until).unwrap();
        (dir, Arc::new(files))
    }

    /// A tool can write beside files the target reads. A named cache stays out.
    #[test]
    fn a_wide_watch_sees_listed_ignored_and_tool_root_opens() {
        let (_dir, files) = checkout();
        let root = files.root().to_owned();
        let outputs = outputs(&root, &[root.join("target")], &[]);
        let mut watch = Watch::plan_wide(&files, &outputs);
        assert!(matches!(&watch, Watch::Planned(plan) if plan.entries == [root.clone()]));
        watch.advance(Moment::Start);
        assert!(matches!(watch, Watch::Armed(_)));
        for path in [
            "src/lib.rs",
            "web/README.md",
            "data/input",
            ".cache/entry",
            "target/built",
        ] {
            std::fs::read(root.join(path)).unwrap();
        }
        watch.advance(Moment::End);
        let seen = watch.observed().unwrap();
        assert!(seen.gaps.is_empty(), "{:?}", seen.gaps);
        let opened: BTreeSet<PathBuf> = seen.stable.into_iter().chain(seen.changed).collect();
        let expected: BTreeSet<PathBuf> =
            ["data/input", "src/lib.rs", "web/README.md", "target/built"]
                .iter()
                .map(|path| root.join(path))
                .collect();
        assert_eq!(opened, expected);
    }
}
