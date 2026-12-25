//! A config that a link leads to. The check and its boundary name the link alone, and an edit goes to
//! the file behind it. The test is green on the word `good` alone, so a pass that answers for another
//! one is wrong.

use super::whole::{CHECK, NOTE, Project};
use crate::common::{commit, document};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

/// The link that the test reads through.
const LINK: &str = "settings.txt";
/// What an edit makes of the file behind it, and what the test finds there.
const GOOD: &str = "good";
const BAD: &str = "bad";

/// Where the link leads, and the file behind it. `OUT` is a folder outside the checkout.
const WAYS: [(&str, &str); 5] = [
    ("shared/settings.txt", "shared/settings.txt"),
    ("made/settings.txt", "made/settings.txt"),
    ("again", "shared/settings.txt"),
    ("folder/settings.txt", "made/settings.txt"),
    ("OUT/settings.txt", "OUT/settings.txt"),
];

struct Linked {
    project: Project,
    /// The file behind the link.
    file: String,
    _outside: tempfile::TempDir,
}

impl Linked {
    fn new((to, file): (&str, &str), says: &str) -> Self {
        let project = Project::custom(&format!(
            "paths: [note, {LINK}]\ncustom:\n  \
             unit: {{ type: test, run: [sh, note], reads: [{says}] }}\n"
        ));
        let outside = tempfile::tempdir().expect("a folder outside");
        let real = outside.path().canonicalize().expect("a real path");
        let real = |path: &str| path.replace("OUT", real.to_str().expect("a plain path"));
        let linked = Self {
            file: real(file),
            project,
            _outside: outside,
        };
        let project = &linked.project;
        project.write(
            "note",
            &format!("{NOTE}grep -q {GOOD} {LINK} || exit 1\nsh 'GIT/after' 2>/dev/null || :\n"),
        );
        project.write(".gitignore", "/made/\n");
        project.write("shared/other.txt", "");
        project.write("made/other.txt", "");
        for (link, to) in [
            (LINK, &real(to)[..]),
            ("again", "shared/settings.txt"),
            ("folder", "made"),
        ] {
            symlink(to, project.root().join(link)).expect("a link");
        }
        linked.edit(GOOD, "the first text");
        commit(project.root(), "a config behind a link");
        linked
    }

    fn path(&self) -> std::path::PathBuf {
        self.project.root().join(&self.file)
    }

    fn edit(&self, word: &str, note: &str) {
        fs::write(self.path(), format!("{word}\n{note}\n")).expect("written");
    }

    /// One run that starts the test and finds `word`.
    #[track_caller]
    fn finds(&self, word: &str, what: &str) {
        let before = self.project.ran();
        let mut command = self.project.sample.kept_command();
        let out = command.args(["run", "--json", CHECK]).output();
        let (report, exit) = document(&out.expect("the binary runs"));
        let ran = self.project.ran() - before;
        let shown = format!("{}, {what}: {report}", self.file);
        assert_eq!((exit, ran), (i32::from(word != GOOD), 1), "{shown}");
    }

    /// One run whose test finds `good`, after `before` and with the script `after` behind it.
    fn holds(&self, before: impl FnOnce(), after: &str) {
        self.project.write(".git/after", after);
        let (report, exit) = self.project.held(|_| before());
        assert!([0, 3].contains(&exit), "{}: {report}", self.file);
        fs::remove_file(self.project.git.join("after")).expect("removed");
    }
}

fn each_way(says: &str, one: impl Fn(&Linked)) {
    for way in WAYS {
        one(&Linked::new(way, says));
    }
}

/// The check itself names the link too, in its `reads`.
const NAMED: &str = LINK;

#[test]
fn an_edit_behind_the_link_between_two_runs_starts_the_test() {
    for says in ["", NAMED] {
        each_way(says, |linked| {
            linked.finds(GOOD, "the first run");
            match says == NAMED && linked.file.starts_with('/') {
                // A file outside the checkout that the config names itself leaves no pass.
                true => linked.finds(GOOD, "nothing changed"),
                false => drop(linked.project.reused(&linked.file)),
            }
            linked.edit(BAD, "an edit");
            linked.finds(BAD, "after the edit");
            linked.edit(GOOD, "another text");
            linked.finds(GOOD, "after the next edit");
        });
    }
}

#[test]
fn an_edit_behind_the_link_during_a_run_leaves_no_pass_for_the_new_file() {
    for says in ["", NAMED] {
        each_way(says, |linked| {
            let file = linked.path();
            linked.holds(|| (), &format!("echo {BAD} > '{}'\n", file.display()));
            linked.finds(BAD, "edited during the run");
        });
    }
}

/// The run begins and ends with a file on which the test is red, and the test reads another one.
#[test]
fn a_file_behind_the_link_that_is_put_back_leaves_no_pass() {
    for says in ["", NAMED] {
        each_way(says, |linked| {
            let file = linked.path();
            let kept = file.with_file_name("kept");
            let (shown, kept_shown) = (file.display(), kept.display());
            linked.edit(BAD, "one");
            linked.holds(
                || linked.edit(GOOD, "for a moment"),
                &format!("printf '{BAD}\\none\\n' > '{shown}'\n"),
            );
            linked.finds(BAD, "written again");
            linked.edit(BAD, "two");
            linked.holds(
                || moved_away(&file, &kept),
                &format!("mv '{kept_shown}' '{shown}'\n"),
            );
            linked.finds(BAD, "moved back");
        });
    }
}

/// Another file lies at `file` now, and the one that lay there keeps its times.
fn moved_away(file: &Path, kept: &Path) {
    fs::rename(file, kept).expect("moved");
    fs::write(file, GOOD).expect("written");
}
