//! What a row says beside the cases and the files that it rests on, as far as the run knows it.

use super::graph::Held;
use super::told::{Asks, Case};
use super::*;
use crate::contract::BuiltBinary;
use crate::verdict_cache::Mark;
use fastgate_graph::{Name, Print, Proof, RunGraph, Snapshot, Worktree};
use std::path::PathBuf;

/// Lets the target start and end green in a run that asks for all of it. Its build made one program
/// and read nothing beside the checkout.
fn ran(case: &Case) {
    let green = || {
        let mut report = passing_report(&["t.unit"]).targets.remove(0);
        report.binaries = vec![BuiltBinary {
            id: "t".into(),
            path: PathBuf::from("target/debug/deps/t"),
            identity: None,
        }];
        report
    };
    let start = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
    };
    let (state, told) = case.told(Asks::All, green, start);
    assert_ne!(state, VerdictState::Reused);
    assert_eq!(told.graph, Some(Ok(())));
}

impl Held {
    fn worktrees(&mut self) -> Vec<Worktree> {
        self.graph.worktrees().unwrap()
    }

    /// The works that the worktree used last, without what stands for its files.
    fn used(&mut self, worktree: &Worktree) -> Vec<(String, Print)> {
        let used = worktree.used.iter();
        let named = used.map(|(name, work)| (self.graph.text(*name).unwrap(), *work));
        let works = named.filter(|((kind, _), _)| *kind != 8);
        works
            .map(|((_, text), work)| (String::from_utf8(text).unwrap(), work))
            .collect()
    }

    /// The green of `work`, which has one.
    fn green(&mut self, work: Print) -> Proof {
        let known = self.graph.find(&[work]).unwrap().remove(0);
        let mut answers = known.expect("the work").answers(None).to_vec();
        assert_eq!(answers.len(), 1);
        answers.remove(0)
    }

    fn files(&mut self, list: Snapshot) -> BTreeMap<String, Print> {
        let files: Vec<(Name, Print)> = self.graph.contents(list).unwrap();
        let named = files.into_iter().map(|(name, content)| {
            let (_, text) = self.graph.text(name).unwrap();
            (String::from_utf8(text).unwrap(), content)
        });
        named.collect()
    }
}

#[test]
fn a_row_names_its_tools_its_programs_and_the_files_it_ran_over() {
    let case = Case::new();
    ran(&case);
    let mut held = Held::of(&case).unwrap();
    let tree = held.worktrees().remove(0);
    let used = held.used(&tree);
    let [(name, work)] = &used[..] else {
        panic!("one target ran: {used:?}");
    };
    assert_eq!(name, "t.unit");
    let outcome = held.green(*work).outcome;
    let found = held.texts(outcome.found.expect("a list").names);
    assert!(found.contains(&(36, "t".into())), "{found:?}");
    let reads = held.texts(outcome.reads);
    assert!(
        reads
            .iter()
            .any(|(role, text)| *role == 7 && text == "rustc"),
        "{reads:?}"
    );
    assert!(!reads.contains(&(7, "toolchain".into())), "{reads:?}");
    let before = outcome.snapshot.expect("the files");
    assert_eq!(tree.snapshot, before);

    case.checkout.write("read.txt", "another\n");
    ran(&case);
    let mut held = Held::of(&case).unwrap();
    let after = held.worktrees().remove(0).snapshot;
    let (before, after) = (held.files(before), held.files(after));
    assert_ne!(before["read.txt"], after["read.txt"]);
    let same = |(name, content): &(&String, &Print)| before.get(*name) == Some(*content);
    let moved: Vec<_> = after.iter().filter(|file| !same(file)).collect();
    assert_eq!((moved.len(), before.len()), (1, after.len()), "{moved:?}");
}

/// Another worktree takes the pass over. It gets a link to the work, and the result stays as it is.
#[test]
fn a_pass_from_another_worktree_leaves_a_link_to_its_work() {
    let mut case = Case::new();
    ran(&case);
    let mut held = Held::of(&case).unwrap();
    let first = held.worktrees();
    let used = held.used(&first[0]);
    let green = held.green(used[0].1);

    let place = case.checkout.dir.path().join("worktree");
    let add = ["worktree", "add", "-q", "--detach", place.to_str().unwrap()];
    git(&case.checkout.loaded.root, &add);
    case.checkout.loaded = load(&LoadOptions::files_only(Find::Upward(place))).unwrap();
    for _ in 0..2 {
        let (state, _) = case.ended(Asks::All, case.green());
        assert_eq!(state, VerdictState::Reused);
        let mut held = Held::of(&case).unwrap();
        let trees = held.worktrees();
        assert_eq!(trees.len(), 2);
        let second = trees.iter().find(|tree| tree.path != first[0].path);
        let second = second.expect("the new one");
        assert_eq!(held.used(second), used);
        assert!(held.files(second.snapshot).contains_key("read.txt"));
        assert_eq!(held.green(used[0].1), green, "no new age and no new start");
    }
}

#[cfg(all(test, unix))]
mod images {
    use std::os::unix::fs::PermissionsExt;
    fn with_image() -> Checkout {
        let mut checkout = Checkout::new(vec!["service".into(), "ordinary".into()], |_| "note");
        let path = checkout
            .loaded
            .root
            .join(".fastgate/boundaries/service.yaml");
        let source = fs::read_to_string(&path).unwrap();
        let text = source.replace("unit: {", "unit: { container-images: ['db:1'],");
        assert_ne!(text, source);
        fs::write(path, text).unwrap();
        crate::verdict_cache::tests::committed_checkout(&checkout.loaded.root);
        checkout.loaded = load(&checkout.loaded.options).unwrap();
        let client = checkout.dir.path().join("bin/docker");
        fs::write(&client, "#!/bin/sh\necho sha256:B\n").unwrap();
        fs::set_permissions(client, fs::Permissions::from_mode(0o700)).unwrap();
        checkout
    }

    use super::*;

    /// Its ID may be read by anybody, and says which image it was.
    #[test]
    fn a_row_names_the_image_of_its_containers() {
        let checkout = with_image();
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let dir = checkout.claim("images");
        let mut run = checkout.run(&checkout.home, &dir, &languages);
        run.decide_all(&checkout.asked(&checkout.names));
        for name in &checkout.names {
            run.mark(name, Mark::Start);
        }
        let work = run.graph_work("service.unit", &run.pending["service.unit"].choice);
        let finished = run.finish(&passing_report(&checkout.names), Ok(()));
        assert_eq!(finished.notes["service.unit"].told.graph, Some(Ok(())));
        let mut held = Held::at(&checkout.home).expect("a graph");
        let outcome = held.green(work.print()).outcome;
        let detail = outcome.details.iter().find(|(says, _)| *says == 7);
        let (_, facts) = held.graph.detail(detail.expect("the facts").1).unwrap();
        let facts: serde_json::Value = serde_json::from_slice(&facts).unwrap();
        assert_eq!(
            facts["image of docker: db:1"]["is"], "sha256:B",
            "{facts:#}"
        );
        assert!(facts["rustc"]["print"].is_string(), "{facts:#}");
    }
}
