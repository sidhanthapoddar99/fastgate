//! The refreshed copy of a new checkout's index: it serves the later looks, it never hides an
//! edit, and anything unsure is answered as without it.

use crate::child_tests;
use crate::git::common::{commit, git, none, repo, write};
use fastgate_base::{fs::inspect::Identity, hex};
use fastgate_workspace::git::{Repo, keep_indexes_in};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The second in which the files and the index of a new checkout were written, `ago` seconds back.
fn second(ago: u64) -> SystemTime {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    UNIX_EPOCH + Duration::from_secs(now.as_secs() - ago)
}

fn set_time(file: &Path, time: SystemTime) {
    File::options()
        .write(true)
        .open(file)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

/// Where this process keeps the copies: it names the folder once.
fn folder() -> PathBuf {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let home = HOME.get_or_init(|| tempfile::tempdir().unwrap());
    home.path().join("index")
}

/// How often a look asked for the folder.
static ASKED: AtomicUsize = AtomicUsize::new(0);

fn find() -> Option<PathBuf> {
    ASKED.fetch_add(1, Ordering::Relaxed);
    Some(folder())
}

/// A checkout with 200 files that Git wrote in the second in which it wrote the index.
struct Checkout {
    dir: tempfile::TempDir,
    written: SystemTime,
}

impl Checkout {
    /// One that was made some seconds ago.
    fn new() -> Self {
        let new = Self::made();
        wait();
        new
    }

    fn made() -> Self {
        let new = Self {
            dir: repo(&["a.txt"]),
            written: second(10),
        };
        let dir = new.dir.path();
        // Two saves in one second have the same change time for Git. A test cannot set that time.
        git(dir, &["config", "core.trustctime", "false"]);
        for at in 0..200 {
            new.save(&format!("many/{at}.txt"), "one\n", new.written);
        }
        commit(dir);
        new.age();
        keep_indexes_in(find, true);
        new
    }

    /// Saves `path` with the time `at`.
    fn save(&self, path: &str, text: &str, at: SystemTime) {
        write(self.dir.path(), path, text);
        set_time(&self.dir.path().join(path), at);
    }

    /// Sets the index back to the second of the files.
    fn age(&self) {
        set_time(&self.index(), self.written);
    }

    fn index(&self) -> PathBuf {
        self.dir.path().join(".git/index")
    }

    /// The changed paths and the number of tracked files.
    fn look(&self) -> (Vec<String>, usize) {
        look(self.dir.path())
    }

    /// The copy that `cp` makes of a checkout in which no file is as new as the index, after
    /// `edit`.
    #[cfg(unix)]
    fn copied(how: &str, edit: impl FnOnce(&Self)) -> Self {
        let from = Self::made();
        git(from.dir.path(), &["config", "--unset", "core.trustctime"]);
        edit(&from);
        let (dir, written) = (tempfile::tempdir().unwrap(), from.written);
        let mut cp = std::process::Command::new("cp");
        let done = cp.arg(how).arg(from.dir.path().join(".")).arg(dir.path());
        assert!(done.status().unwrap().success());
        let copy = Self { dir, written };
        set_time(&copy.index(), written + Duration::from_secs(2));
        copy
    }

    /// The files that are kept for this checkout.
    fn kept(&self) -> Vec<PathBuf> {
        let name = self.dir.path().file_name().unwrap().as_encoded_bytes();
        let entries = fs::read_dir(folder()).into_iter().flatten();
        let paths = entries.map(|entry| entry.unwrap().path());
        let names = |path: &PathBuf| {
            let bytes = fs::read(path).unwrap();
            bytes.windows(name.len()).any(|part| part == name)
        };
        paths.filter(names).collect()
    }

    /// The one kept file, and which one it is.
    fn one(&self) -> (PathBuf, Identity) {
        let kept = self.kept();
        assert_eq!(kept.len(), 1, "{kept:?}");
        (kept[0].clone(), Identity::of_plain_file(&kept[0]).unwrap())
    }
}

/// Lets the change times of the files, which no program can set, become old enough to be trusted.
fn wait() {
    std::thread::sleep(Duration::from_secs(3));
}

fn look(dir: &Path) -> (Vec<String>, usize) {
    let (changed, tracked) = Repo::open(dir)
        .unwrap()
        .changed_tracked("HEAD", none)
        .unwrap();
    (changed.paths, tracked.unwrap().len())
}

/// Puts `kept` at `file` as if it had been written at `time`.
fn written_at(file: &Path, kept: &[u8], time: SystemTime) {
    let end = kept.iter().position(|&byte| byte == b'\n').unwrap();
    let mut head: serde_json::Value = serde_json::from_slice(&kept[64..end]).unwrap();
    head["time"] = time.duration_since(UNIX_EPOCH).unwrap().as_secs().into();
    let rest = [head.to_string().as_bytes(), &kept[end..]].concat();
    let digest = hex::encode(Sha256::digest(&rest));
    fs::write(file, [digest.as_bytes(), &rest].concat()).unwrap();
}

fn nothing() -> (Vec<String>, usize) {
    (Vec::new(), 201)
}

fn only(path: &str) -> (Vec<String>, usize) {
    (vec![path.to_owned()], 201)
}

child_tests! {
    fn one_look_refreshes_the_index_and_the_next_ones_take_it() {
        let new = Checkout::new();
        let (bytes, own) = (fs::read(new.index()).unwrap(), Identity::of_plain_file(&new.index()));
        assert_eq!(new.look(), nothing());
        let first = new.one();
        assert_eq!(new.look(), nothing());
        assert_eq!(new.look(), nothing());
        assert_eq!(new.one(), first, "a later look refreshed again");
        // The time of this edit is set back, which only an index that is refreshed again would show.
        let edited = new.dir.path().join("many/7.txt");
        new.save("many/7.txt", "two\n", new.written);
        assert_eq!(new.look(), nothing(), "a later look read every file again");
        fs::remove_file(edited).unwrap();
        assert_eq!(new.look(), only("many/7.txt"));
        assert_eq!(fs::read(new.index()).unwrap(), bytes);
        assert_eq!(Identity::of_plain_file(&new.index()), own, "the checkout's own index was written");
    }

    /// A save in the same tick of the disk's clock leaves the same size and the same time. The
    /// clock of FAT ticks every two seconds, so the time can lie a second back.
    fn an_edit_right_after_the_refresh_is_seen_in_every_later_look() {
        let cases = [(0, 1), (1, 1), (0, 2), (1, 2)].map(|case| (Checkout::made(), case));
        wait();
        for (new, (ago, looks)) in cases {
            let saved = second(ago);
            new.save("many/7.txt", "one\n", saved);
            for _ in 0..looks {
                assert_eq!(new.look(), nothing());
            }
            new.one();
            new.save("many/7.txt", "two\n", saved);
            for _ in 0..3 {
                assert_eq!(new.look(), only("many/7.txt"), "{ago} s back, after {looks} looks");
            }
        }
    }

    /// A clock that was ahead and is right again leaves files and copies from the time to come.
    fn an_edit_is_seen_after_the_clock_was_set_back() {
        let new = Checkout::new();
        let ahead = second(0) + Duration::from_secs(500);
        new.save("many/7.txt", "one\n", ahead);
        assert_eq!(new.look(), nothing());
        let (file, _) = new.one();
        let kept = fs::read(&file).unwrap();
        for copy_from in [None, Some(ahead + Duration::from_secs(500))] {
            if let Some(time) = copy_from {
                written_at(&file, &kept, time);
            }
            for text in ["two\n", "one\n", "six\n"] {
                new.save("many/7.txt", text, ahead);
                let seen = if text == "one\n" { nothing() } else { only("many/7.txt") };
                assert_eq!(new.look(), seen, "{copy_from:?} {text}");
            }
        }
    }

    fn an_edit_in_the_second_of_the_checkout_is_seen_before_and_after_the_refresh() {
        let new = Checkout::new();
        new.save("many/7.txt", "two\n", new.written);
        for _ in 0..3 {
            assert_eq!(new.look(), only("many/7.txt"));
        }
        new.one();
    }

    fn a_new_index_is_never_answered_from_the_copy_of_the_old_one() {
        let new = Checkout::new();
        let dir = new.dir.path();
        assert_eq!(new.look(), nothing());
        let added = || (vec!["new.txt".to_owned()], 202);
        // Each new index has the time of the old one, so only what it is tells them apart.
        for (words, seen) in [
            (&["add", "new.txt"][..], added()),
            (&["commit", "-q", "-m", "one more"], (vec![], 202)),
            (&["checkout", "-q", "main"], (vec![], 1)),
            (&["checkout", "-q", "work"], (vec![], 202)),
            (&["reset", "-q", "--soft", "HEAD~1"], added()),
            (&["reset", "-q", "--hard"], nothing()),
        ] {
            write(dir, "new.txt", "x\n");
            if words[0] == "checkout" {
                fs::remove_file(dir.join("new.txt")).unwrap();
                git(dir, &["reset", "-q", "--hard"]);
            }
            git(dir, words);
            new.age();
            for _ in 0..2 {
                assert_eq!(new.look(), seen, "{words:?}");
            }
        }
    }

    fn an_index_of_the_same_size_and_time_is_another_one() {
        let new = Checkout::new();
        let dir = new.dir.path();
        write(dir, "other", "two\n");
        let two = git(dir, &["hash-object", "-w", "other"]);
        fs::remove_file(dir.join("other")).unwrap();
        let one = git(dir, &["rev-parse", "HEAD:many/7.txt"]);
        let mut sizes = Vec::new();
        for (path, seven, eight) in [("many/7.txt", &two, &one), ("many/8.txt", &one, &two)] {
            for (name, blob) in [("7", seven), ("8", eight)] {
                let entry = format!("100644,{blob},many/{name}.txt");
                git(dir, &["update-index", "--cacheinfo", &entry]);
            }
            new.age();
            sizes.push(fs::metadata(new.index()).unwrap().len());
            for _ in 0..2 {
                assert_eq!(new.look(), only(path));
            }
            new.one();
        }
        assert_eq!(sizes[0], sizes[1]);
    }

    fn a_damaged_or_half_written_copy_is_no_copy() {
        let new = Checkout::new();
        new.save("many/7.txt", "two\n", second(0));
        assert_eq!(new.look(), only("many/7.txt"));
        let (file, _) = new.one();
        let whole = fs::read(&file).unwrap();
        for length in [0, 63, 64, 200, whole.len() / 2, whole.len() - 1] {
            fs::write(&file, &whole[..length]).unwrap();
            assert_eq!(new.look(), only("many/7.txt"), "{length} bytes");
            assert_eq!(fs::read(&file).unwrap().len(), whole.len(), "{length} bytes");
        }
        // A file name in the index with another letter.
        let mut other = whole.clone();
        let at = whole.windows(10).position(|part| part == b"many/7.txt").unwrap();
        other[at + 5] = b'z';
        fs::write(&file, other).unwrap();
        assert_eq!(new.look(), only("many/7.txt"));
    }

    fn looks_at_the_same_time_all_answer_right() {
        let new = Checkout::new();
        new.save("many/7.txt", "two\n", second(0));
        let dir = new.dir.path();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..4 {
                        assert_eq!(look(dir), only("many/7.txt"));
                    }
                });
            }
        });
        new.one();
    }

    /// An index that Git splits, a sparse checkout, a flag that hides an edit, no hash.
    fn an_index_that_cannot_be_kept_safely_is_read_as_before() {
        let cases = [
            &["update-index", "--split-index"][..],
            &["sparse-checkout", "set", "--no-cone", "/many/", "!/many/9*"],
            &["sparse-checkout", "set", "--cone", "--sparse-index", "none"],
            &["update-index", "--assume-unchanged", "many/8.txt"],
            &["update-index", "--skip-worktree", "many/8.txt"],
            &["-c", "index.skipHash=true", "update-index", "--force-write-index"],
        ];
        let cases = cases.map(|words| {
            let new = Checkout::made();
            git(new.dir.path(), words);
            new.age();
            (words, new)
        });
        wait();
        for (words, new) in cases {
            let name = if words.contains(&"--cone") { "a.txt" } else { "many/7.txt" };
            new.save(name, "two\n", new.written);
            for _ in 0..2 {
                assert_eq!(new.look(), only(name), "{words:?}");
            }
            assert_eq!(new.kept(), Vec::<PathBuf>::new(), "{words:?}");
        }
    }

    /// The monitor's state is left out of the copy, so a later Git asks the monitor for all of it.
    #[cfg(unix)]
    fn a_checkout_with_a_file_monitor_has_a_copy_too() {
        use std::os::unix::fs::PermissionsExt;
        let new = Checkout::new();
        let hook = new.dir.path().join(".git/monitor");
        fs::write(&hook, "#!/bin/sh\nprintf 'now\\0/\\0'\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        git(new.dir.path(), &["config", "core.fsmonitor", ".git/monitor"]);
        assert_eq!(new.look(), nothing());
        new.one();
        new.save("many/7.txt", "two\n", second(0));
        for _ in 0..2 {
            assert_eq!(new.look(), only("many/7.txt"));
        }
        new.one();
    }

    fn a_file_with_a_filter_and_every_form_of_the_index_answer_the_same() {
        let checkouts = ["2", "3", "4"].map(|form| {
            let new = Checkout::made();
            let dir = new.dir.path();
            git(dir, &["config", "filter.up.clean", "tr a-z A-Z"]);
            new.save(".gitattributes", "f.txt filter=up\n", new.written);
            new.save("f.txt", "one\n", new.written);
            commit(dir);
            git(dir, &["update-index", "--index-version", form]);
            new.age();
            (form, new)
        });
        wait();
        for (form, new) in checkouts {
            for _ in 0..2 {
                assert_eq!(new.look(), (vec![], 203), "form {form}");
            }
            new.one();
            new.save("f.txt", "ONE\n", second(0));
            assert_eq!(new.look(), (vec![], 203), "the filter makes the same blob of it");
            new.save("f.txt", "two\n", second(0));
            assert_eq!(new.look(), (vec!["f.txt".to_owned()], 203));
        }
    }

    fn a_checkout_that_git_status_touched_and_a_small_one_write_nothing() {
        let new = Checkout::new();
        git(new.dir.path(), &["status"]);
        set_time(&new.index(), new.written + Duration::from_secs(5));
        assert_eq!(new.look(), nothing());
        let small = repo(&["b.txt"]);
        let index = small.path().join(".git/index");
        for file in [small.path().join("b.txt"), index] {
            set_time(&file, new.written);
        }
        assert_eq!(look(small.path()), (vec![], 1));
        assert!(!folder().exists());
        assert_eq!(ASKED.load(Ordering::Relaxed), 0, "the home was opened for nothing");
    }

    /// The index is read in pieces of 64 KiB. Here the entries take several, and so does what Git
    /// writes behind them, one line for each folder.
    fn an_index_of_several_pieces_is_read_to_its_end() {
        let new = Checkout::made();
        let dir = new.dir.path();
        git(dir, &["config", "--unset", "core.trustctime"]);
        for at in 0..2500 {
            let name = format!("many/{at}/{}/f.txt", "a-long-name-".repeat(4));
            new.save(&name, "one\n", new.written);
        }
        commit(dir);
        new.age();
        wait();
        let bytes = fs::read(new.index()).unwrap();
        let tree = bytes.windows(4).rposition(|word| word == b"TREE").unwrap();
        assert!(tree > 200 << 10 && bytes.len() - tree > 80 << 10);
        assert_eq!(new.look(), (vec![], 2701));
        let first = new.one();
        new.save("many/7.txt", "two\n", new.written);
        for _ in 0..2 {
            assert_eq!(new.look(), (vec!["many/7.txt".to_owned()], 2701));
        }
        assert_eq!(new.one(), first, "a later look refreshed again");
    }

    /// Each file of a copy is another one than its index knows. Git compares it with the content
    /// that the index names, so an edit from before the copy or after it is seen.
    #[cfg(unix)]
    fn a_copied_checkout_is_refreshed_once_and_shows_each_edit() {
        let hows = ["-r", "-a"];
        let cases = hows.map(|how| [None, Some("before"), Some("after")].map(|edited| {
            let copy = Checkout::copied(how, |new| {
                if edited == Some("before") {
                    new.save("many/7.txt", "two\n", new.written);
                }
            });
            (how, edited, copy)
        }));
        wait();
        for (how, edited, copy) in cases.into_iter().flatten() {
            let mut seen = if edited == Some("before") { only("many/7.txt") } else { nothing() };
            assert_eq!(copy.look(), seen, "{how} {edited:?}");
            let first = copy.one();
            if edited == Some("after") {
                copy.save("many/7.txt", "two\n", copy.written);
                seen = only("many/7.txt");
            }
            for _ in 0..2 {
                assert_eq!(copy.look(), seen, "{how} {edited:?}");
            }
            assert_eq!(copy.one(), first, "a later look refreshed again");
        }
    }

    /// Git trusts a file with an old time that somebody put back, also when it changes again in the
    /// same second. So nothing is kept until every such file has rested.
    #[cfg(unix)]
    fn a_file_that_changed_a_moment_ago_and_has_an_old_time_is_never_trusted() {
        let new = Checkout::new();
        let copy = Checkout::copied("-a", |_| ());
        git(new.dir.path(), &["config", "--unset", "core.trustctime"]);
        for checkout in [new, copy] {
            checkout.save("many/7.txt", "one\n", checkout.written);
            assert_eq!(checkout.look(), nothing());
            assert_eq!(checkout.kept(), Vec::<PathBuf>::new());
            for (text, seen) in [("two\n", only("many/7.txt")), ("one\n", nothing())] {
                checkout.save("many/7.txt", text, checkout.written);
                assert_eq!(checkout.look(), seen);
            }
        }
    }

    /// The sample lies over the whole index, so a tool that writes one folder again is no copy. A
    /// form of the index that gives no sample is none either.
    #[cfg(unix)]
    fn a_checkout_with_some_files_written_again_is_no_copy() {
        let cases = [(90, "2", 0), (130, "2", 1), (130, "4", 0)];
        let cases = cases.map(|(rewritten, form, copies)| {
            let new = Checkout::made();
            git(new.dir.path(), &["update-index", "--index-version", form]);
            set_time(&new.index(), new.written + Duration::from_secs(2));
            let mut names: Vec<_> = (0..200).map(|at| format!("many/{at}.txt")).collect();
            names.sort();
            for name in &names[..rewritten] {
                write(new.dir.path(), "other", "one\n");
                set_time(&new.dir.path().join("other"), new.written);
                fs::rename(new.dir.path().join("other"), new.dir.path().join(name)).unwrap();
            }
            (new, copies)
        });
        wait();
        for (new, copies) in cases {
            for _ in 0..2 {
                assert_eq!(new.look(), nothing());
            }
            assert_eq!(new.kept().len(), copies);
        }
    }

    fn a_folder_that_takes_no_file_leaves_the_answer_as_it_was() {
        let new = Checkout::new();
        fs::write(folder(), "no folder").unwrap();
        new.save("many/7.txt", "two\n", new.written);
        for _ in 0..2 {
            assert_eq!(new.look(), only("many/7.txt"));
        }
    }

    fn the_copy_of_a_checkout_that_is_gone_goes_with_the_next_one() {
        let [gone, stays, new] = [(); 3].map(|()| Checkout::made());
        wait();
        look(gone.dir.path());
        look(stays.dir.path());
        gone.one();
        fs::remove_dir_all(gone.dir.path()).unwrap();
        look(new.dir.path());
        assert_eq!(gone.kept(), Vec::<PathBuf>::new());
        stays.one();
        new.one();
    }
}
