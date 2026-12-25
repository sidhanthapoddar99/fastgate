//! What a row says beside its files and its cases: facts, the files of the checkout, and a green
//! that waits.

use super::*;
use crate::files::Files;
use fastgate_graph::{Entry, Name, Snapshot, Worktree};
use fastgate_workspace::git::Repo;
use std::collections::BTreeMap;
use std::time::Instant;

pub(super) fn git(root: &Path, args: &[&str]) {
    let ran = fastgate_base::test_git::command(root).args(args).output();
    let ran = ran.expect("git starts");
    let why = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "git {args:?}: {why}");
}

impl Case {
    fn graph(&self) -> Graph {
        Graph::open(&self.graph).expect("the graph")
    }

    /// What the files of the checkout are now, which Git lists.
    pub(super) fn over(&self) -> Over {
        let repo = Repo::open(self.root()).expect("a checkout");
        let index = self.fixture.home.root().join("index");
        let until = Instant::now() + Duration::from_secs(60);
        let files = Files::look(&repo, &index, &Default::default(), until);
        Over::new(self.root(), &Arc::new(files.expect("a look")))
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.root().join(path), text).expect("written");
    }

    /// The only worktree that the graph knows.
    fn worktree(&self) -> Option<Worktree> {
        let mut all = self.graph().worktrees().expect("worktrees");
        let one = all.pop();
        assert!(all.is_empty(), "one checkout is one worktree");
        one
    }

    /// The files of a list, each with what stands for its content.
    fn listed(&self, list: Snapshot) -> BTreeMap<String, Print> {
        let mut graph = self.graph();
        let files = graph.contents(list).expect("a list").into_iter();
        let named = files.map(|(name, content)| {
            let (_, text) = graph.text(name).expect("a name");
            (String::from_utf8(text).expect("text"), content)
        });
        named.collect()
    }

    /// The bytes that the graph takes in memory of what was written so far.
    fn written(&self) -> Vec<u8> {
        let files = fs::read_dir(&self.graph).expect("a folder");
        let files = files.map(|file| file.expect("a file").path());
        let files = files.filter(|path| path.is_file());
        files
            .flat_map(|path| fs::read(path).expect("bytes"))
            .collect()
    }
}

/// The facts of a work with an image, a variable that holds a password and a service.
fn facts(case: &Case, root: &Path) -> Facts {
    let config = root.join("config");
    let config = config.to_str().expect("a path");
    case.fixture.store.graph_facts(
        root,
        [
            ("image of docker: db", RunFact::Open("sha256:abc")),
            ("settings", RunFact::Private(config)),
            ("variables", RunFact::Private("hunter2")),
            (
                "resource db",
                RunFact::Resource {
                    key: "the key's own digest",
                    identity: Some("private-build"),
                    settings: "postgres with hunter2",
                    shared: true,
                },
            ),
        ],
    )
}

#[test]
fn a_row_names_each_fact_and_tells_no_secret() {
    let case = Case::new();
    let facts = facts(&case, case.root());
    let (_, key) = case.work("one");
    let row = Row {
        holds: Things::held(case.root(), &key, (&[], &[]), &facts),
        ..case.row("one", End::Green).with_facts(facts.clone())
    };
    case.keep(1, row);

    let outcome = case.answers("one").remove(0).outcome;
    let mut graph = case.graph();
    let names = graph.entries(outcome.reads).expect("a list").into_iter();
    let named = names.map(|Entry { role, name }| (role, graph.text(name).expect("a name")));
    let named: Vec<_> = named.collect();
    for name in facts.0.keys() {
        let fact = (7, (3, name.clone().into_bytes()));
        assert!(named.contains(&fact), "{name}: {named:?}");
    }
    let detail = outcome.details.iter().find(|(says, _)| *says == 7);
    let (_, said) = graph.detail(detail.expect("the facts").1).expect("bytes");
    let said: serde_json::Value = serde_json::from_slice(&said).expect("JSON");
    assert_eq!(said["image of docker: db"]["is"], "sha256:abc");
    let service = &said["resource db"]["resource"];
    assert_eq!(
        (&service["key"], &service["shared"]),
        (&"the key's own digest".into(), &true.into())
    );
    let written = case.written();
    for secret in ["hunter2", "private-build"] {
        let found = written
            .windows(secret.len())
            .any(|it| it == secret.as_bytes());
        assert!(!found, "{secret} is in the graph");
    }
}

/// The project's own folder in a value counts alike in each of them.
#[test]
fn a_fact_is_the_same_in_every_worktree() {
    let case = Case::new();
    let other = crate::test_temp::tempdir();
    let here = facts(&case, case.root());
    assert_eq!(here, facts(&case, other.path()));
    let another = [("variables", RunFact::Private("hunter3"))];
    let another = case.fixture.store.graph_facts(case.root(), another);
    assert_ne!(here.0["variables"], another.0["variables"]);
}

#[test]
fn a_row_says_what_the_files_were_and_a_list_holds_only_what_moved() {
    let case = Case::new();
    git(case.root(), &["init", "-q"]);
    for name in ["edited", "removed", "kept"] {
        case.write(name, "1");
    }
    let ran = |number: u64, text: &str| {
        // It writes `read.txt`, which is listed too.
        let row = case.row(text, End::Green);
        let over = case.over();
        let work = row.work().clone();
        let run = case.run(number);
        run.start(&work);
        let written = run.finish(vec![row.over(over.clone())]);
        assert_eq!(written[0].kept, Ok(()));
        run.here(over, vec![work]);
        let list = case.answers(text).pop().expect("a green").outcome.snapshot;
        let tree = case.worktree().expect("a worktree");
        assert_eq!(list, Some(tree.snapshot));
        tree.snapshot
    };
    let first = ran(1, "one");
    let before = case.listed(first);
    let names: Vec<&str> = before.keys().map(String::as_str).collect();
    assert_eq!(names, ["edited", "kept", "read.txt", "removed"]);
    assert_eq!(ran(2, "one"), first, "nothing moved");

    case.write("edited", "2");
    case.write("new", "1");
    fs::remove_file(case.root().join("removed")).expect("removed");
    let second = ran(3, "one");
    let after = case.listed(second);
    let names: Vec<&str> = after.keys().map(String::as_str).collect();
    assert_eq!(names, ["edited", "kept", "new", "read.txt"]);
    assert_ne!(before["edited"], after["edited"]);
    assert_eq!(before["kept"], after["kept"]);
    assert_eq!(case.listed(first), before, "the older list stays");
}

#[test]
fn a_file_that_was_not_read_stays_in_the_list_as_it_was() {
    let case = Case::new();
    git(case.root(), &["init", "-q"]);
    for name in ["edited", "kept", "removed", "unread"] {
        case.write(name, name);
    }
    let row = case.row("one", End::Green);
    case.keep(1, row.over(case.over()));
    let list = case.answers("one").remove(0).outcome.snapshot;
    let files = case.graph().contents(list.expect("a list")).expect("files");
    let mut graph = case.graph();
    let [edited, kept, removed, unread] = ["edited", "kept", "removed", "unread"].map(|name| {
        let is = |(file, _): &&(Name, Print)| graph.text(*file).unwrap().1 == name.as_bytes();
        *files.iter().find(is).expect("listed")
    });
    let old = [edited, kept, removed, unread].into_iter().collect();
    let now = vec![
        (edited.0, Some(kept.1)),
        (kept.0, Some(kept.1)),
        (unread.0, None),
    ];
    let moved = super::super::keeper::worktree::moved(&old, now);
    assert_eq!(moved, [(edited.0, kept.1), (removed.0, Print::ABSENT)]);
}

/// A run that starts nothing says which work it took over, and says it once.
#[test]
fn a_result_that_was_taken_over_leaves_a_link_and_no_new_age() {
    let case = Case::new();
    git(case.root(), &["init", "-q"]);
    let took = |text: &str| {
        let (work, _) = case.work(text);
        case.run(9).here(case.over(), vec![work.clone()]);
        work.print()
    };
    let nowhere = case.beside(Duration::from_secs(60), |of| {
        assert_eq!(of, Folder::IfThere, "it makes no graph");
        Ok(None)
    });
    nowhere.here(case.over(), vec![case.work("one").0]);
    assert_eq!(case.said(), [""; 0]);
    case.ran(1, "one", End::Green).expect("a row");
    let green = case.answers("one");
    took("unknown to the graph");
    assert_eq!(case.worktree(), None);

    let work = took("one");
    let worktree = case.worktree().expect("a worktree");
    assert!(worktree.used.iter().any(|(_, used)| *used == work));
    assert_eq!(case.answers("one"), green, "the result is as old as before");
    let before = case.written();
    took("one");
    assert_eq!(case.written(), before, "it stands there already");

    case.ran(2, "two", End::Green).expect("a row");
    let work = took("two");
    let used = case.worktree().expect("the worktree").used;
    assert!(used.iter().any(|(_, used)| *used == work));
}

#[test]
fn a_green_that_waits_answers_only_after_its_word() {
    let case = Case::new();
    let waiting = |number: u64, end: End| {
        let run = case.run(number);
        let row = case.row("one", end).waits();
        run.start(&row.work);
        let written = run.finish(vec![row]).remove(0);
        (written.kept, written.waiting)
    };
    let (kept, word) = waiting(1, End::Green);
    assert!(kept.is_err(), "nobody knows yet how its service ends");
    assert!(case.answers("one").is_empty());
    let known = case.known("one").expect("the work");
    assert_eq!(known.open, [], "it holds nobody up");
    let word = word.expect("bytes for the owner");
    case.run(1).word(word.clone());
    let answers = case.answers("one");
    assert_eq!(answers.len(), 1);

    // It failed elsewhere while it waited, and a failure waits for nobody.
    let (_, late) = waiting(2, End::Green);
    let (kept, none) = waiting(3, End::Red);
    assert_eq!((kept, none), (Ok(()), None));
    case.run(2).word(late.expect("bytes for the owner"));
    case.run(1).word(word);
    assert!(case.answers("one").is_empty());
    assert_eq!(case.said(), [""; 0]);
}

/// Nobody can say what the numbers in it mean now.
#[test]
fn a_word_for_a_graph_that_is_gone_changes_nothing() {
    let case = Case::new();
    let run = case.run(1);
    let row = case.row("one", End::Green).waits();
    run.start(&row.work);
    let word = run.finish(vec![row]).remove(0).waiting.expect("bytes");
    let graph = case.graph().begin_anew(Duration::ZERO).expect("an answer");
    drop(graph.expect("a new graph"));
    case.run(1).word(word);
    assert_eq!(case.known("one"), None);
    case.ran(2, "one", End::Green).expect("the graph goes on");
}
