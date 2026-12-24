use super::*;

/// One Go cache that checkouts share.
struct Fixture(tempfile::TempDir);

/// What `start` of a run is for an entry written now.
fn before() -> SystemTime {
    SystemTime::now() - Duration::from_secs(60)
}

fn id(name: &str) -> String {
    fastgate_base::hex::encode(<sha2::Sha256 as sha2::Digest>::digest(name))
}

/// The list of one run, which no other run leaves.
fn list(run: &str) -> String {
    format!("# test log\ngetenv {run}\nopen data.txt\n")
}

/// Go saved at the second 30 of a minute.
const SAVED: u64 = 1_700_000_010 * 1_000_000_000;
const THEN: [Saving; 1] = [(SAVED % MINUTE - 5, SAVED % MINUTE + 5)];

impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("a folder"))
    }

    /// The lists of a checkout at the start of its run.
    fn of(&self, checkout: &str) -> Lists {
        let folder = self.0.path().join("fastgate").join(checkout);
        fs::create_dir_all(&folder).expect("a folder");
        Lists::take(self.0.path(), &folder)
    }

    fn write(&self, id: &str, kind: char, bytes: &[u8]) {
        let path = self.of("any").at(id, kind);
        fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        fs::write(path, bytes).expect("a file of Go's cache");
    }

    /// Go saves `data` for `program` at `time`.
    fn save_at(&self, program: &str, data: &str, time: u64) -> Vec<u8> {
        let (asked, answer) = (id(program), id(data));
        let entry = format!("v1 {asked} {answer} {:20} {time:20}\n", data.len());
        assert_eq!(entry.len(), ENTRY);
        self.write(&answer, 'd', data.as_bytes());
        self.write(&asked, 'a', entry.as_bytes());
        entry.into_bytes()
    }

    fn save(&self, program: &str, data: &str) -> Vec<u8> {
        self.save_at(program, data, SAVED)
    }

    fn now(&self, program: &str) -> Vec<u8> {
        fs::read(self.of("any").at(&id(program), 'a')).expect("an entry")
    }

    /// A whole run in `checkout` that answers every package from Go's cache. Gives how many
    /// entries it put back.
    fn rest(&self, checkout: &str) -> usize {
        let lists = self.of(checkout);
        let back = lists.put_back();
        lists.keep(SystemTime::now(), &[]);
        back
    }
}

#[test]
fn each_checkout_gets_the_lists_of_its_own_runs_back() {
    let go = Fixture::new();
    let mine = go.save("a.test", &list("main"));
    let object = go.save("c.o", "an object");
    go.of("main").keep(before(), &THEN);
    assert_eq!(go.rest("main"), 0, "nothing was replaced");

    let theirs = go.save("a.test", &list("two"));
    go.of("two").keep(before(), &THEN);
    for _ in 0..2 {
        assert_eq!((go.rest("main"), go.now("a.test")), (1, mine.clone()));
        assert_eq!((go.rest("two"), go.now("a.test")), (1, theirs.clone()));
    }
    assert_eq!(go.now("c.o"), object);
}

/// Another worktree saves while this one runs, which Go's own times tell apart.
#[test]
fn only_what_go_saved_for_a_package_of_this_run_is_kept() {
    let go = Fixture::new();
    let mine = go.save("a.test", &list("main"));
    go.of("main").keep(before(), &THEN);
    go.save_at("a.test", &list("two"), SAVED + 1_000_000);
    go.save_at("b.test", &list("two"), SAVED - 1_000_000);
    let lists = go.of("main");
    lists.keep(before(), &THEN);
    assert_eq!((go.rest("main"), go.now("a.test")), (1, mine));
    // A run that began after an entry was written did not write it.
    let lists = go.of("later");
    lists.keep(SystemTime::now() + Duration::from_secs(60), &THEN);
    assert!(go.of("later").entries.is_empty());

    // From the last second of a minute into the next one.
    let turn = [(MINUTE - 10, 10)];
    for (at, within) in [
        (5, true),
        (MINUTE - 5, true),
        (20, false),
        (MINUTE - 20, false),
    ] {
        let bytes = go.save_at("a.test", &list("turn"), SAVED - SAVED % MINUTE + at);
        let entry = Entry::of(&bytes).expect("an entry");
        assert_eq!(entry.within(&turn), within, "{at}");
    }
}

/// A run that was killed may have left newer lists of its own.
#[test]
fn a_run_that_did_not_end_leaves_nothing_to_put_back() {
    let go = Fixture::new();
    go.save("a.test", &list("old"));
    go.of("main").keep(before(), &THEN);
    drop(go.of("main"));
    let newer = go.save("a.test", &list("new"));
    assert_eq!((go.rest("main"), go.now("a.test")), (0, newer));
}

#[test]
fn nothing_is_written_over_what_go_removed_or_wrote_in_another_form() {
    let go = Fixture::new();
    let (mine, theirs) = (list("main"), list("two"));
    let entry = go.save("a.test", &mine);
    go.of("main").keep(before(), &THEN);
    let other = String::from_utf8(go.save("a.test", &theirs)).expect("text");
    for changed in [
        other.replacen("v1", "v2", 1),
        format!("{other}more"),
        other[..100].to_owned(),
        other.replacen(&id("a.test"), &id("b.test"), 1),
        other.replace(' ', "0"),
        other.replace("      ", "     0"),
        format!("{} {:<20} {SAVED:20}\n", &other[..132], theirs.len()),
        String::new(),
    ] {
        go.write(&id("a.test"), 'a', changed.as_bytes());
        assert_eq!(go.rest("main"), 0, "{changed}");
        assert_eq!(go.now("a.test"), changed.as_bytes());
    }
    // An answer that is a result and no list stays, and so does one whose data is not whole.
    let result = go.save("a.test", "ok  \tm\t0.1s\n");
    assert_eq!((go.rest("main"), go.now("a.test")), (0, result));
    let cut = go.save("a.test", &theirs);
    go.write(&id(&theirs), 'd', &theirs.as_bytes()[..theirs.len() - 3]);
    assert_eq!((go.rest("main"), go.now("a.test")), (0, cut));

    // Its own list is gone, or the whole entry.
    let other = go.save("a.test", &theirs);
    fs::remove_file(go.of("any").at(&id(&mine), 'd')).expect("removed");
    assert_eq!((go.rest("main"), go.now("a.test")), (0, other.clone()));
    go.write(&id(&mine), 'd', mine.as_bytes());
    assert_eq!((go.rest("main"), go.now("a.test")), (1, entry));
    let path = go.of("any").at(&id("a.test"), 'a');
    fs::remove_file(&path).expect("removed");
    assert_eq!(go.rest("main"), 0);
    assert!(!path.exists());
    fs::write(&path, &other).expect("Go saves again");
    assert_eq!(go.rest("main"), 0, "what Go removed was forgotten");
}

#[test]
fn so_many_are_kept_and_those_of_a_checkout_without_runs_go() {
    let go = Fixture::new();
    for n in 0..MOST + 5 {
        go.save(&format!("{n}.test"), &list("main"));
    }
    go.of("main").keep(before(), &THEN);
    let lists = go.of("main");
    assert_eq!(lists.entries.len(), MOST);
    lists.keep(SystemTime::now(), &[]);

    go.save("a.test", &list("two"));
    go.of("two").keep(before(), &THEN);
    let file = |name: &str| go.0.path().join("fastgate").join(name).join(FILE);
    let two = fs::File::options()
        .write(true)
        .open(file("two"))
        .expect("kept");
    two.set_modified(SystemTime::now() - OLD - Duration::from_secs(1))
        .expect("old");
    go.rest("main");
    assert!(!file("two").exists() && file("main").exists());
}
