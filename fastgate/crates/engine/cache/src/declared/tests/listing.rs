//! The snapshots of one moment share one listing: the checkout is listed once and each input
//! stamped once for all of them. A snapshot that must see what changed after that moment takes a
//! new listing, and it sees an added file and an edited one.

use super::*;
use crate::inventory::tests::{MAPPED, OPENS};

fn opens() -> usize {
    OPENS.with(std::cell::Cell::get)
}

fn stamps(request: &Request<'_>, listing: &Listing) -> Vec<InputStamp> {
    collect_shared_verdict(request, None, listing, &[], deadline())
        .unwrap()
        .into_stamps()
}

#[test]
fn one_listing_serves_its_moment_and_a_new_one_sees_later_changes() {
    let fixture = Fixture::new("", "default", Some("test.sh"));
    let root = fixture.project.root.clone();
    let tools = [shell()];
    let request = fixture.request(&root, &tools);
    let moment = Listing::default();
    let start = opens();
    let first = stamps(&request, &moment);
    assert_eq!(opens(), start + 1);

    fs::write(root.join("test.sh"), "exit 1\n").unwrap();
    fs::write(root.join("package-lock.json"), "{}").unwrap();
    assert_eq!(
        stamps(&request, &moment),
        first,
        "the moment was read again"
    );
    assert_eq!(opens(), start + 1, "the moment's checkout was listed again");

    let later = collect_shared_verdict(&request, None, &Listing::default(), &[], deadline());
    let later = later.unwrap();
    assert_eq!(opens(), start + 2);
    let added = Path::new("package-lock.json");
    assert!(later.stamps().iter().any(|stamp| stamp.key().0 == added));
    let edited = |stamps: &[InputStamp]| {
        let script = Path::new("test.sh");
        stamps.iter().find(|stamp| stamp.key().0 == script).cloned()
    };
    assert_ne!(edited(later.stamps()), edited(&first));
}

#[test]
fn a_listing_that_maps_its_files_once_finds_what_a_fresh_mapping_finds() {
    let fixture = Fixture::new("sub", "default", Some("test.sh"));
    let root = fixture.project.root.clone();
    let tools = [shell()];
    let request = fixture.request(&root, &tools);
    let fresh = stamps(&request, &Listing::default());
    let mapped = Listing::of(&fixture.project.compiled);
    assert_eq!(stamps(&request, &mapped), fresh);
    assert_eq!(stamps(&request, &mapped), fresh, "the kept mapping differs");
}

#[test]
fn a_file_git_does_not_list_is_mapped_alone_and_the_rest_only_once() {
    let fixture = owned_tree("", "", "");
    let root = fixture.project.root.clone();
    let tools = [shell()];
    let request = fixture.request(&root, &tools);
    let ignored = Path::new("app/node_modules-copy/source.txt");
    let fresh = stamps(&request, &Listing::default());
    assert!(fresh.iter().any(|stamp| stamp.key().0 == ignored));

    let listing = Listing::of(&fixture.project.compiled);
    let mapped = || MAPPED.with(std::cell::Cell::get);
    assert_eq!(stamps(&request, &listing), fresh);
    let first = mapped();
    assert_eq!(stamps(&request, &listing), fresh);
    assert_eq!(mapped() - first, 1, "only the ignored file is mapped again");
}

#[test]
fn second_look_reuses_mapping_for_equal_list_and_remaps_when_file_added() {
    let fixture = Fixture::new("", "default", Some("*.txt"));
    let root = fixture.project.root.clone();
    let tools = [shell()];
    let request = fixture.request(&root, &tools);

    let first = Listing::of(&fixture.project.compiled);
    let first_stamps = stamps(&request, &first);
    assert!(first.mapped_paths() > 0, "first look must map the checkout");
    assert!(first.stamp_calls() > 0);

    let second = first.next();
    let second_stamps = stamps(&request, &second);
    assert_eq!(second_stamps, first_stamps);
    assert_eq!(
        second.mapped_paths(),
        0,
        "second look must reuse the first mapping when the file list is equal"
    );
    assert!(
        second.stamp_calls() > 0,
        "second look must still re-stat every file fresh"
    );

    fs::write(root.join("added.txt"), "added\n").unwrap();
    let third = second.next();
    let third_stamps = stamps(&request, &third);
    assert!(
        third.mapped_paths() > 0,
        "second look must remap once a file is added to the checkout"
    );
    assert!(
        third_stamps
            .iter()
            .any(|stamp| stamp.key().0 == Path::new("added.txt")),
        "added file must reach the remapped target"
    );
}

#[test]
fn concurrent_snapshots_stamp_each_shared_file_once_per_look() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut config = String::new();
    for i in 0..6 {
        config.push_str(&format!(
            "[target.t{i}]\nrunner = \"command\"\ncache-inputs = \"declared\"\n\
             command = [\"/bin/sh\", \"shared.sh\"]\nowns = [\"own_{i}.txt\"]\n\
             reads = [\"shared.sh\", \"common.txt\"]\n\n"
        ));
        fs::write(root.join(format!("own_{i}.txt")), format!("own {i}\n")).unwrap();
    }
    fs::write(root.join("fastgate.toml"), config).unwrap();
    fs::write(root.join("shared.sh"), "exit 0\n").unwrap();
    fs::write(root.join("common.txt"), "common\n").unwrap();
    fs::write(root.join("Cargo.lock"), "# lock\n").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "--", "."]);

    let loaded = load(&LoadOptions::files_only(Find::Upward(root.to_owned()))).unwrap();
    let tools = [shell()];
    let target_names: Vec<String> = (0..6).map(|i| format!("t{i}")).collect();
    fn make_req<'a>(
        loaded: &'a fastgate_workspace::config::Loaded,
        tools: &'a [String],
        name: &'a str,
    ) -> Request<'a> {
        Request {
            root: &loaded.root,
            cwd: &loaded.root,
            compiled: &loaded.compiled,
            targets: BTreeSet::from([name]),
            tools,
            configs: std::slice::from_ref(&loaded.file),
            search: OsStr::new(if cfg!(windows) { "" } else { "/usr/bin:/bin" }),
            project: &loaded.project,
            repo: None,
            around: Around::default(),
        }
    }

    let expected: Vec<Vec<InputStamp>> = target_names
        .iter()
        .map(|name| stamps(&make_req(&loaded, &tools, name), &Listing::default()))
        .collect();
    let unique_inputs: BTreeSet<_> = expected
        .iter()
        .flatten()
        .map(|stamp| (stamp.key().0.to_path_buf(), stamp.key().1))
        .collect();

    let run_parallel_look = |listing: &Listing<'_>| {
        let barrier = std::sync::Barrier::new(target_names.len());
        std::thread::scope(|scope| {
            let handles: Vec<_> = target_names
                .iter()
                .map(|name| {
                    let req = make_req(&loaded, &tools, name);
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        stamps(&req, listing)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        })
    };

    let first = Listing::of(&loaded.compiled);
    assert_eq!(run_parallel_look(&first), expected);
    assert_eq!(
        first.stamp_calls(),
        unique_inputs.len(),
        "each unique input must be stamped once across all concurrent snapshots"
    );

    let second = first.next();
    assert_eq!(run_parallel_look(&second), expected);
    assert_eq!(
        second.stamp_calls(),
        unique_inputs.len(),
        "the second look must stamp each unique input fresh once"
    );
}

#[test]
fn a_timed_out_target_does_not_fail_another_sharing_the_listing() {
    let fixture = Fixture::new("", "default", Some("test.sh"));
    let root = fastgate_base::path::canonical(&fixture.project.root).unwrap();
    let inputs: Vec<(PathBuf, InputKind)> = ["test.sh", "unit.sh", "Cargo.lock"]
        .into_iter()
        .map(|name| (root.join(name), InputKind::Content))
        .collect();
    let listing = Listing::of(&fixture.project.compiled);

    let expired = Instant::now() - Duration::from_secs(1);
    let err = snapshot(
        inputs.clone().into_iter(),
        (&root, &root),
        &listing,
        &[],
        expired,
    )
    .unwrap_err();
    assert!(err.0.contains("timed out"), "{err:?}");
    assert_eq!(
        listing.stamp_calls(),
        0,
        "a timed-out snapshot must not initialize claimed cells"
    );

    let ok = snapshot(
        inputs.into_iter(),
        (&root, &root),
        &listing,
        &[],
        deadline(),
    )
    .expect("a healthy target sharing the listing must still succeed");
    assert_eq!(ok.len(), 3);
    assert_eq!(listing.stamp_calls(), 3);
}

/// The text comparison keeps exactly the entries whose path starts with the folder.
#[test]
fn a_folder_holds_its_own_entries_and_none_of_a_neighbour_with_a_longer_name() {
    let listed = ["a", "a-b/x", "a/", "a/b/x", "a/bc", "ab/x", "b/a/x", "x"].map(str::to_owned);
    for folder in ["", "a", "a/b", "ab", "b", "x", "none"] {
        let folder = Path::new(folder);
        let kept: Vec<_> = crate::declared::listing::below(&listed, folder).collect();
        let meant: Vec<_> = listed
            .iter()
            .filter(|entry| Path::new(entry).starts_with(folder))
            .collect();
        assert_eq!(kept, meant, "{}", folder.display());
    }
}
