//! The broker is asked once per database in each round of looks at the checkout, and again in the
//! next round even when the checkout's files did not change, because what answers may have.

use super::super::Answers;
use crate::database::{Databases, Session};
use fastgate_base::env::LaunchEnv;
use fastgate_cache::files::Files;
use fastgate_store::Home;
use fastgate_workspace::git::Repo;
use std::collections::BTreeSet;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A broker whose answer the test changes, and that counts how often it is asked.
#[derive(Default)]
struct Counting {
    asked: AtomicUsize,
    answer: Mutex<String>,
}

impl Counting {
    fn answers(&self, answer: &str) {
        *self.answer.lock().unwrap() = answer.to_owned();
    }
}

impl Databases for Counting {
    fn state(&self, _: &str) -> Result<String, String> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        Ok(self.answer.lock().unwrap().clone())
    }

    fn open(&self, _: &str, _: &LaunchEnv, _: Instant) -> fastgate_diag::Result<Arc<dyn Session>> {
        unreachable!("a key never opens a session")
    }
}

/// One look at a checkout of one tracked file, which every round below shares.
fn look(dir: &std::path::Path) -> Arc<Files> {
    let root = dir.join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("m.sql"), "-- one\n").unwrap();
    let path = std::env::var("PATH").unwrap_or_default();
    for args in [&["init", "-q"][..], &["add", "--", "."]] {
        let mut git = Command::new("git");
        git.args(args)
            .current_dir(&root)
            .env_clear()
            .env("PATH", &path);
        assert!(git.status().unwrap().success());
    }
    let repo = Repo::open(&root).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    let files = Files::look(&repo, &dir.join("index"), &BTreeSet::new(), until);
    Arc::new(files.unwrap())
}

#[test]
fn each_round_asks_the_broker_once_and_the_next_round_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    let keys = Home::fixture(dir.path().join("home")).case_keys().unwrap();
    let mut answers = Answers::new(keys);
    let files = look(dir.path());
    let broker = Counting::default();
    let state = |answers: &Answers| answers.database_state("d", &files, Some(&broker));
    type Begin = fn(&mut Answers);
    let rounds: [(&str, Begin); 4] = [
        ("the lookup", |_| {}),
        ("a confirmation", Answers::begin_confirmation),
        ("a failed confirmation", Answers::discard_confirmation),
        ("the publication", Answers::next_phase),
    ];
    for (round, (what, begin)) in rounds.into_iter().enumerate() {
        begin(&mut answers);
        broker.answers(what);
        // Two targets that name one database.
        for _ in 0..2 {
            assert_eq!(state(&answers).as_deref(), Ok(what), "{what}");
        }
        assert_eq!(broker.asked.load(Ordering::Relaxed), round + 1, "{what}");
    }
}
