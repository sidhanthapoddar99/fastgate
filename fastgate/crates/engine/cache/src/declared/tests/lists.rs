//! Whoever asks what a check reads asks one list: the look at a computed check, and the change of a
//! file that every key holds.

use super::leads::{loaded, repo, selected};
use super::*;

/// The key of `check`, or of a `computed` one, whose tools write into `made/`.
fn key(repo: &tempfile::TempDir, check: &str, computed: bool) -> Arc<RunInputs> {
    let project = loaded(repo);
    let made = [project.root.join("made")];
    let mut request = request_for_project(&project, &project.root, &[]);
    request.targets = BTreeSet::from([check]);
    request.around.outputs = &made;
    request.around.own = !computed;
    let place = Arc::new(place(&request));
    let listing = match computed {
        true => Listing::look(place, deadline(), false),
        false => Listing::look_scoped(place, deadline(), request.project, [check], false),
    };
    let listing = listing.unwrap();
    let inputs = collect_shared_verdict(&request, &Derived::default(), &listing, deadline());
    let outputs = listing.outputs(&request).unwrap();
    let sources = (!computed).then(BTreeSet::new);
    let inputs = inputs.unwrap();
    let inputs = listing.project_inputs(inputs, &request, check, &outputs, sources.as_ref());
    inputs.unwrap()
}

/// How many keys of `checks` the edit `change` moves.
fn moved(
    repo: &tempfile::TempDir,
    computed: bool,
    checks: &[&str],
    change: impl FnOnce(),
) -> usize {
    let keys = || {
        let keys = checks.iter().map(|check| key(repo, check, computed));
        keys.collect::<Vec<_>>()
    };
    let before = keys();
    change();
    let after = keys();
    let pairs = before.iter().zip(&after);
    pairs.filter(|(was, now)| !same_key(was, now)).count()
}

/// An output of a tool that nothing names is no input, also where Git would add it. One that a check
/// reads or says that it writes counts, whether the check counts its boundary or, as a computed one,
/// the whole checkout.
#[test]
fn a_check_counts_the_output_that_it_names_and_none_beside_it() {
    for names in ["reads: [made/out.txt]", "reads: [], writes: [made/out.txt]"] {
        let own =
            format!("paths: ['own/**']\ncustom:\n  t: {{ type: test, run: ['true'], {names} }}\n");
        let repo = repo(&[("boundaries/own.yaml", &own)], &["own/a.txt"]);
        fs::create_dir(repo.path().join("made")).unwrap();
        let write = |file: &str, text: &str| {
            fs::write(repo.path().join("made").join(file), text).unwrap();
        };
        for computed in [true, false] {
            write("out.txt", "one");
            write("other.txt", "one");
            let moved = |file| moved(&repo, computed, &["own.t"], || write(file, "two"));
            assert_eq!(moved("other.txt"), 0, "{computed} {names}");
            assert_eq!(moved("out.txt"), 1, "{computed} {names}");
        }
    }
}

/// Every key holds the file that says what Git ignores. So a change of it selects every check, also
/// where a boundary owns it.
#[test]
fn a_file_of_every_key_selects_every_check_also_when_a_boundary_owns_it() {
    let config = [
        (
            "boundaries/main.yaml",
            "paths: ['*']\ncustom:\n  r: { type: test, run: ['true'], reads: [] }\n",
        ),
        (
            "boundaries/own.yaml",
            "paths: ['own/**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n",
        ),
    ];
    let files = [
        ".gitignore",
        "own/.gitignore",
        "far/.gitignore",
        "Cargo.lock",
    ];
    let all = ["main.r", "own.t"];
    for path in files {
        let repo = repo(&config, &["own/a.txt", "far/a.txt"]);
        for file in files {
            fs::write(repo.path().join(file), "# one\n").unwrap();
        }
        git(repo.path(), &["add", "--", "."]);
        assert_eq!(selected(&repo, path), all, "{path}");
        let edit = || fs::write(repo.path().join(path), "# two\n").unwrap();
        assert_eq!(moved(&repo, false, &all, edit), all.len(), "{path}");
    }
}
