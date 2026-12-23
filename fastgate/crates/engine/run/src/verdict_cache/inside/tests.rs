use super::*;
use fastgate_store::Home;
use std::sync::Arc;

pub(super) const ANSWERS: &str = "verdict_cache::inside::tests::says_what_is_inside";

/// No test of its own: a look of a test starts this one test for its answer.
#[test]
fn says_what_is_inside() {
    let mut words = std::env::args().skip_while(|word| word != ANSWERS).skip(1);
    if let Some(key) = words.next() {
        assert_eq!(say(&key), ExitCode::SUCCESS);
    }
}

const SECRET: &str = "made-up-pa55word";

struct Place {
    dir: tempfile::TempDir,
    answers: Answers,
    launch: Launch,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let keys = Home::fixture(dir.path().join("home")).case_keys().unwrap();
        let env = Env::from([
            ("PATH".to_owned(), crate::verdict_cache::test_path::host()),
            ("GONE".to_owned(), "1".to_owned()),
        ]);
        let effective = env.iter().map(|(k, v)| (k.into(), v.into())).collect();
        Self {
            answers: Answers::new(keys),
            launch: Launch { effective, env },
            dir,
        }
    }

    /// What a `wrap` changes that is a shell with `script`, whose arguments are the program.
    fn sh(&self, script: &str) -> Result<Arc<Inside>, String> {
        let wrap = ["sh", "-c", script, "sh"].map(str::to_owned);
        let under = Under {
            wrap: &wrap,
            cwd: self.dir.path(),
            launch: &self.launch,
            steady: &|name| name == "KNOWN",
        };
        self.answers.inside(&under)
    }

    /// The reason that nobody can tell, with the rest of its message.
    fn refused(&self, script: &str) -> String {
        let why = self.sh(script).err().expect("no answer");
        let rest = self.answers.said_instead(&why).expect("a message");
        format!("{why}{rest}")
    }

    fn digest(&self, inside: &Inside) -> Option<String> {
        inside.digest(self.answers.keys(), self.dir.path())
    }

    /// How often a script that adds a line to the file `starts` ran.
    fn starts(&self) -> usize {
        let starts = std::fs::read_to_string(self.dir.path().join("starts"));
        starts.unwrap_or_default().lines().count()
    }
}

#[test]
fn what_a_wrap_sets_and_takes_away_reaches_the_programs_and_the_key() {
    let place = Place::new();
    let same = place.sh("\"$@\"").unwrap();
    assert!(same.changed.is_empty(), "{:?}", same.changed.keys());
    assert_eq!(place.digest(&same), None);
    let script = |value: &str| format!("unset GONE; KNOWN={value} \"$@\"");
    let one = place.sh(&script("one")).unwrap();
    let inner = one.launch(place.launch.clone());
    assert_eq!(inner.env.get("KNOWN").map(String::as_str), Some("one"));
    assert!(!inner.env.contains_key("GONE"));
    assert_eq!(inner.env.get("PATH"), place.launch.env.get("PATH"));
    let names: Vec<_> = inner.effective.iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["PATH", "KNOWN"]);
    let two = place.sh(&script("two")).unwrap();
    assert_ne!(place.digest(&one), place.digest(&two));
    assert!(place.digest(&one).is_some());
}

/// The path of the checkout in a value counts alike in every worktree.
#[test]
fn a_path_of_the_checkout_counts_alike_in_every_worktree() {
    let (one, two) = (Place::new(), Place::new());
    let of = |place: &Place| {
        let inside = place.sh("KNOWN=\"$PWD/bin\" \"$@\"").unwrap();
        let root = fastgate_base::path::canonical(place.dir.path()).unwrap();
        inside.digest(one.answers.keys(), &root)
    };
    assert!(of(&one).is_some());
    assert_eq!(of(&one), of(&two));
}

/// A value that is another one at each start counts by its name. The second start that tells it is
/// made once, and a later phase starts the `wrap` once.
#[test]
fn a_value_that_moves_at_each_start_counts_by_its_name() {
    let mut place = Place::new();
    let script = "echo >> starts; MOVES=$(wc -l < starts) STAYS=1 \"$@\"";
    let first = place.sh(script).unwrap();
    assert_eq!(first.moved.iter().collect::<Vec<_>>(), ["MOVES"]);
    assert_eq!(place.starts(), 2);
    place.sh(script).unwrap();
    assert_eq!(place.starts(), 2, "one look asks once");
    place.answers.next_phase();
    let later = place.sh(script).unwrap();
    assert_eq!(place.starts(), 3);
    assert_ne!(first.changed.get("MOVES"), later.changed.get("MOVES"));
    assert_eq!(place.digest(&first), place.digest(&later));
    let other = place.sh(&script.replace("STAYS=1", "STAYS=2")).unwrap();
    assert_ne!(place.digest(&first), place.digest(&other));
    assert_eq!(place.starts(), 5);
    // Nobody has to tell for a name whose value is known to stay.
    place.sh("echo >> starts; KNOWN=1 \"$@\"").unwrap();
    assert_eq!(place.starts(), 6);
}

#[test]
fn a_wrap_that_leads_to_another_folder_gives_no_key() {
    let place = Place::new();
    std::fs::create_dir(place.dir.path().join("sub")).unwrap();
    let told = place.refused("cd sub && \"$@\"");
    assert!(told.contains("in another folder"), "{told}");
    assert!(told.contains("`cwd`"), "{told}");
}

/// Its own view of the mounts can put other files at every path.
#[test]
fn a_wrap_that_leads_to_other_files_gives_no_key() {
    // Which of them a user may start depends on the system.
    let wraps = ["unshare -rm", "bwrap --dev-bind / /"];
    let starts = |wrap: &&str| {
        let mut own = std::process::Command::new("sh");
        let out = own.args(["-c", &format!("{wrap} true")]).output();
        out.is_ok_and(|out| out.status.success())
    };
    let Some(wrap) = wraps.iter().find(|wrap| starts(wrap)) else {
        return eprintln!("skipped: this machine lets nobody make a view of the mounts");
    };
    let told = Place::new().refused(&format!("{wrap} \"$@\""));
    assert!(told.contains("leads to other files"), "{told}");
}

/// What a `wrap` prints itself does no harm, and what it keeps of the answer shows nothing.
#[test]
fn a_wrap_that_writes_what_passes_through_it_keeps_no_value() {
    let place = Place::new();
    let script = format!("echo hello; KNOWN={SECRET} \"$@\" | tee kept; echo bye");
    let inside = place.sh(&script).unwrap();
    let value = inside.changed["KNOWN"].as_deref();
    assert_eq!(value, Some(SECRET));
    let kept = std::fs::read_to_string(place.dir.path().join("kept")).unwrap();
    assert!(kept.contains(MARK) && !kept.contains("KNOWN"), "{kept}");
}

/// Nobody knows which words of a `wrap` that fails are a value that it sets, so none is told.
#[test]
fn a_wrap_that_fails_is_named_without_its_words() {
    let place = Place::new();
    let told = place.refused(&format!("echo 'no trust for {SECRET}' >&2; exit 1"));
    assert!(
        told.starts_with("the `wrap` that starts `sh` did not start"),
        "{told}"
    );
    assert!(told.contains("by hand to see what is wrong"), "{told}");
    assert!(
        !told.contains("trust") && !told.contains("exit 1"),
        "{told}"
    );
    let garbled = format!("echo '{MARK}{SECRET}'");
    assert!(!place.refused(&garbled).contains(SECRET));
}
