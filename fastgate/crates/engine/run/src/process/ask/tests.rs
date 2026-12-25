use super::super::Launcher;
use super::Said;
use fastgate_store::logs::TextLog;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

const CAP: Duration = Duration::from_secs(30);

fn launcher(root: &Path, wrap: &[String]) -> Launcher {
    let env = BTreeMap::from([("FG_ASKED".to_owned(), "seen".to_owned())]);
    let path = root.join("log");
    let log = std::fs::File::create(&path).expect("a log");
    Launcher::with_log(root, wrap, &env, path, TextLog::new(log), None)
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

/// The plain child and the guard give one answer in one form, and only the guard tells how a
/// question failed.
#[test]
fn a_question_that_no_plain_child_answers_goes_to_the_guard() {
    if crate::test_process::reran() {
        return;
    }
    let _adopting = fastgate_exec::process::owned::adopt_orphans().expect("the reaper");
    let dir = tempfile::tempdir().expect("a folder");
    fastgate_exec::process::owned::own_scratch(dir.path());
    let said = |printed: &str, exit| Said {
        printed: printed.to_owned(),
        exit: Some(exit),
    };
    let asked = [
        words(&["sh", "-c", "printf '%s\\n\\nend' \"$FG_ASKED\""]),
        words(&["sh", "-c", "echo no; exit 3"]),
    ];
    let expected = [said("seen\n\nend\n", 0), said("no\n", 3)];
    for wrap in [&[][..], &["env"]] {
        let launcher = launcher(dir.path(), &words(wrap));
        let each = launcher.ask_each(&asked, CAP).into_iter();
        let each: Vec<Said> = each.map(|said| said.expect("it starts")).collect();
        assert_eq!(each, expected, "{wrap:?}");
        let one = launcher.ask(&asked[0], CAP).expect("it starts");
        assert_eq!(one, expected[0], "{wrap:?}");
        assert!(launcher.finish().faults.is_empty(), "{wrap:?}");
    }
}
