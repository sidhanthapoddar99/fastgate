use super::super::Launcher;
use fastgate_store::logs::TextLog;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const CAP: Duration = Duration::from_secs(30);

fn launcher(root: &Path, wrap: &[String]) -> Launcher {
    let env = BTreeMap::from([("FG_ASKED".to_owned(), "seen".to_owned())]);
    let log = std::fs::File::create(root.join("log")).expect("a log");
    Launcher::with_log(
        root,
        wrap,
        &env,
        PathBuf::from("log"),
        TextLog::new(log),
        None,
    )
}

fn words(text: &[&str]) -> Vec<String> {
    text.iter().map(|word| (*word).to_owned()).collect()
}

#[test]
fn a_question_is_asked_in_the_targets_environment_and_folder() {
    let dir = tempfile::tempdir().expect("a folder");
    let root = fastgate_base::path::canonical(dir.path()).expect("its path");
    let said =
        launcher(&root, &[]).ask_plainly(&words(&["sh", "-c", "echo \"$FG_ASKED\"; pwd -P"]), CAP);
    assert_eq!(said, Some(format!("seen\n{}\n", root.display())));
}

#[test]
fn a_wrapper_or_a_failed_question_leaves_it_to_the_guard() {
    let dir = tempfile::tempdir().expect("a folder");
    let wrapped = launcher(dir.path(), &words(&["env"]));
    assert_eq!(
        wrapped.ask_plainly(&words(&["sh", "-c", "echo yes"]), CAP),
        None
    );
    let failed =
        launcher(dir.path(), &[]).ask_plainly(&words(&["sh", "-c", "echo no; exit 3"]), CAP);
    assert_eq!(failed, None);
    assert_eq!(launcher(dir.path(), &[]).ask_plainly(&[], CAP), None);
}

#[test]
fn an_initial_lookup_without_probes_or_fallback_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let query = crate::language::ToolQuery::new("sh", ["-c", "touch asked"], dir.path());
    assert_eq!(launcher(dir.path(), &[]).ask_with(&query, None, None), None);
    assert!(!dir.path().join("asked").exists());
}
