//! A cached run asks Git where the checkout is once in each process that only starts or
//! coordinates. The process that runs a target asks once more for each of its two decisions,
//! whose check that the checkout did not move must read it again; its verdict cache uses the
//! process's own open. No process asks for the common folder on its own.

use super::*;
use std::collections::BTreeMap;

/// Each fastgate process's `git -C` calls, by the process that started them.
pub(super) fn calls_by_process(log: &Path) -> BTreeMap<String, Vec<String>> {
    let mut by_process = BTreeMap::<String, Vec<String>>::new();
    for line in fs::read_to_string(log).unwrap_or_default().lines() {
        let (process, call) = line.split_once(' ').unwrap();
        by_process
            .entry(process.to_owned())
            .or_default()
            .push(call.to_owned());
    }
    by_process
}

/// Checks one run's calls against each process's budget: a process that lists files runs a
/// target and may open the checkout 3 times; any other process may open it once.
fn assert_budgets(run: &str, log: &Path) {
    let by_process = calls_by_process(log);
    assert!(!by_process.is_empty(), "{run}: no git call was logged");
    assert!(
        by_process
            .values()
            .any(|calls| calls.iter().any(|call| call.contains(" ls-files "))),
        "{run}: no process ran the target: {by_process:#?}"
    );
    for (process, calls) in &by_process {
        let opens = calls
            .iter()
            .filter(|call| call.contains(" rev-parse --is-inside-work-tree"))
            .count();
        let leaf = calls.iter().any(|call| call.contains(" ls-files "));
        let budget = if leaf { 3 } else { 1 };
        assert!(
            opens <= budget,
            "{run}: process {process} opened the checkout {opens} times, over its {budget}: {calls:#?}"
        );
        assert!(
            !calls
                .iter()
                .any(|call| call.contains(" rev-parse --path-format=absolute --git-common-dir")),
            "{run}: process {process} asked for the common folder alone: {calls:#?}"
        );
    }
}

/// Puts `script` as the `git` that comes first on the search path of `f`, and gives its folder. In
/// the script, `GIT` stands for the real one and `BIN` for that folder.
fn stand_in_git(f: &mut Fixture, script: &str) -> tempfile::TempDir {
    let bin = tempfile::tempdir().unwrap();
    let git = FIXTURE_PATH
        .split(':')
        .map(|dir| Path::new(dir).join("git"))
        .find(|path| path.is_file())
        .expect("git on the fixture path");
    let quoted = |path: &Path| format!("'{}'", path.display());
    let script = script
        .replace("BIN", &quoted(bin.path()))
        .replace("GIT", &quoted(&git));
    write_script(&bin.path().join("git"), &script);
    f.search = format!("{}:{FIXTURE_PATH}", bin.path().display()).into();
    bin
}

/// Puts a `git` first on the search path of `f` that logs each call of fastgate's own, and gives
/// its folder and the log.
pub(super) fn log_git(f: &mut Fixture) -> (tempfile::TempDir, std::path::PathBuf) {
    // The reporter's own `git rev-parse` has no `-C`, so only fastgate's calls are logged.
    let script = r#"#!/bin/sh
case "$1" in -C) printf '%s %s\n' "$PPID" "$*" >> BIN/calls ;; esac
exec GIT "$@"
"#;
    let bin = stand_in_git(f, script);
    let log = bin.path().join("calls");
    (bin, log)
}

fn reads_head() -> Fixture {
    let f = Fixture::new();
    let reporter = REPORTER.replace("set -eu", "set -eu\ngit rev-parse HEAD >/dev/null");
    write_script(&f.root().join("reporter"), &reporter);
    f
}

#[test]
fn why_names_git_after_an_empty_commit_between_runs() {
    let f = reads_head();
    f.run("one");
    f.git(&["commit", "--allow-empty", "-qm", "Move HEAD"]);
    f.run("one");
    let out = f.invoke(&["why", CHECK, "--json"], "one");
    let doc = crate::common::assert_json_exit(&out, 0);
    let why = doc["explanation"]["cache"]["why"].as_str().unwrap();
    assert!(why.contains("Git") && !why.contains("toolchain"), "{why}");
}

#[test]
fn a_new_tag_during_a_command_that_reads_head_names_git() {
    let f = reads_head();
    let report = f.run_held(|f| f.git(&["tag", "new-tag"]));
    let why = report["targets"][0]["cache"]["why"].as_str().unwrap();
    assert!(why.contains("Git") && !stored(&report), "{why}");
}

#[test]
fn a_cached_run_opens_its_checkout_once_per_process_and_decision() {
    let mut f = Fixture::new();
    let (_bin, log) = log_git(&mut f);
    f.run("one");
    assert_budgets("fresh run", &log);
    fs::remove_file(&log).unwrap();
    f.assert_reused();
    assert_budgets("reused run", &log);
}

/// Two of fastgate's questions to Git that do not need each other run at once, however long each
/// takes. This `git` holds one until the other has begun, and logs how each meeting went.
#[test]
fn an_unchanged_run_asks_git_side_by_side() {
    let mut f = Fixture::new();
    let script = r#"#!/bin/sh
[ -f BIN/on ] || exec GIT "$@"
cd BIN || exit 9
begins() { echo x >> "$1"; }
count() { if [ -f "$1" ]; then wc -l < "$1"; else echo 0; fi; }
meets() {
    n=$(count "$1")
    for _ in $(seq 500); do
        [ "$(count "$2")" -ge "$n" ] && { echo "$1 $n met $2" >> meetings; return; }
        sleep 0.01
    done
    echo "$1 $n waited in vain for $2" >> meetings
}
case " $* " in
    *" ls-files -t "*) begins rules; [ "$(count rules)" -gt 1 ] || meets rules list ;;
    *" --stage "*) begins list; meets list ignored ;;
    *" --ignored "*) begins ignored ;;
esac
cd "$OLDPWD" && exec GIT "$@"
"#;
    let bin = stand_in_git(&mut f, script);
    f.prime();
    fs::write(bin.path().join("on"), "").unwrap();
    f.assert_reused();
    let met = fs::read_to_string(bin.path().join("meetings")).unwrap();
    let mut met: Vec<&str> = met.lines().collect();
    met.sort_unstable();
    let both = [
        "list 1 met ignored",
        "list 2 met ignored",
        "rules 1 met list",
    ];
    assert_eq!(met, both);
}

/// The first look may start from answers that Git gave before it, so the second look asks again.
/// Here an edit comes in the moment after the first answer to one of the questions, once for each
/// kind of edit, and no old pass answers it.
#[test]
fn an_edit_right_after_gits_first_answer_is_seen() {
    let edits = [
        (
            "list",
            "a new file",
            "echo 'select 2;' > migrations/002.sql",
        ),
        ("list", "an edit", "echo 'select 3;' > migrations/001.sql"),
        ("list", "a removal", "rm shared.in"),
        ("list", "a new ignored file", "echo x > gen/new.txt"),
        ("ignored", "a new ignored file", "echo x > gen/new.txt"),
        (
            "ignored",
            "a new ignored folder",
            "mkdir gen/more; echo x > gen/more/new.txt",
        ),
        (
            "ignored",
            "the first ignored file",
            "mkdir logs; echo x > logs/new.txt",
        ),
        (
            "ignored",
            "a file that is ignored no more",
            "echo > .gitignore",
        ),
        (
            "rules",
            "a new .fastignore",
            "echo 001.sql > migrations/.fastignore",
        ),
        (
            "rules",
            "one in a new folder",
            "mkdir migrations/a; echo x > migrations/a/.fastignore",
        ),
        ("rules", "one that a branch brings", "git switch -q other"),
        ("list", "one that a branch brings", "git switch -q other"),
        ("ignored", "one that a branch brings", "git switch -q other"),
    ];
    let asks = r#"#!/bin/sh
case " $* " in
    *" ls-files -t "*) question=BIN/rules ;;
    *" --stage "*) question=BIN/list ;;
    *" --ignored "*) question=BIN/ignored ;;
    *) exec GIT "$@" ;;
esac
GIT "$@"
code=$?
mv "$question" BIN/edit 2> /dev/null && (cd 'ROOT' && . BIN/edit)
exit $code
"#;
    for (question, edit, script) in edits {
        let mut f = Fixture::new();
        f.configure(&CONFIG.replace("'migrations/**'", "'migrations/**', 'gen/**', 'logs/**'"));
        f.write(".gitignore", "/gen/\n/logs/\n/node_modules/\n");
        f.write("gen/old.txt", "");
        f.commit_inputs();
        f.git(&["switch", "-q", "-c", "other"]);
        f.write("migrations/.fastignore", "001.sql\n");
        f.commit_inputs();
        f.git(&["switch", "-q", "-"]);

        let asks = asks.replace("ROOT", &f.root().display().to_string());
        let bin = stand_in_git(&mut f, &asks);
        let after = bin.path().join(question);
        f.prime();
        fs::write(&after, script).unwrap();
        let before = f.count();
        let out = f.invoke(&["run", "--cache", "--json", CHECK], "one");
        assert!(
            !after.exists(),
            "{edit}: Git was not asked for the {question}"
        );
        // A branch that changes the config under the run can also stop it, with no answer.
        let answered = f.count() == before && code(&out) == 0;
        assert!(!answered, "{edit} after the {question}: {}", stdout(&out));
    }
}
