use super::*;

/// A program's place, and a log of every start of the programs put there.
struct Place {
    dir: tempfile::TempDir,
    path: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("fastgate");
        let place = Self { dir, path };
        place.put("0.3.1");
        place
    }

    /// Puts a program that says this version in the place, as an install does: by a rename.
    fn put(&self, version: &str) {
        self.put_that(&format!("echo 'fastgate {version}'"));
    }

    /// Puts a program there that does this when it is started.
    fn put_that(&self, does: &str) {
        let new = self.dir.path().join("new");
        let log = self.dir.path().join("starts");
        let script = format!("#!/bin/sh\necho . >> '{}'\n{does}\n", log.display());
        // A shell writes the program, not this process: a child that another test starts during the
        // write would hold the file open, and starting it would fail with "text file busy".
        let wrote = std::process::Command::new("sh")
            .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
            .args([new.as_os_str(), script.as_ref()])
            .status()
            .expect("a shell writes the program");
        assert!(wrote.success(), "{wrote}");
        std::fs::rename(&new, &self.path).expect("in place");
    }

    fn starts(&self) -> usize {
        let log = std::fs::read_to_string(self.dir.path().join("starts"));
        log.map_or(0, |text| text.lines().count())
    }

    /// What the watch says once it saw the file twice.
    fn settled(watch: &Watch) -> Option<String> {
        watch.other();
        watch.other().map(|found| found.version)
    }

    fn watch(&self) -> Watch {
        let stamp = own_program::stamp(&self.path).ok();
        Watch::at(Some(self.path.clone()), "0.3.1", stamp)
    }
}

#[test]
fn another_fastgate_put_in_the_place_is_seen_once_and_asked_once() {
    let place = Place::new();
    let watch = place.watch();
    assert_eq!(watch.other(), None);
    assert_eq!(place.starts(), 0, "the file seen at the start is not asked");
    for (version, file) in [("0.3.2", 1), ("0.3.0", 2)] {
        place.put(version);
        let found = InPlace {
            have: "0.3.1".into(),
            version: version.into(),
            file,
        };
        assert_eq!(watch.other(), None, "it may still be written");
        assert_eq!(watch.other(), Some(found.clone()));
        assert_eq!(watch.other(), Some(found));
        assert_eq!(place.starts() as u64, file, "a look is a stat, not a start");
    }
}

#[test]
fn a_file_that_still_changes_is_not_started() {
    let place = Place::new();
    let watch = place.watch();
    for version in ["0.3.2", "0.3.3", "0.3.4"] {
        place.put(version);
        assert_eq!(watch.other(), None);
    }
    assert_eq!(place.starts(), 0);
    let found = watch.other().expect("the same file twice");
    assert_eq!(found.version, "0.3.4");
    assert_eq!((found.file, place.starts()), (1, 1));
}

#[test]
fn no_file_or_the_same_version_again_says_nothing() {
    let place = Place::new();
    let watch = place.watch();
    std::fs::remove_file(&place.path).expect("gone");
    assert_eq!(Place::settled(&watch), None);
    place.put("0.3.1");
    assert_eq!(Place::settled(&watch), None);
    assert_eq!(place.starts(), 1, "asked once, because the file changed");
    place.put("0.4.0");
    assert_eq!(Place::settled(&watch).as_deref(), Some("0.4.0"));
}

#[test]
fn a_new_file_that_gives_no_version_says_nothing_until_the_next_one() {
    let place = Place::new();
    let watch = place.watch();
    for broken in ["exit 1", "echo soon", "echo 'fastgate 0.3.2'; exit 1"] {
        place.put_that(broken);
        assert_eq!(Place::settled(&watch), None, "{broken}");
    }
    assert_eq!(watch.other(), None);
    assert_eq!(place.starts(), 3, "the same file is not asked again");
    place.put("0.3.2");
    assert_eq!(Place::settled(&watch).as_deref(), Some("0.3.2"));
}

#[test]
fn a_new_file_that_hangs_holds_the_look_for_seconds_only_and_the_screen_never() {
    let place = Place::new();
    let watch = place.watch();
    place.put_that("exec sleep 60");
    let began = std::time::Instant::now();
    std::thread::scope(|threads| {
        let look = threads.spawn(|| Place::settled(&watch));
        while place.starts() == 0 && !look.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // The screen's thread asks this.
        assert!(!watch.still_there());
        assert!(!look.is_finished(), "it did not wait for the program");
        assert_eq!(look.join().expect("the look"), None);
    });
    assert!(began.elapsed() < std::time::Duration::from_secs(30));
}

#[test]
fn an_install_and_the_looks_before_and_after_it_tell_one_file() {
    // The install says it first, and the next look tells the same without a start.
    let place = Place::new();
    let watch = place.watch();
    place.put("0.3.2");
    let told = watch.installed("0.3.2".into());
    assert_eq!((told.version.as_str(), told.file), ("0.3.2", 1));
    assert_eq!(watch.other(), Some(told.clone()));
    assert!(watch.still_there());
    assert_eq!(place.starts(), 0);
    // A look came between the file and the install's answer.
    place.put("0.3.3");
    assert_eq!(Place::settled(&watch).as_deref(), Some("0.3.3"));
    let told = watch.installed("0.3.3".into());
    assert_eq!(told.file, 2);
    assert_eq!(watch.other(), Some(told));
}

#[test]
fn a_file_that_moved_since_it_was_asked_is_not_the_one_told() {
    let place = Place::new();
    let watch = place.watch();
    place.put("0.3.2");
    assert!(!watch.still_there(), "nothing was told yet");
    Place::settled(&watch);
    assert!(watch.still_there());
    let starts = place.starts();
    place.put("0.3.3");
    assert!(!watch.still_there());
    std::fs::remove_file(&place.path).expect("gone");
    assert!(!watch.still_there());
    assert_eq!(place.starts(), starts, "the question starts nothing");
    place.put("0.3.1");
    assert_eq!(Place::settled(&watch), None);
    assert!(!watch.still_there(), "it is this version again");
}

#[test]
fn a_file_replaced_before_the_watch_began_is_asked_too() {
    let place = Place::new();
    place.put("0.3.2");
    let watch = Watch::at(Some(place.path.clone()), "0.3.1", None);
    assert_eq!(Place::settled(&watch).as_deref(), Some("0.3.2"));
}
