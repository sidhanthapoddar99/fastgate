use super::{Reach, Watch, unwatched};
use std::path::{Path, PathBuf};

/// A plan for a target whose reach is the whole checkout.
fn planned(root: &Path, uncovered: &[&str], outputs: &[PathBuf]) -> Watch {
    let uncovered: Vec<PathBuf> = uncovered.iter().map(PathBuf::from).collect();
    let everything = Reach {
        prefix: PathBuf::new(),
        scope: None,
    };
    Watch::plan(root, &uncovered, outputs, &everything)
}

#[test]
fn nothing_left_to_watch_plans_nothing() {
    let root = tempfile::tempdir().unwrap();
    let outputs = [root.path().join("out")];
    let watch = planned(root.path(), &[], &outputs);
    assert!(matches!(watch, Watch::Idle));
    let watch = planned(
        root.path(),
        &[".cache", "out/gen", ".fastgate-held"],
        &outputs,
    );
    assert!(matches!(watch, Watch::Idle));
}

#[test]
fn caches_fastgate_state_and_build_outputs_are_never_watched() {
    let outputs = [PathBuf::from("/r/web/build")];
    for path in [
        "/r/web/.cache",
        "/r/web/.pytest_cache",
        "/r/web/build/x",
        "/r/a/.fastgate-held",
    ] {
        assert!(unwatched(Path::new(path), &outputs), "{path}");
    }
    for path in [
        "/r/web/dist",
        "/r/web/builder",
        "/r/.cachefile",
        "/r/.fastgate-settings",
    ] {
        assert!(!unwatched(Path::new(path), &outputs), "{path}");
    }
}

/// A target watches only the ignored entries under its own lane and the lanes it uses, never
/// another boundary's, and nothing outside the project in a subfolder of the checkout.
#[cfg(target_os = "linux")]
#[test]
fn a_target_watches_only_ignored_entries_in_its_reach() {
    use fastgate_workspace::config::load::{Find, LoadOptions, load};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    let text = "[boundary.shared]\npaths=['lib/**']\n[boundary.a]\npaths=['a/**','top.log']\nuses=['shared']\n\
                [boundary.b]\npaths=['b/**']\n[target.ta]\nboundary='a'\nrunner='go'\n\
                [target.tb]\nboundary='b'\nrunner='go'\n";
    std::fs::write(&file, text).unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(file))).unwrap();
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
        let reach = Reach::of(&loaded.project, "proj/", target);
        match Watch::plan(Path::new("/top"), &uncovered, &[], &reach) {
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
        plan("ta"),
        under(&[
            "proj/a/dist",
            "proj/a/run.log",
            "proj/lib/gen",
            "proj/top.log"
        ])
    );
    assert_eq!(plan("tb"), under(&["proj/b/dist", "proj/b/run.log"]));
}

/// Moves that start a real watch, which only Linux has.
#[cfg(target_os = "linux")]
mod moves {
    use super::super::Moment;
    use super::{Watch, planned};

    /// A plan of a folder, a single file and a path that is not there.
    fn three(root: &tempfile::TempDir) -> Watch {
        std::fs::create_dir_all(root.path().join("dist")).unwrap();
        std::fs::write(root.path().join("loose"), "x").unwrap();
        planned(root.path(), &["dist", "loose", "missing"], &[])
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
