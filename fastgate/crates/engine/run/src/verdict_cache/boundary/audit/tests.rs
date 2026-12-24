use super::{Sorting, Unclaimed, audit};
use fastgate_reuse::observe::{Gap, Observed};
use std::path::Path;

const TOP: &str = "/top";

/// What a watch of `/top` saw: `stable` and `changed` paths below it, and `gaps`.
fn observed(stable: &[&str], changed: &[&str], gaps: Vec<Gap>) -> Observed {
    let under = |paths: &[&str]| paths.iter().map(|p| Path::new(TOP).join(p)).collect();
    Observed {
        stable: under(stable),
        changed: under(changed),
        gaps,
        ..Observed::default()
    }
}

/// A project in `proj/` where Git lists what is under `proj/src`, `proj/docs` and `other`, the
/// key counts `proj/src/lib.rs`, and an ordinary run watches what is under `proj/dist`.
fn sorted(seen: Observed) -> super::Audit {
    let listed = |path: &Path| {
        ["proj/src", "proj/docs", "other"]
            .iter()
            .any(|f| path.starts_with(f))
    };
    let mut sorting = Sorting {
        redactor: &Default::default(),
        root: Path::new(TOP),
        prefix: Path::new("proj"),
        listed: &listed,
        watched: &mut |path| path.starts_with("proj/dist"),
        claims: &|path| path == Path::new("/top/proj/src/lib.rs"),
        program: &|_| false,
    };
    audit("t", seen, &mut sorting)
}

fn file(path: &str, own: Option<&str>, listed: bool, watched: bool) -> Unclaimed {
    Unclaimed {
        path: path.into(),
        own: own.map(Into::into),
        listed,
        watched,
        program: false,
    }
}

/// Every opened file the key does not count is named once, sorted, with whether Git lists it and
/// whether an ordinary run watches it; one it counts and Git's own files are not.
#[test]
fn an_audit_names_each_opened_file_the_key_leaves_out() {
    let seen = observed(
        &[
            "proj/src/lib.rs",
            "proj/docs/a.md",
            "proj/dist/x",
            "proj/.git/HEAD",
        ],
        &["other/b", "proj/tmp/y"],
        Vec::new(),
    );
    let found = sorted(seen);
    assert_eq!(found.unwatched, None);
    assert!(found.gaps.is_empty());
    assert_eq!(
        found.files,
        [
            file("other/b", None, true, false),
            file("proj/dist/x", Some("dist/x"), false, true),
            file("proj/docs/a.md", Some("docs/a.md"), true, false),
            file("proj/tmp/y", Some("tmp/y"), false, false),
        ]
    );
}

/// A watch that missed some folders says so beside what it saw, so a short list never reads as a
/// whole one.
#[test]
fn a_partial_watch_keeps_its_gaps() {
    let gaps = vec![
        Gap::TooMany { bound: 2, more: 3 },
        Gap::Lost("the kernel's event queue overflowed".into()),
    ];
    let found = sorted(observed(&["proj/docs/a.md"], &[], gaps));
    assert_eq!(found.unwatched, None);
    assert_eq!(found.files.len(), 1);
    assert_eq!(found.gaps.len(), 2);
    assert!(found.lost_events);
    assert!(
        found.gaps[0].contains("3 more were not watched"),
        "{:?}",
        found.gaps
    );
}

#[test]
fn a_truncated_walk_reports_a_lower_bound_even_at_the_watch_limit() {
    let gaps = vec![Gap::DiscoveryLimit, Gap::TooMany { bound: 2, more: 3 }];
    let found = sorted(observed(&[], &[], gaps));
    assert!(found.discovery_truncated);
    assert!(found.gaps[1].contains("at least 3 more"));
}

/// A watch that never started is no audit: it lists nothing, and says why.
#[test]
fn a_watch_that_could_not_start_is_no_audit() {
    let gaps = vec![Gap::Unavailable("inotify_init1: EMFILE".into())];
    let found = sorted(observed(&["proj/docs/a.md"], &[], gaps));
    assert!(found.files.is_empty());
    let why = found.unwatched.expect("a reason");
    assert!(why.contains("EMFILE"), "{why}");
}

#[test]
fn an_unavailable_reader_cannot_erase_event_loss_or_folder_counts() {
    let mut seen = observed(
        &[],
        &[],
        vec![
            Gap::Lost("reader failed".into()),
            Gap::Unavailable("no reader".into()),
        ],
    );
    seen.roots.entry("src".into()).or_default().eligible = 3;
    let found = sorted(seen);
    assert!(found.unwatched.is_some());
    assert!(found.lost_events);
    assert_eq!(found.roots["src"].eligible, 3);
    assert_eq!(found.gaps.len(), 1);
}

#[test]
fn a_non_utf8_unclaimed_read_is_counted_anonymously() {
    use fastgate_base::os_str::{NEVER_UNICODE, from_units};
    let mut seen = observed(&["other/public"], &[], Vec::new());
    let bad = from_units(&[NEVER_UNICODE]);
    seen.stable
        .insert(Path::new(TOP).join("unknown").join(&bad));
    seen.stable.insert(Path::new(TOP).join(".git").join(bad));
    let found = sorted(seen);
    assert_eq!(found.protected, 1);
    assert_eq!(found.files, [file("other/public", None, true, false)]);
}

#[test]
fn protected_ignored_audit_gap_has_no_folder_name() {
    let gap = Gap::Folder {
        folder: Path::new(TOP).join("proj/.env.private-audit"),
        why: "denied".into(),
    };
    let result = sorted(observed(&[], &[], vec![gap]));
    assert!(!result.lost_events);
    assert_eq!(result.gaps, ["cannot watch 1 protected ignored folder"]);
}

#[test]
fn root_counts_withhold_protected_names_and_total_the_smaller_trees() {
    use fastgate_reuse::observe::Folders;
    let mut seen = Observed::default();
    let one = Folders {
        listed: 1,
        eligible: 1,
        watched: 1,
    };
    for n in 0..40 {
        seen.roots.insert(format!("tree-{n}").into(), one);
    }
    seen.roots
        .insert(".env.private-audit".into(), Folders { listed: 10, ..one });
    let found = sorted(seen);
    assert_eq!(found.roots["./protected"].listed, 10);
    assert_eq!(found.roots["./other"].listed, 9);
    assert_eq!(found.roots.values().map(|n| n.listed).sum::<usize>(), 50);
    assert!(!found.roots.keys().any(|k| k.contains("private-audit")));
}
