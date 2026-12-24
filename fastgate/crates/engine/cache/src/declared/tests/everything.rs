//! What a command could read of a checkout, for a unit whose inputs nobody named. Each change of it
//! moves the one fact that names its kind, and a pass answers only while no fact moved.

use super::*;

const LISTED: &str = "every listed file";
const IGNORED: &str = "every ignored file";
const GIT: &str = "Git's own state";

/// A change, the fact that it moves, and what makes it.
type Row<'a> = (&'a str, &'a str, &'a dyn Fn());

struct Checkout {
    fixture: Fixture,
}

impl Checkout {
    fn new() -> Self {
        let fixture = Fixture::new("", "default", None);
        fixture.write("private/list.txt", "one\n");
        commit_rules(&fixture.project.root, ".gitignore", "target/\nprivate/\n");
        Self { fixture }
    }

    fn root(&self) -> &Path {
        &self.fixture.project.root
    }

    fn git(&self, args: &[&str]) {
        git(self.root(), args);
    }

    fn facts(&self) -> Vec<(String, String)> {
        let listing = look(&self.fixture.request(self.root(), &[])).unwrap();
        listing.everything(deadline()).unwrap()
    }

    /// Asserts that each change moves its own fact alone, and that nothing moves without one.
    fn each_moves_its_fact(&self, rows: &[Row<'_>]) {
        for (why, fact, change) in rows {
            let before = self.facts();
            assert_eq!(self.facts(), before, "before {why}");
            change();
            let after = self.facts();
            let pairs = before.iter().zip(&after);
            let moved = pairs.filter(|(before, after)| before != after);
            let moved: Vec<_> = moved.map(|((name, _), _)| name.as_str()).collect();
            assert_eq!(moved, [*fact], "{why}");
        }
    }
}

#[test]
fn a_file_that_a_command_could_read_moves_what_a_checkout_holds() {
    let checkout = Checkout::new();
    let write = |path: &str, text: &str| checkout.fixture.write(path, text);
    checkout.each_moves_its_fact(&[
        ("an ignored file", IGNORED, &|| {
            write("private/list.txt", "two\n")
        }),
        ("a new ignored file", IGNORED, &|| {
            write("private/deep/new.txt", "")
        }),
        ("a file deep in an ignored folder", IGNORED, &|| {
            write("private/deep/new.txt", "text\n");
        }),
        ("an ignored log", IGNORED, &|| {
            write("private/run.log", "a line\n")
        }),
        ("a program in Cargo's folder", IGNORED, &|| {
            write("target/debug/helper", "#!/bin/sh\n");
        }),
        ("a file that no unit names", LISTED, &|| {
            write("unread.txt", "text\n")
        }),
    ]);
}

#[test]
fn what_git_would_answer_moves_what_a_checkout_holds() {
    let checkout = Checkout::new();
    let write = |path: &str, text: &str| checkout.fixture.write(path, text);
    let commit = [
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "a file",
    ];
    checkout.each_moves_its_fact(&[
        ("Git's attributes", GIT, &|| {
            write(".git/info/attributes", "*.rs -diff\n");
        }),
        ("a setting of Git", GIT, &|| {
            checkout.git(&["config", "diff.renames", "false"]);
        }),
        ("a tag", GIT, &|| checkout.git(&["tag", "seen"])),
        ("a branch named like a folder of Git", GIT, &|| {
            checkout.git(&["branch", "logs/secret"]);
        }),
        ("a new file", LISTED, &|| write("new.txt", "one\n")),
        ("a changed index", GIT, &|| {
            checkout.git(&["add", "new.txt"])
        }),
        ("a commit", GIT, &|| checkout.git(&commit)),
        ("an edit", LISTED, &|| write("new.txt", "two\n")),
        ("another branch", GIT, &|| {
            checkout.git(&["switch", "-qc", "beside"]);
        }),
        ("a removed file", LISTED, &|| {
            fs::remove_file(checkout.root().join("new.txt")).unwrap();
        }),
    ]);
}

/// Git reads files outside the checkout too, and a command reads them through a link. The files
/// behind an ignored link to a folder count in the key's own inputs.
#[cfg(unix)]
#[test]
fn what_lies_outside_moves_what_a_checkout_holds() {
    let outside = tempfile::tempdir().unwrap();
    use std::os::unix::fs::symlink;
    let checkout = Checkout::new();
    let shared = outside.path().join("shared");
    let beside = outside.path().join("beside");
    fs::create_dir(&beside).unwrap();
    checkout.each_moves_its_fact(&[
        ("a linked file of Git", GIT, &|| {
            fs::write(&shared, "one\n").unwrap();
            let exclude = checkout.root().join(".git/info/exclude");
            let _ = fs::remove_file(&exclude);
            symlink(&shared, exclude).unwrap();
        }),
        ("what that link leads to", GIT, &|| {
            fs::write(&shared, "# two\n").unwrap();
        }),
        ("the objects of another repository", GIT, &|| {
            let objects = format!("{}\n", outside.path().display());
            checkout
                .fixture
                .write(".git/objects/info/alternates", &objects);
        }),
        ("an ignored link to a folder", IGNORED, &|| {
            symlink(&beside, checkout.root().join("private/beside")).unwrap();
        }),
    ]);
}
