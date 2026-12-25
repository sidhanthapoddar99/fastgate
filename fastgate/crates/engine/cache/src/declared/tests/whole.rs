//! The key of a target that declares no inputs, and what a run may not change under it.

mod installed;
#[cfg(unix)]
mod late_reads;
mod observation;
mod preparation;

use super::*;
use crate::globs::tests::globs;

/// A project in the `app` folder of its checkout, whose only target declares nothing.
pub(crate) struct Checkout {
    dir: tempfile::TempDir,
    made: Vec<Pattern>,
    /// Whether the look is for the target alone, as in a run of one target.
    alone: bool,
}

impl Checkout {
    pub(crate) fn new(config: &str) -> Self {
        let checkout = Self {
            dir: tempfile::tempdir().unwrap(),
            made: Vec::new(),
            alone: false,
        };
        let target = "[boundary.suite]\npaths=['**']\n[target.t]\nboundary='suite'\nrunner = \"command\"\ncommand = [\"tool\"]\n";
        checkout.write("app/fastgate.toml", &format!("{target}{config}"));
        checkout.write("app/src.txt", "one");
        checkout.write("beside.txt", "one");
        checkout.write(".gitignore", "/target/\n/app/dist/\n");
        git(checkout.dir.path(), &["init", "-q"]);
        git(checkout.dir.path(), &["add", "app/src.txt"]);
        checkout
    }

    pub(crate) fn write(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        match path.ends_with("fastgate.toml") {
            true => fastgate_workspace::config::migrate::write_test_project(path, text),
            false => fs::write(path, text),
        }
        .unwrap();
    }

    pub(crate) fn remove(&self, path: &str) {
        fs::remove_file(self.dir.path().join(path)).unwrap();
    }

    /// The inputs now, for a language that derived `folders`.
    pub(crate) fn inputs(&self, sees: Sees, folders: &[PathBuf]) -> Result<RunInputs, Unkeyable> {
        let root = self.dir.path().join("app");
        let project = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
        let mut request = request_for_project(&project, &project.root, &[]);
        request.around.own = self.alone;
        request.over = sees;
        request.around.made = &self.made;
        let derived = Derived {
            folders,
            ..Derived::default()
        };
        verdict(&request, &derived)
    }

    /// The parts of the key that the checkout gives.
    fn parts(&self) -> [(&'static str, [u8; 32]); 3] {
        let inputs = self.inputs(Sees::Everything, &[]).unwrap();
        inputs.whole().parts()
    }

    /// Why a hit whose two looks see `change` is no hit, when it is none.
    fn during(&self, change: impl FnOnce(&Self)) -> Option<String> {
        self.checked(change, None)
    }

    /// Why a fresh run that makes `change` stores no pass, when it stores none.
    fn published(&self, change: impl FnOnce(&Self)) -> Option<String> {
        self.checked(change, Some(&mut Outputs::default()))
    }

    fn checked(&self, change: impl FnOnce(&Self), outputs: Option<&mut Outputs>) -> Option<String> {
        let root = self.dir.path().join("app");
        let project = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
        let mut request = request_for_project(&project, &project.root, &[]);
        request.around.own = self.alone;
        request.over = Sees::Everything;
        request.around.made = &self.made;
        let collect = |listing: &Listing<'_>| {
            collect_shared_verdict(&request, &Derived::default(), listing, deadline()).unwrap()
        };
        let listing = look(&request).unwrap();
        let before = collect(&listing);
        change(self);
        let after = collect(&listing.next(deadline()).unwrap());
        let checked = before.verify_verdict_unchanged(&after, outputs);
        checked.err().map(|why| why.0)
    }
}

#[test]
fn every_file_git_tracks_or_would_add_is_an_input_also_beside_the_project() {
    let checkout = Checkout::new("");
    let first = checkout.parts();
    assert_eq!(checkout.parts(), first);
    for path in ["app/src.txt", "beside.txt"] {
        checkout.write(path, "two");
        assert_ne!(checkout.parts(), first, "{path}");
        checkout.write(path, "one");
        assert_eq!(checkout.parts(), first, "{path}");
    }
    checkout.write("new.txt", "");
    assert_ne!(checkout.parts(), first);
    checkout.remove("new.txt");
    checkout.write("target/.rustc_info.json", "{}");
    checkout.write("target/debug/app.d", "Cargo's own");
    assert_eq!(checkout.parts(), first);
}

/// A declared read counts wherever Git hides it, for every runner.
#[test]
fn a_read_and_the_folder_behind_a_link_count_also_when_git_ignores_them() {
    let checkout = Checkout::new("reads = [\"data/in.txt\"]\n");
    checkout.write(".git/info/exclude", "data/\nfar/\n");
    let app = fastgate_base::path::canonical(checkout.dir.path().join("app")).unwrap();
    let parts = || {
        let inputs = checkout.inputs(Sees::Folders, &[app.join("src")]);
        inputs.unwrap().whole().parts()
    };
    fs::create_dir(app.join("src")).unwrap();
    checkout.write("app/data/in.txt", "one");
    checkout.write("app/data/other.txt", "one");
    checkout.write("far/away/x.txt", "one");
    let first = parts();
    checkout.write("app/data/other.txt", "two");
    assert_eq!(parts(), first, "nobody says that it is read");
    checkout.write("app/data/in.txt", "two");
    let read = parts();
    assert_ne!(read, first);
    checkout.write("far/away/x.txt", "two");
    assert_eq!(parts(), read, "nothing leads there");
    fastgate_base::fs::link::symlink("../far/away".as_ref(), &app.join("link")).unwrap();
    let linked = parts();
    checkout.write("far/away/x.txt", "three");
    assert_ne!(parts(), linked);
}

/// A link to a folder counts by its text even where the walk takes it for a cache, so one that
/// leads elsewhere changes the key though neither folder changed.
#[test]
fn a_link_named_like_a_cache_counts_by_its_text() {
    let checkout = Checkout::new("");
    checkout.write(".git/info/exclude", "gen/\n");
    let app = fastgate_base::path::canonical(checkout.dir.path().join("app")).unwrap();
    let parts = || {
        let inputs = checkout.inputs(Sees::Folders, &[app.join("src")]);
        inputs.unwrap().whole().parts()
    };
    checkout.write("app/src/gen/kept.txt", "one");
    checkout.write("app/one/x.txt", "one");
    checkout.write("app/two/x.txt", "one");
    let link = app.join("src/gen/.cache");
    fastgate_base::fs::link::symlink("../../one".as_ref(), &link).unwrap();
    let first = parts();
    assert_eq!(parts(), first);
    fs::remove_file(&link).unwrap();
    fastgate_base::fs::link::symlink("../../two".as_ref(), &link).unwrap();
    assert_ne!(parts(), first);
}

/// The 2,000 loose ignored files count by content, which a link to a folder beside them does
/// not change: an edit of the same size with its time put back changes the key.
#[test]
fn a_link_to_a_folder_does_not_push_loose_files_past_the_bound_they_count_by_content_under() {
    let checkout = Checkout::new("");
    checkout.write(".git/info/exclude", "*.dat\ngen/\n");
    let app = fastgate_base::path::canonical(checkout.dir.path().join("app")).unwrap();
    let parts = || {
        let inputs = checkout.inputs(Sees::Folders, &[app.join("src")]);
        inputs.unwrap().whole().parts()
    };
    checkout.write("app/src/main.txt", "one");
    for at in 0..2_000 {
        checkout.write(&format!("app/src/f{at}.dat"), "one");
    }
    checkout.write("app/one/x.txt", "one");
    fs::create_dir_all(app.join("src/gen")).unwrap();
    fastgate_base::fs::link::symlink("../../one".as_ref(), &app.join("src/gen/.cache")).unwrap();
    let first = parts();
    let edited = app.join("src/f0.dat");
    let written = fs::metadata(&edited).unwrap().modified().unwrap();
    fs::write(&edited, "two").unwrap();
    let file = fs::File::options().write(true).open(&edited).unwrap();
    file.set_modified(written).unwrap();
    assert_ne!(parts(), first);
}

#[test]
fn an_ignore_rule_takes_a_file_out_until_the_target_reads_it() {
    let rule = "[[rule]]\npaths = [\"docs/**\"]\nignore = true\n";
    let checkout = Checkout::new(rule);
    checkout.write("app/docs/a.md", "one");
    let first = checkout.parts();
    checkout.write("app/docs/a.md", "two");
    assert_eq!(checkout.parts(), first);
    // A rule names paths of the project's own folder.
    checkout.write("docs/a.md", "one");
    assert_ne!(checkout.parts(), first);

    let reads = Checkout::new(&format!("reads = [\"docs/a.md\"]\n{rule}"));
    reads.write("app/docs/a.md", "one");
    reads.write("app/docs/b.md", "one");
    let first = reads.parts();
    reads.write("app/docs/b.md", "two");
    assert_eq!(reads.parts(), first);
    reads.write("app/docs/a.md", "two");
    assert_ne!(reads.parts(), first);
}

#[test]
fn fastignore_skips_tracked_and_untracked_files_within_the_project() {
    let checkout = Checkout::new("");
    commit_rules(
        checkout.dir.path(),
        "app/.fastignore",
        "notes.txt\ndist/\nsrc.txt\n",
    );
    let first = checkout.parts();
    checkout.write("app/notes.txt", "one");
    checkout.write("app/dist/app.js", "one");
    checkout.write("app/src.txt", "two");
    assert_eq!(checkout.parts(), first);
    checkout.write("notes.txt", "one");
    assert_ne!(checkout.parts(), first);
}

#[test]
fn an_explicit_read_overrides_fastignore_for_a_whole_checkout() {
    let checkout = Checkout::new("reads = ['dist/app.js']\n");
    commit_rules(checkout.dir.path(), "app/.fastignore", "dist/\n");
    checkout.write("app/dist/app.js", "one");
    let first = checkout.parts();
    checkout.write("app/dist/other.js", "one");
    assert_eq!(checkout.parts(), first);
    checkout.write("app/dist/app.js", "two");
    assert_ne!(checkout.parts(), first);
}

/// The line says that no check reads the folder. A read of everything does not name it, and one
/// that starts inside it does.
#[test]
fn a_read_of_everything_leaves_out_what_fastignore_names() {
    for (reads, counts) in [("**", false), ("logs/**", true)] {
        let checkout = Checkout::new(&format!("reads = ['{reads}']\n"));
        checkout.write(".git/info/exclude", "/app/logs/\n/app/data/\n");
        commit_rules(checkout.dir.path(), "app/.fastignore", "/logs/\n");
        checkout.write("app/logs/run.log", "one");
        let first = checkout.parts();
        checkout.write("app/logs/run.log", "two");
        assert_eq!(checkout.parts() != first, counts, "{reads}: a change");
        let first = checkout.parts();
        checkout.write("app/logs/new.log", "one");
        assert_eq!(checkout.parts() != first, counts, "{reads}: a new file");
        let during = checkout.during(|now| now.write("app/logs/run.log", "three"));
        assert_eq!(during.is_some(), counts, "{reads}: {during:?}");
        let during = checkout.published(|now| now.write("app/logs/more.log", "one"));
        assert_eq!(during.is_some(), counts, "{reads}: {during:?}");
        let first = checkout.parts();
        checkout.write("app/data/x.json", "one");
        assert_ne!(checkout.parts(), first, "{reads}: no line names it");
    }
}

/// Git shows each edit to such a file, so a read of everything goes on counting it.
#[test]
fn a_read_of_everything_counts_a_listed_file_that_fastignore_names() {
    let checkout = Checkout::new("reads = ['**']\n");
    checkout.write("app/docs/page.md", "one");
    git(checkout.dir.path(), &["add", "app/docs/page.md"]);
    commit_rules(checkout.dir.path(), "app/.fastignore", "/docs/\n");
    let first = checkout.parts();
    checkout.write("app/docs/page.md", "two");
    assert_ne!(checkout.parts(), first);
}

#[test]
fn a_change_during_the_run_names_its_file_also_when_it_was_undone() {
    let checkout = Checkout::new("");
    checkout.write("app/dist/app.js", "one");
    assert_eq!(checkout.during(|_| {}), None);
    let says = |change: &dyn Fn(&Checkout), part: &str| {
        let why = checkout.during(change).unwrap_or_default();
        assert!(why.contains(part), "{part}: {why}");
    };
    says(
        &|now| now.write("app/src.txt", "two"),
        "`app/src.txt` changed",
    );
    let undone = |now: &Checkout| {
        now.write("beside.txt", "two");
        now.write("beside.txt", "one");
    };
    says(&undone, "`beside.txt` was written during the command");
    says(&|now| now.write("new.txt", ""), "`new.txt` appeared");
    says(&|now| now.remove("new.txt"), "`new.txt` changed");
    says(
        &|now| now.write("app/dist/app.js", "two"),
        "`app/dist/app.js` changed",
    );
    says(
        &|now| now.write("app/dist/app.js", "three"),
        "add `/dist/app.js` to `.fastignore`",
    );
    says(
        &|now| now.write("app/dist/app.js", "three"),
        "`app/dist/app.js` was written during the command",
    );
    // A branch that came and went leaves no other trace than this.
    let away = |now: &Checkout| {
        let commit = ["-c", "user.name=a", "-c", "user.email=a@b.c", "commit"];
        git(now.dir.path(), &[&commit[..], &["-qm", "x"]].concat());
    };
    says(&away, "Git's HEAD moved");
    assert_eq!(checkout.during(|_| {}), None);
}

#[test]
fn a_listed_file_that_a_step_writes_again_counts_by_its_content() {
    let mut checkout = Checkout::new("");
    checkout.write("app/made.txt", "one");
    let same = |now: &Checkout| now.write("app/made.txt", "one");
    assert!(checkout.during(same).is_some());
    checkout.made = globs(&["made.txt"]);
    assert_eq!(checkout.during(same), None);
    let why = checkout.during(|now| now.write("app/made.txt", "two"));
    assert!(why.unwrap_or_default().contains("`app/made.txt`"));
}

#[test]
fn a_runner_that_names_its_folders_sees_no_other_ignored_file() {
    let checkout = Checkout::new("");
    checkout.write(".git/info/exclude", "/dist/\n*.gen\n");
    let parts = |sees| {
        let app = fastgate_base::path::canonical(checkout.dir.path().join("app")).unwrap();
        let inputs = checkout.inputs(sees, &[app]).unwrap();
        inputs.whole().parts()
    };
    let (every, own) = (parts(Sees::Everything), parts(Sees::Folders));
    checkout.write("dist/app.js", "one");
    assert_ne!(parts(Sees::Everything), every);
    assert_eq!(parts(Sees::Folders), own);
    checkout.write("app/dist/app.js", "one");
    let built = parts(Sees::Folders);
    assert_ne!(built, own);
    checkout.write("beside.gen", "one");
    assert_eq!(parts(Sees::Folders), built);
    checkout.write("app/src.gen", "one");
    assert_ne!(parts(Sees::Folders), built);
}

#[test]
fn a_repository_inside_the_checkout_gives_no_key_until_it_is_excluded() {
    let checkout = Checkout::new("");
    checkout.write("inner/file", "one");
    git(&checkout.dir.path().join("inner"), &["init", "-q"]);
    let root = checkout.dir.path().join("app");
    let project = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let request = request_for_project(&project, &project.root, &[]);
    let whole = || {
        let listing = look(&request)?;
        let mut inputs =
            collect_shared_verdict(&request, &Derived::default(), &listing, deadline())?;
        inputs.scope_to_checkout(&request, &listing, &listing.outputs(&request)?)
    };
    let why = whole().err().unwrap().0;
    assert!(why.starts_with("`inner` is a Git repository"), "{why}");
    keyed(&request, &Derived::default()).expect("it lies beside the boundary");
    checkout.write(".gitignore", "/inner/\n");
    whole().unwrap();
}

#[test]
fn a_new_ignored_output_during_lookup_cannot_confirm_a_hit() {
    let checkout = Checkout::new("");
    let changed = checkout.during(|now| now.write("app/dist/generated.txt", "other process"));
    assert!(changed.is_some(), "no command ran to produce this file");
}

/// Equal ends prove nothing of their own: an outside edit and its undo look the same. Only the
/// target's committed word that it writes the file lets the bytes at the end answer for it, and
/// only after a fresh run, never for a hit.
#[test]
fn a_file_written_again_with_its_bytes_counts_unless_the_target_says_it_writes_it() {
    let undeclared = Checkout::new("");
    let declared = Checkout::new("rewrites = [\"src.txt\", \"dist/app.js\"]\n");
    for (path, said) in [
        ("app/src.txt", "holds what it held before"),
        ("app/dist/app.js", "holds what it held before"),
    ] {
        for checkout in [&undeclared, &declared] {
            checkout.write(path, "one");
        }
        let same = |now: &Checkout| now.write(path, "one");
        for why in [
            undeclared.during(same),
            undeclared.published(same),
            declared.during(same),
        ] {
            let why = why.unwrap_or_default();
            assert!(why.contains(path) && why.contains(said), "{path}: {why}");
        }
        assert_eq!(declared.published(same), None, "{path}");
        let why = declared.published(|now| now.write(path, "two"));
        assert!(
            why.unwrap_or_default()
                .contains(&format!("`{path}` changed")),
            "{path}"
        );
    }
}

#[test]
fn explicit_reads_survive_fastignore_on_files_git_would_add() {
    let checkout = Checkout::new("reads = ['out/source.txt']\n");
    commit_rules(checkout.dir.path(), "app/.fastignore", "/out/\n");
    checkout.write("app/out/source.txt", "A");
    let first = checkout.parts();
    checkout.write("app/out/transient.txt", "A");
    assert_eq!(checkout.parts(), first);
    checkout.write("app/out/source.txt", "B");
    assert_ne!(checkout.parts(), first);
}
