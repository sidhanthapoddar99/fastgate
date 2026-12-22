//! The snapshots of one moment share one listing: the checkout is listed once and each input
//! stamped once for all of them. A snapshot that must see what changed after that moment takes a
//! new listing, and it sees an added file and an edited one.

use super::*;
use crate::inventory::tests::MAPPED;

fn inputs(request: &Request<'_>, listing: &Listing<'_>) -> RunInputs {
    collect_shared_verdict(request, &Derived::default(), listing, deadline()).unwrap()
}

/// The stamps of the key over declared files alone, whose list only the older tests here map.
fn stamps(request: &Request<'_>, listing: &Listing<'_>) -> Vec<InputStamp> {
    declared_alone(request, &Derived::default(), listing).unwrap()
}

#[test]
fn one_listing_serves_its_moment_and_a_new_one_sees_later_changes() {
    let fixture = Fixture::new("", "default", Some("test.sh"));
    let root = fixture.project.root.clone();
    let tools = [shell()];
    let request = fixture.request(&root, &tools);
    let moment = look(&request).unwrap();
    let first = inputs(&request, &moment);

    fs::write(root.join("test.sh"), "exit 1\n").unwrap();
    let again = inputs(&request, &moment);
    assert!(same_key(&again, &first), "the moment was read again");
    let edited = moment.next(deadline()).unwrap();
    let after_the_edit = inputs(&request, &edited);
    assert!(!same_key(&after_the_edit, &first));

    let added = root.join("package-lock.json");
    fs::write(&added, "{}").unwrap();
    assert!(!inputs(&request, &edited).lists(&added));
    let later = inputs(&request, &edited.next(deadline()).unwrap());
    assert!(later.lists(&added));
    assert!(!same_key(&later, &after_the_edit));
}

/// The look that found what moved is the next moment's look, so the files that did not move are
/// not read again, even with no index on disk.
#[test]
fn a_moved_listing_reads_only_the_files_that_moved() {
    let fixture = Fixture::new("", "default", Some("test.sh"));
    let root = fixture.project.root.clone();
    let tools = [shell()];
    let request = fixture.request(&root, &tools);
    crate::files::tests::later();
    let first = look(&request).unwrap();
    fs::write(root.join("test.sh"), "exit 1\n# edited\n").unwrap();
    INDEXES.with(|folder| {
        for entry in fs::read_dir(folder.path()).unwrap() {
            let path = entry.unwrap().path();
            fs::remove_file(&path)
                .or_else(|_| fs::remove_dir_all(&path))
                .unwrap();
        }
    });
    let next = first.next(deadline()).unwrap();
    assert_eq!(next.moved().as_slice(), [PathBuf::from("test.sh")]);
    assert_eq!(next.files().hashed(), 1);
}

#[test]
fn a_listing_that_maps_its_files_once_finds_what_a_fresh_mapping_finds() {
    let fixture = Fixture::new("sub", "default", Some("test.sh"));
    let root = fixture.project.root.clone();
    let tools = [shell()];
    let request = fixture.request(&root, &tools);
    let fresh = stamps(&request, &look(&request).unwrap());
    let mapped = look(&request).unwrap();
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
    let fresh = stamps(&request, &look(&request).unwrap());
    assert!(fresh.iter().any(|stamp| stamp.key().0 == ignored));

    let listing = look(&request).unwrap();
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

    let first = look(&request).unwrap();
    let first_stamps = stamps(&request, &first);
    assert!(first.mapped_paths() > 0, "first look must map the checkout");
    assert!(first.stamps.calls() > 0);

    let second = first.next(deadline()).unwrap();
    let second_stamps = stamps(&request, &second);
    assert_eq!(second_stamps, first_stamps);
    assert_eq!(
        second.mapped_paths(),
        0,
        "second look must reuse the first mapping when the file list is equal"
    );
    assert!(
        second.stamps.calls() > 0,
        "second look must still re-stat every file beside the list"
    );

    fs::write(root.join("added.txt"), "added\n").unwrap();
    let third = second.next(deadline()).unwrap();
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
            "[boundary.lane{i}]\npaths=['own_{i}.txt']\n[target.t{i}]\nboundary='lane{i}'\nrunner = \"command\"\ncache-inputs = \"declared\"\n\
             command = [\"/bin/sh\", \"shared.sh\"]\n\
             reads = [\"shared.sh\", \"common.txt\"]\n\n"
        ));
        fs::write(root.join(format!("own_{i}.txt")), format!("own {i}\n")).unwrap();
    }
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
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
            around: Around::default(),
            over: Sees::Everything,
        }
    }

    let expected: Vec<Vec<InputStamp>> = target_names
        .iter()
        .map(|name| {
            let request = make_req(&loaded, &tools, name);
            inputs(&request, &look(&request).unwrap()).into_stamps()
        })
        .collect();
    let first = look(&make_req(&loaded, &tools, "t0")).unwrap();
    let unique_inputs: BTreeSet<_> = expected
        .iter()
        .flatten()
        .map(|stamp| (stamp.key().0.to_path_buf(), stamp.key().1))
        // The index answers for a listed file.
        .filter(|(path, kind)| *kind == InputKind::Executable || first.files().file(path).is_none())
        .collect();

    assert!(!unique_inputs.is_empty());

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
                        inputs(&req, listing).into_stamps()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        })
    };

    assert_eq!(run_parallel_look(&first), expected);
    assert_eq!(
        first.stamps.calls(),
        unique_inputs.len(),
        "each unique input must be stamped once across all concurrent snapshots"
    );

    let second = first.next(deadline()).unwrap();
    assert_eq!(run_parallel_look(&second), expected);
    assert_eq!(
        second.stamps.calls(),
        unique_inputs.len(),
        "the second look must stamp each unique input fresh once"
    );
}

#[test]
fn a_timed_out_target_does_not_fail_another_sharing_the_listing() {
    let fixture = Fixture::new("", "default", Some("test.sh"));
    let root = fastgate_base::path::canonical(&fixture.project.root).unwrap();
    // Files that the index does not hold, as an absent optional config.
    let inputs: Vec<(PathBuf, InputKind)> = ["one", "two", "three"]
        .into_iter()
        .map(|name| (root.join(name), InputKind::Content))
        .collect();
    let listing = look(&fixture.request(&root, &[])).unwrap();

    let expired = Instant::now() - Duration::from_secs(1);
    let err = stamps::snapshot(inputs.clone().into_iter(), &root, &listing, expired).unwrap_err();
    assert!(err.0.contains("timed out"), "{err:?}");
    assert_eq!(
        listing.stamps.calls(),
        0,
        "a timed-out snapshot must not initialize claimed cells"
    );

    let ok = stamps::snapshot(inputs.into_iter(), &root, &listing, deadline())
        .expect("a healthy target sharing the listing must still succeed");
    assert_eq!(ok.len(), 3);
    assert_eq!(listing.stamps.calls(), 3);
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
