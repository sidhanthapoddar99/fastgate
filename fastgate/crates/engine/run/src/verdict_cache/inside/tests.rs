use super::super::tools::LIMIT;
use super::*;
use fastgate_store::Home;
use std::sync::Arc;

pub(super) const ANSWERS: &str = "verdict_cache::inside::tests::says_what_is_inside";

/// No test of its own: a look of a test starts this one test for its answer.
#[test]
fn says_what_is_inside() {
    let words = std::env::args_os().skip_while(|word| word != ANSWERS);
    let words: Vec<_> = words.skip(1).collect();
    if !words.is_empty() {
        assert_eq!(say(&words), ExitCode::SUCCESS);
    }
}

/// What a build starts with before its own words.
const OPENING: Opening = Opening {
    words: Vec::new(),
    sets: &["CARGO_BUILD_JOBS"],
};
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
            says: Says::Itself,
            cwd: self.dir.path(),
            launch: &self.launch,
            steady: &|name| name == "KNOWN",
        };
        self.answers.inside(&under)
    }

    /// What starts a build under a `wrap` that is a shell with `script`.
    fn launcher(&self, script: &str) -> Launcher {
        let folder = self.dir.path();
        let log = folder.join("log");
        let file = std::fs::File::create(&log).unwrap();
        let wrap = ["sh", "-c", script, "sh"].map(str::to_owned);
        Launcher::with_log(
            folder,
            &wrap,
            &self.launch.env,
            log,
            fastgate_store::logs::TextLog::new(file),
            None,
        )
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
    assert!(same.keeps_arguments());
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

/// A build asks where its `wrap` leads when no look did. All targets of the run ask once for the same
/// `wrap`, folder and variables.
#[test]
fn a_run_asks_once_where_a_wrap_leads() {
    let place = Place::new();
    let shared = Claimed::claim(&place.dir.path().join("run")).unwrap();
    let keys = place.answers.keys();
    let digest = |text: &str| Some(keys.for_case(text));
    let asks = |script: &str, more: Option<&str>| {
        let launcher = place.launcher(script).with_isolated_environment(true);
        let more = more.map(|value| ("MORE".to_owned(), value.to_owned()));
        let own = Env::new();
        let leads = LeadsBack::unknown(&own, (&shared, &digest));
        assert_eq!(leads.told(), None);
        leads.ask(&launcher, more.as_slice(), &OPENING)
    };
    let good = "echo >> starts; exec \"$@\"";
    assert!(asks(good, None) && asks(good, None));
    assert_eq!(place.starts(), 1);
    assert!(asks(good, Some(SECRET)));
    assert_eq!(place.starts(), 2);
    let names = std::fs::read_dir(shared.path()).unwrap().count();
    assert_eq!(names, 2);
    for bad in ["echo >> starts; exit 1", "echo >> starts; \"$@\" more"] {
        let before = place.starts();
        assert!(!asks(bad, None) && !asks(bad, None), "{bad}");
        assert_eq!(place.starts(), before + 1, "{bad}");
    }
}

/// The `wrap` is asked in the very environment that it gets when the build starts, whether a target
/// inherits fastgate's own variables or not.
#[test]
fn a_wrap_is_asked_in_the_environment_that_the_build_starts_in() {
    if crate::test_process::reran() {
        return;
    }
    let _adopting = fastgate_exec::process::owned::adopt_orphans().expect("the reaper");
    let inherited = std::env::vars().map(|(name, _)| name);
    let inherited: Vec<_> = inherited
        .filter(|name| name != "PATH" && name.starts_with(|c: char| c.is_ascii_alphabetic()))
        .collect();
    let gone = ["HOME", "USER", "LANG", "TERM"].into_iter();
    let gone: Vec<_> = gone
        .filter(|name| inherited.iter().any(|own| own == name))
        .collect();
    for isolated in [false, true] {
        let place = Place::new();
        fastgate_exec::process::owned::own_scratch(place.dir.path());
        let script = "env -0 > env.$(ls | grep -c '^env'); exec \"$@\"";
        let launcher = (place.launcher(script))
            .with_isolated_environment(isolated)
            .with_removed_env(
                gone[..1.min(gone.len())]
                    .iter()
                    .map(|&name| name.to_owned())
                    .collect(),
            );
        let shared = Claimed::claim(&place.dir.path().join("run")).unwrap();
        let own = Env::new();
        let leads = LeadsBack::unknown(&own, (&shared, &|_| None));
        let extra = [("CARGO_BUILD_JOBS", "3"), ("EXTRA", "1")];
        let extra = extra.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert!(leads.ask(&launcher, &extra, &OPENING), "{isolated}");
        let asks = ASK_ONLY.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let extra = [&extra[..], &asks].concat();
        let quiet = || Arc::new(|_: &[u8]| ());
        let build = (Some(&OPENING), &["true".to_owned()][..]);
        let ran = launcher.run_build(build, &extra, LIMIT, 1 << 20, quiet(), quiet());
        assert_eq!(ran.unwrap().end.exit, Some(0));
        let [asked, started] = ["env.0", "env.1"].map(|name| {
            let env = std::fs::read(place.dir.path().join(name)).unwrap();
            let env = String::from_utf8(env).unwrap();
            let env = env.split_terminator('\0').map(|set| {
                let (name, value) = set.split_once('=').unwrap();
                (name.to_owned(), value.to_owned())
            });
            let mut env: Env = env.collect();
            // The shell writes these for itself.
            env.retain(|name, _| name != "_" && !LAUNCHER_STRIPPED_NAMES.contains(&&**name));
            env
        });
        let differ = |name: &&String| asked.get(*name) != started.get(*name);
        let names: BTreeSet<_> = asked.keys().chain(started.keys()).filter(differ).collect();
        assert!(names.is_empty(), "{isolated}: {names:?}");
        assert!(started.contains_key("EXTRA") && !started.contains_key("CARGO_BUILD_JOBS"));
        let kept = inherited.iter().filter(|name| started.contains_key(*name));
        assert!(isolated || kept.count() > 0, "it inherits something");
    }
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

const HANGS: &str = "echo >> starts; exec sleep 1000";

/// The reason after a `wrap` that hangs. Its time is over only after it started, which takes a busy
/// machine longer, so a time that was too short for that does not count.
fn late(place: &mut Place) -> String {
    let before = place.starts();
    for doubled in 0..10 {
        place.answers.next_phase();
        place.answers.limit = Duration::from_millis(100 << doubled);
        let told = place.refused(HANGS);
        if place.starts() > before {
            place.answers.limit = LIMIT;
            return told;
        }
    }
    panic!("the shell did not start");
}

/// The coordinator tells its workers that a `wrap` did not answer in time, and none of them waits for
/// it again before its commands. One that failed may do better the next time, so it is asked again.
#[test]
fn a_wrap_that_never_answers_is_waited_for_once_in_a_run() {
    let mut place = Place::new();
    let told = late(&mut place);
    assert!(told.contains("did not answer"), "{told}");
    place.refused("echo >> starts; exit 1");
    assert_eq!(place.starts(), 2);
    let handed = serde_json::to_vec(&place.answers.waited()).unwrap();

    let home = Home::fixture(place.dir.path().join("home"));
    let mut worker = Answers::new(home.case_keys().unwrap());
    worker.waited_before(&serde_json::from_slice(&handed).unwrap());
    place.answers = worker;
    assert_eq!(place.refused(HANGS), told, "the same reason");
    let wrap = ["sh", "-c", HANGS, "sh"].map(str::to_owned);
    assert!(place.answers.refused_wrap(&wrap, place.dir.path()));
    assert_eq!(place.starts(), 2);
    place.refused("echo >> starts; exit 1");
    assert_eq!(place.starts(), 3);
    place.answers.begin_confirmation();
    assert_eq!(place.refused(HANGS), told);
    assert_eq!(place.starts(), 3);

    // A command may have made what it waited for, so the next phase asks again.
    late(&mut place);
    assert_eq!(place.starts(), 4);
}

#[test]
fn a_wrap_that_leads_to_another_folder_gives_no_key() {
    let place = Place::new();
    std::fs::create_dir(place.dir.path().join("sub")).unwrap();
    let told = place.refused("cd sub && \"$@\"");
    assert!(told.contains("in another folder"), "{told}");
    assert!(told.contains("`root`"), "{told}");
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
        told.starts_with("fastgate's own program did not answer under the `wrap` that starts `sh`"),
        "{told}"
    );
    assert!(told.contains("Start `cat` under this `wrap`"), "{told}");
    assert!(
        !told.contains("trust") && !told.contains("exit 1"),
        "{told}"
    );
    let garbled = format!("echo '{MARK}{SECRET}'");
    assert!(!place.refused(&garbled).contains(SECRET));
}

/// Another user, or another group, may read other files at the same paths.
#[test]
fn a_wrap_that_starts_as_somebody_else_gives_no_key() {
    // Which of them a user may start depends on the system.
    let own = "id -Gn | tr ' ' '\\n' | sed -n 2p";
    let quoted = r#"for word; do printf "'%s' " "$word"; done"#;
    let group = format!("line=$({quoted}); exec sg \"$({own})\" -c \"$line\"");
    let wraps = ["exec unshare -r \"$@\"", &group];
    let starts = |wrap: &&&str| {
        let mut sh = std::process::Command::new("sh");
        let out = sh.args(["-c", wrap, "sh", "true"]).output();
        out.is_ok_and(|out| out.status.success())
    };
    let Some(wrap) = wraps.iter().find(starts) else {
        return eprintln!("skipped: this machine lets nobody start as somebody else");
    };
    let told = Place::new().refused(wrap);
    assert!(told.contains("as another user"), "{told}");
}

/// A `wrap` that sets only the umask is common, and keeps its passes while the umask stays.
#[test]
fn a_umask_that_a_wrap_sets_counts() {
    let mut place = Place::new();
    let of = |place: &Place, umask: &str| {
        let inside = place.sh(&format!("umask {umask}; \"$@\"")).unwrap();
        place.digest(&inside)
    };
    let one = of(&place, "027");
    assert!(one.is_some());
    assert_ne!(one, of(&place, "077"));
    place.answers.next_phase();
    assert_eq!(one, of(&place, "027"));
}

#[test]
fn an_argument_that_a_wrap_adds_or_changes_counts() {
    let place = Place::new();
    let of = |script: &str| {
        let inside = place.sh(script).unwrap();
        assert!(!inside.keeps_arguments(), "{script}");
        place.digest(&inside)
    };
    let (one, two) = (of("\"$@\" extra"), of("\"$@\" extra more"));
    assert!(one.is_some());
    assert_ne!(one, two);
    // It splits at each space and drops what is empty.
    let split = of("$*");
    assert!(split.is_some() && split != one && split != two);
}

/// What hides the answer comes over stdin alone, so a `wrap` that notes the words it starts and what
/// they print has nothing to read it with. One that passes no stdin on gives no answer.
#[test]
fn what_hides_the_answer_stands_in_no_argument() {
    let place = Place::new();
    let script = "for word; do echo \"$word\"; done > words-$ROUND; \"$@\"";
    let words = |round: &str| {
        place.sh(&format!("ROUND={round}; {script}")).unwrap();
        std::fs::read_to_string(place.dir.path().join(format!("words-{round}"))).unwrap()
    };
    assert_eq!(words("1"), words("2"));
    let told = place.refused("\"$@\" < /dev/null");
    assert!(told.contains("did not answer"), "{told}");
}

/// What a `wrap` leaves running after its answer, such as a watcher, ends with the question.
#[test]
fn what_a_wrap_leaves_running_ends_with_its_question() {
    let place = Place::new();
    place
        .sh("(sleep 1; touch left) > /dev/null & \"$@\"")
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1300));
    assert!(!place.dir.path().join("left").exists(), "it went on");
}
