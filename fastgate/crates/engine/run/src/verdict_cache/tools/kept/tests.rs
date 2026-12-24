//! An answer is kept from one phase to the next only while the look at the checkout it was made
//! under still holds and the questions that settle it answer the same. Each test counts the tools
//! that really ran.

use super::super::Answers;
use crate::language::{Settles, ToolQuery};
use fastgate_base::test_git::git;
use fastgate_cache::files::Files;
use fastgate_store::Home;
use fastgate_workspace::git::Repo;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A checkout with one tracked file, and a folder beside it whose files the questions print.
struct Fixture {
    dir: tempfile::TempDir,
    env: BTreeMap<String, String>,
    effective: Vec<(OsString, OsString)>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.go"), "package a\n").unwrap();
        let path = crate::verdict_cache::test_path::host();
        git(&root, &["init", "-q"]);
        git(&root, &["add", "--", "."]);
        let fixture = Self {
            env: BTreeMap::from([("PATH".to_owned(), path.clone())]),
            effective: vec![("PATH".into(), path.into())],
            dir,
        };
        fixture.tool("version", "go1.27.4");
        fixture.tool("env", "GOOS=linux\nTEMP=/tmp/1");
        fixture
    }

    fn root(&self) -> std::path::PathBuf {
        self.dir.path().join("repo")
    }

    /// Sets what the question `name` prints.
    fn tool(&self, name: &str, prints: &str) {
        std::fs::write(self.dir.path().join(name), prints).unwrap();
    }

    /// The question that prints the file `name` beside the checkout.
    fn question(&self, name: &str) -> ToolQuery {
        ToolQuery {
            program: "sh".into(),
            args: vec!["-c".into(), format!("cat {name}")],
            cwd: self.dir.path().to_owned(),
        }
    }

    /// The list, and the questions that settle it. Of the settings, a temporary folder does not
    /// count, and each `FILE=` line names a file that the list rests on.
    fn list(&self) -> (ToolQuery, Vec<Settles>) {
        let list = ToolQuery {
            program: "sh".into(),
            args: vec!["-c".into(), "echo listed".into()],
            cwd: self.root(),
        };
        let counted: fn(&str) -> String = |told| {
            let lines = told.lines().filter(|line| !line.starts_with("TEMP="));
            lines.collect::<Vec<_>>().join("\n")
        };
        let rests_on: fn(&str) -> Option<Vec<PathBuf>> = |told| {
            let files = told.lines().filter_map(|line| line.strip_prefix("FILE="));
            Some(files.map(PathBuf::from).collect())
        };
        let settles = |name, counted| Settles {
            query: self.question(name),
            counted,
            rests_on,
        };
        let whole: fn(&str) -> String = str::to_owned;
        (
            list,
            vec![settles("version", whole), settles("env", counted)],
        )
    }

    fn answers(&self) -> Answers {
        Answers::new(
            Home::fixture(self.dir.path().join("home"))
                .case_keys()
                .unwrap(),
        )
    }

    /// A new look at the checkout.
    fn look(&self) -> Arc<Files> {
        self.look_without(&Default::default())
    }

    /// A new look that leaves out what `rules` name.
    fn look_without(&self, rules: &fastgate_workspace::config::FastIgnore) -> Arc<Files> {
        let repo = Repo::open(&self.root()).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        let folder = self.dir.path().join("index");
        Arc::new(Files::look(&repo, &folder, rules, until).unwrap())
    }

    /// One snapshot's questions at the look `files`, as a language asks them.
    fn snapshot(&self, answers: &Answers, files: &Arc<Files>) -> String {
        answers.look_at(files);
        let (list, settled_by) = self.list();
        for by in &settled_by {
            answers.ask(&by.query, &self.effective, &self.env).unwrap();
        }
        let place = (files, &settled_by[..]);
        let env = (&self.effective[..], &self.env);
        answers.ask_settled(&list, env, place).unwrap()
    }
}

#[test]
fn the_list_is_kept_while_no_file_moved_and_the_tool_says_the_same() {
    let fixture = Fixture::new();
    let mut answers = fixture.answers();
    let files = fixture.look();
    assert_eq!(fixture.snapshot(&answers, &files), "listed\n");
    assert_eq!(answers.calls(), 3);
    for phase in 1..=2 {
        answers.next_phase();
        // A run ends a phase after its commands and again before it stores a pass.
        answers.next_phase();
        assert_eq!(fixture.snapshot(&answers, &files), "listed\n");
        // Only the release and the settings were asked again.
        assert_eq!(answers.calls(), 3 + 2 * phase);
    }
}

/// A target that only answered from its pass, or stopped before its command, leaves the answers.
#[test]
fn the_answers_hold_while_nothing_was_started() {
    let mut answers = Fixture::new().answers();
    // Another test of this process may start a program at any moment, so one loud try says nothing.
    assert!((0..200).any(|_| {
        answers.next_phase();
        !answers.after_commands()
    }));
    fastgate_base::started::count();
    assert!(answers.after_commands());
}

#[test]
fn a_file_that_moved_asks_the_list_again() {
    let fixture = Fixture::new();
    let mut answers = fixture.answers();
    let files = fixture.look();
    fixture.snapshot(&answers, &files);
    std::fs::write(fixture.root().join("a.go"), "package a\n\nimport \"os\"\n").unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    assert!(files.again(until).is_err(), "the edit is seen");
    answers.next_phase();
    fixture.snapshot(&answers, &fixture.look());
    assert_eq!(answers.calls(), 6);
}

#[test]
fn a_setting_that_does_not_count_keeps_the_list() {
    let fixture = Fixture::new();
    let mut answers = fixture.answers();
    let files = fixture.look();
    fixture.snapshot(&answers, &files);
    fixture.tool("env", "GOOS=linux\nTEMP=/tmp/2");
    answers.next_phase();
    fixture.snapshot(&answers, &files);
    assert_eq!(answers.calls(), 5);
}

#[test]
fn other_settings_ask_the_list_again() {
    for (name, now) in [("env", "GOOS=darwin\nTEMP=/tmp/1"), ("version", "go1.28.0")] {
        let fixture = Fixture::new();
        let mut answers = fixture.answers();
        let files = fixture.look();
        fixture.snapshot(&answers, &files);
        fixture.tool(name, now);
        answers.next_phase();
        fixture.snapshot(&answers, &files);
        assert_eq!(answers.calls(), 6, "{name}");
    }
}

#[test]
fn nothing_is_kept_from_a_phase_of_two_looks_or_past_a_reset() {
    let fixture = Fixture::new();
    let mut answers = fixture.answers();
    let files = fixture.look();
    fixture.snapshot(&answers, &files);
    answers.look_at(&fixture.look());
    answers.next_phase();
    fixture.snapshot(&answers, &files);
    assert_eq!(answers.calls(), 6, "two looks in one phase");
    answers.reset();
    fixture.snapshot(&answers, &files);
    assert_eq!(answers.calls(), 9, "a reset");
}

#[test]
fn a_question_without_what_settles_it_is_asked_each_phase() {
    let fixture = Fixture::new();
    let mut answers = fixture.answers();
    let files = fixture.look();
    let (list, _) = fixture.list();
    let env = (&fixture.effective[..], &fixture.env);
    for phase in 1..=2 {
        answers.look_at(&files);
        answers.ask_settled(&list, env, (&files, &[])).unwrap();
        assert_eq!(answers.calls(), phase);
        answers.next_phase();
    }
    let itself = [Settles {
        query: list.clone(),
        counted: str::to_owned,
        rests_on: |_| Some(Vec::new()),
    }];
    answers.look_at(&files);
    answers.ask_settled(&list, env, (&files, &itself)).unwrap();
    assert_eq!(answers.calls(), 3, "a question that settles itself");
}

/// A `go.mod` or `go.work` that the look does not hold could change while no file of the checkout
/// did, so the list is asked again.
#[test]
fn the_list_is_kept_only_while_the_look_holds_the_files_that_name_the_modules() {
    let cases = [("inside", 5), ("outside", 6), ("ignored", 6)];
    for (place, calls) in cases {
        let fixture = Fixture::new();
        let root = fixture.root();
        std::fs::write(root.join("go.mod"), "module a\n").unwrap();
        let work = match place {
            "outside" => fixture.dir.path().join("go.work"),
            _ => root.join("go.work"),
        };
        std::fs::write(&work, "go 1.27\n").unwrap();
        if place == "ignored" {
            std::fs::write(root.join(".gitignore"), "go.work\n").unwrap();
        }
        let named = [root.join("go.mod"), work].map(|file| format!("FILE={}", file.display()));
        fixture.tool("env", &format!("GOOS=linux\n{}", named.join("\n")));
        let mut answers = fixture.answers();
        let files = fixture.look();
        fixture.snapshot(&answers, &files);
        answers.next_phase();
        fixture.snapshot(&answers, &files);
        assert_eq!(answers.calls(), calls, "{place}");
    }
}

#[test]
fn holds_rejects_linked_parents_and_private_paths() {
    let fixture = Fixture::new();
    let root = fixture.root();
    std::fs::create_dir(root.join("real")).unwrap();
    std::fs::write(root.join("real/modules.txt"), "# v\n").unwrap();
    fastgate_base::fs::link::symlink(&root.join("real"), &root.join("vendor"))
        .expect("creating directory symlink");
    std::fs::write(root.join(".env"), "SECRET=1\n").unwrap();
    let path = crate::verdict_cache::test_path::host();
    assert!(
        fastgate_base::test_git::command(&root)
            .args(["add", "--", "real/modules.txt", ".env"])
            .env("PATH", &path)
            .status()
            .unwrap()
            .success()
    );
    let files = fixture.look();
    assert!(super::holds(&files, &root.join("real/modules.txt")));
    assert!(
        !super::holds(&files, &root.join("vendor/modules.txt")),
        "linked parent must be rejected even when target is tracked"
    );
    assert!(
        !super::holds(&files, &root.join(".env")),
        "forbidden credential path must be rejected"
    );
}

#[test]
fn holds_answer_rejects_appearing_ignored_private_name_for_embeds_without_reading_it() {
    use crate::language::SettledAnswer;
    use fastgate_cache::files::ignored::Entries;

    let fixture = Fixture::new();
    let root = fixture.root();
    let files = fixture.look();
    let nothing = |_: &str, _| false;
    // Synthetic inventories only: no private file exists on disk or is ever opened.
    let before = Entries::from_paths([]);
    let after = Arc::new(Entries::from_paths([(
        "app/testdata/.env.local".into(),
        false,
    )]));

    let with_embed = SettledAnswer {
        folders: vec![root.clone()],
        skip_ignored: |_, _| false,
        ..SettledAnswer::default()
    };
    assert!(
        !super::holds_answer(
            &files,
            Some(&before),
            || Some(Arc::clone(&after)),
            (&with_embed, &nothing)
        ),
        "embed-aware check must decline reuse when an ignored private filename appears"
    );

    // The rule that skips a private name elsewhere does not skip it where files are embedded.
    std::fs::create_dir_all(root.join("app/testdata")).unwrap();
    std::fs::create_dir_all(root.join("app/web")).unwrap();
    for (embedded, holds) in [("app/testdata", false), ("app/web", true)] {
        let answer = SettledAnswer {
            folders: vec![root.clone()],
            whole: vec![root.join(embedded)],
            skip_ignored: |path, _| fastgate_base::forbidden(std::path::Path::new(path)),
            ..SettledAnswer::default()
        };
        let after = || Some(Arc::clone(&after));
        let held = super::holds_answer(&files, Some(&before), after, (&answer, &nothing));
        assert_eq!(held, holds, "{embedded}");
    }

    let without_embed = SettledAnswer {
        folders: vec![root],
        skip_ignored: |path, is_folder| {
            !is_folder && fastgate_base::forbidden(std::path::Path::new(path))
        },
        ..SettledAnswer::default()
    };
    assert!(
        super::holds_answer(
            &files,
            Some(&before),
            || Some(after),
            (&without_embed, &nothing)
        ),
        "non-embedding target keeps ordinary reuse when an ignored private filename appears"
    );
}

/// An ignored folder, such as what the tests of an earlier run left, can hold a file that the answer
/// rests on, unless the project's own rules leave the folder out. Where files are embedded, any file
/// is an input.
#[test]
fn holds_answer_leaves_out_an_ignored_folder_that_the_project_s_rules_name() {
    use crate::language::SettledAnswer;
    use fastgate_cache::files::ignored::Entries;
    use fastgate_workspace::config::FastIgnore;

    let fixture = Fixture::new();
    let root = fixture.root();
    std::fs::create_dir_all(root.join("app/data")).unwrap();
    let rules = [(".fastignore".to_owned(), "data\n".to_owned())];
    let named = FastIgnore::parse(rules.into()).unwrap();
    let left = || Entries::from_paths([("app/data".into(), true)]);
    let watched = |whole: &str| SettledAnswer {
        folders: vec![root.clone()],
        whole: (!whole.is_empty())
            .then(|| root.join(whole))
            .into_iter()
            .collect(),
        ..SettledAnswer::default()
    };
    for (rules, whole, holds) in [
        (&FastIgnore::default(), "", false),
        (&named, "", true),
        (&named, "app/data", false),
    ] {
        let files = fixture.look_without(rules);
        let after = || Some(Arc::new(left()));
        let left_out = |path: &str, folder| files.exclusions().skips(path.as_ref(), folder);
        let answer = (&watched(whole), &left_out as &super::LeftOut<'_>);
        let held = super::holds_answer(&files, Some(&left()), after, answer);
        assert_eq!(held, holds, "{whole:?}");
    }
}
