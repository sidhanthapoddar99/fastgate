use super::{APP, Sample, app_with, code, fifo, fixture, guard_off, statuses};
use crate::common::busy::until_beside;
use crate::common::kinds::kind;
use crate::common::{LIGHT_JOBS, interrupt, write_script};
use fastgate_queue::{Store, store::Scan};
use fastgate_schedule::model::Lease;
use fastgate_schedule::{Class, Priority};
use serde_json::Value;
use std::{
    fs,
    os::unix::{fs::DirBuilderExt, process::ExitStatusExt},
    path::Path,
    process::{Command, Output},
};

/// What a run says that needs the checkout alone while another one uses it.
pub(super) const WAITS: &str = "another run uses this checkout";

fn gate_command(sample: &Sample) -> Command {
    let mut command = sample.command();
    command
        .args(["run", "--json"])
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1);
    command
}

fn store(sample: &Sample) -> Store {
    interrupt::active_store(&sample.runtime().join("fastgate/queue"))
}

fn sole_root(scan: &Scan, class: Class, label: &str) -> Lease {
    let mut roots = scan
        .leases
        .iter()
        .filter(|live| live.lease.ticket.parent.is_none());
    let root = &roots.next().expect("a machine grant is active").lease;
    assert!(
        roots.next().is_none(),
        "only one outer grant can charge the machine"
    );
    assert_eq!(root.ticket.who.class, class);
    assert_eq!(root.ticket.who.target, label);
    root.clone()
}

fn interrupted(out: &Output) -> Value {
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(out), 130, "{doc}");
    assert_eq!(
        statuses(&doc),
        ["passed", "passed", "interrupted", "not_run"]
    );
    doc
}

fn pause_native_and_test(sample: &Sample) {
    let root = sample.dir.path();
    for name in ["native", "test"] {
        fifo(&root.join(format!(".git/{name}.release")));
    }
    let tsc = fs::read_to_string(root.join("app/tsc")).unwrap().replace(
        "echo check >>",
        "touch \"$top/.git/native.ready\"; cat \"$top/.git/native.release\"; echo check >>",
    );
    fs::write(root.join("app/tsc"), tsc).unwrap();
    let waits = app_with("touch .git/test.ready; cat .git/test.release");
    sample.write(APP, &waits);
}

#[test]
fn the_gate_keeps_one_machine_grant_during_test_work() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    pause_native_and_test(&sample);
    let mut observed = None;
    let mut command = gate_command(&sample);
    command.args(["--max-threads", "1", "--max-memory", "384MiB"]);
    let out = interrupt::interrupt_after_inspecting_barrier(
        &mut command,
        &root.join(".git/native.ready"),
        |child| {
            let store = store(&sample);
            let grant = sole_root(&store.scan().unwrap(), Class::Suite, "run:kinds");
            assert_gate_cap(&store, &grant);
            fs::write(root.join(".git/native.release"), []).unwrap();
            until_beside(child, "the test to run", || {
                root.join(".git/test.ready").exists()
            });
            let scan = store.scan().unwrap();
            let test_grant = sole_root(&scan, Class::Suite, "run:kinds");
            assert_eq!(
                test_grant.ticket.registration(),
                grant.ticket.registration()
            );
            assert_eq!(
                scan.leases
                    .iter()
                    .filter(|live| live.lease.grant.threads != 0)
                    .count(),
                1
            );
            observed = Some(grant.ticket.run);
        },
    );
    let doc = interrupted(&out);
    let grant = observed.unwrap();
    assert_eq!(kind(&doc, "lint")["lease"], grant.as_str());
    assert_eq!(kind(&doc, "types")["lease"], grant.as_str());
    assert_eq!(doc["lease"], grant.as_str());
    assert!(store(&sample).scan().unwrap().leases.is_empty());
}

fn assert_gate_cap(store: &Store, lease: &Lease) {
    let memory = 384 << 20;
    assert_eq!(lease.ticket.who.priority, Priority::Normal);
    assert_eq!(lease.ticket.checkout_cap.threads, Some(1));
    assert_eq!(lease.ticket.checkout_cap.memory, Some(memory));
    assert_eq!(lease.grant.threads, 1);
    assert!(lease.grant.memory <= memory);
    let record = store.launch_record(lease.run()).unwrap().unwrap();
    let slice = record.slice_dir.expect("the gate owns a slice");
    let read = |name| -> u64 {
        fs::read_to_string(slice.join(name))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    };
    let hard = read("memory.max");
    let high = read("memory.high");
    assert!((hard * 89 / 100..=hard * 9 / 10).contains(&high));
    assert_eq!(hard, lease.grant.memory);
    assert_eq!(read("memory.swap.max"), 0);
}

/// A `PATH` whose `git` writes each call's arguments as one line of `calls/git.calls`, makes the
/// edit that [`edit_at`] planned for that call, then runs the real git.
pub(crate) fn recording_git(calls: &Path) -> String {
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|folder| folder.join("git"))
        .find(|path| path.is_file())
        .expect("a git on PATH");
    let log = calls.join("git.calls").display().to_string();
    let (at, edit) = (calls.join("at"), calls.join("edit"));
    let (at, edit) = (at.display(), edit.display());
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\n\
         if [ -e '{at}' ] && [ \"$(wc -l < '{log}')\" -ge \"$(cat '{at}')\" ] && mv '{at}' '{at}.done'\n\
         then sh '{edit}'; fi 2>/dev/null\n\
         exec '{}' \"$@\"\n",
        real.display()
    );
    let git = calls.join("git");
    write_script(&git, &script);
    let path = std::env::var("PATH").unwrap_or_default();
    format!("{}:{path}", calls.display())
}

/// Forgets the recorded calls and has the shell words `edit` run once, just before call `nth` of the
/// next ones, counted from 1.
pub(crate) fn edit_at(calls: &Path, nth: usize, edit: &str) {
    fs::write(calls.join("git.calls"), "").unwrap();
    fs::write(calls.join("edit"), edit).unwrap();
    fs::write(calls.join("at"), nth.to_string()).unwrap();
}

/// Each recorded call's arguments, past `-C <folder>`.
pub(crate) fn git_calls(calls: &Path) -> Vec<String> {
    fs::read_to_string(calls.join("git.calls"))
        .unwrap_or_default()
        .lines()
        .map(|line| match line.strip_prefix("-C ") {
            Some(rest) => rest.split_once(' ').map_or("", |(_, args)| args).to_owned(),
            None => line.to_owned(),
        })
        .collect()
}

/// Only config discovery may list paths before admission. Pin the exact
/// pathspec so a scan for selection cannot hide among the config calls.
const IGNORE_CONFIG: &str = "ls-files -t -z --cached -- :(glob)**/.fastignore";
const SELECTING: [&str; 5] = ["merge-base", "diff", "ls-files", "status", "cat-file"];

/// The Git command a recorded call runs, past options such as `-c <name>=<value>`.
fn subcommand(call: &str) -> &str {
    let mut words = call.split_whitespace();
    while let Some(word) = words.next() {
        match word {
            "-c" => {
                let _value = words.next();
            }
            option if option.starts_with('-') => {}
            command => return command,
        }
    }
    ""
}

/// It waits without a selection, which an edit would make old, and a stop ends the wait.
#[test]
fn a_second_gate_waits_for_the_first_before_it_runs_any_git_selection() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    pause_native_and_test(&sample);
    let mut seconds = Vec::new();
    let out = interrupt::interrupt_after_inspecting_barrier(
        &mut gate_command(&sample),
        &root.join(".git/native.ready"),
        |child| {
            for mode in ["--delta=HEAD", "--all"] {
                let calls = tempfile::tempdir().unwrap();
                let told = calls.path().join("told");
                let mut second = sample.command();
                second
                    .args(["run", mode, "--json"])
                    .env("PATH", recording_git(calls.path()))
                    .stderr(fs::File::create(&told).unwrap());
                let waits = || fs::read_to_string(&told).unwrap().contains(WAITS);
                let second = interrupt::interrupt_when(&mut second, waits);
                seconds.push((mode, second, git_calls(calls.path())));
            }
            fs::write(root.join(".git/native.release"), []).unwrap();
            until_beside(child, "the test to run", || {
                root.join(".git/test.ready").exists()
            });
        },
    );
    interrupted(&out);
    assert!(store(&sample).scan().unwrap().leases.is_empty());
    for (mode, second, calls) in seconds {
        assert!(!calls.is_empty(), "{mode}: the recording git was not used");
        assert!(
            !calls
                .iter()
                .any(|call| call != IGNORE_CONFIG && SELECTING.contains(&subcommand(call))),
            "{mode}: a selection ran before the lock: {calls:#?}"
        );
        // It has started nothing yet, so the signal itself ends it.
        assert_eq!(second.status.signal(), Some(2), "{mode}: {second:?}");
    }
}

#[test]
fn interrupting_admission_releases_the_checkout_and_the_waiting_ticket() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    // The peer holds the one thread there is, so the gate waits.
    sample.machine("cpu=1 memory=1GiB");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(sample.runtime().join("fastgate"))
        .unwrap();
    let peer = fixture();
    let root = peer.dir.path();
    fifo(&root.join(".git/release"));
    let mut command = sample.command();
    command.current_dir(root).args([
        "queue",
        "exec",
        "--json",
        "--target",
        "peer",
        "--threads",
        "1",
        "--memory",
        "64MiB",
        "--",
        "sh",
        "-ec",
        "touch .git/ready; exec cat .git/release",
    ]);
    let out = interrupt::interrupt_after_inspecting_barrier(
        &mut command,
        &root.join(".git/ready"),
        |_| {
            interrupt_waiting_gate(&sample);
        },
    );
    assert_eq!(code(&out), 130);
    let scan = store(&sample).scan().unwrap();
    assert!(scan.tickets.is_empty());
    assert!(scan.leases.is_empty());
}

fn interrupt_waiting_gate(sample: &Sample) {
    let root = sample.dir.path();
    let lock = root.join(".git/fastgate-checkout.lock");
    let out =
        interrupt::interrupt_after_inspecting_barrier(&mut gate_command(sample), &lock, |child| {
            until_beside(child, "the gate to ask for its grant", || {
                store(sample).scan().unwrap().tickets.iter().any(|ticket| {
                    ticket.who.target == "run:kinds" && ticket.who.class == Class::Suite
                })
            });
            sole_root(&store(sample).scan().unwrap(), Class::Suite, "peer");
            let file = fs::File::options()
                .read(true)
                .write(true)
                .open(&lock)
                .unwrap();
            assert!(matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
        });
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 130, "{doc}");
    assert_eq!(
        statuses(&doc),
        ["interrupted", "not_run", "not_run", "not_run"]
    );
    assert!(doc["lease"].is_null(), "{doc}");
    let scan = store(sample).scan().unwrap();
    assert!(scan.tickets.is_empty());
    sole_root(&scan, Class::Suite, "peer");
    let file = fs::File::options()
        .read(true)
        .write(true)
        .open(lock)
        .unwrap();
    file.try_lock().expect("the whole-ladder lock retired");
}
