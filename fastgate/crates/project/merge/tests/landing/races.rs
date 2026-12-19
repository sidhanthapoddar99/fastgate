//! What another process does while a landing waits or gates. Each case holds a checkout's lock or
//! acts inside the gate, at the moment a real run or person could, and checks every ref after.

use crate::fixture::{Repo, git, refused};
use fastgate_merge::{Driver, Ended, GateVerdict, Request, Stop, merge};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

/// A gate that a test scripts: it gets the checkout and the commit, and answers.
type OnGate = Box<dyn FnMut(&Path, &str) -> GateVerdict + Send>;

/// A driver that sends each line it says, runs `on_gate` as its gate, and stops when asked.
struct Scripted {
    said: std::sync::mpsc::Sender<String>,
    on_gate: OnGate,
    stop: std::sync::Arc<AtomicBool>,
}

impl Driver for Scripted {
    fn say(&mut self, line: &str) {
        let _ = self.said.send(line.to_owned());
    }

    fn gate(&mut self, checkout: &Path, commit: &str) -> GateVerdict {
        (self.on_gate)(checkout, commit)
    }

    fn interrupted(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

/// Starts `request` on a thread with `on_gate` as its gate. The receiver hears each line it says.
fn start(
    request: Request,
    on_gate: impl FnMut(&Path, &str) -> GateVerdict + Send + 'static,
) -> (
    std::thread::JoinHandle<Ended>,
    Receiver<String>,
    std::sync::Arc<AtomicBool>,
) {
    let (said, heard) = channel();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let mut driver = Scripted {
        said,
        on_gate: Box::new(on_gate),
        stop: stop.clone(),
    };
    let handle = std::thread::spawn(move || merge(&request, &mut driver));
    (handle, heard, stop)
}

/// Waits until the landing says it waits for a checkout's run.
fn waiting(heard: &Receiver<String>) {
    loop {
        let line = heard.recv().expect("the landing ended before it waited");
        if line.starts_with("waiting for the run in") {
            return;
        }
    }
}

fn passing(_: &Path, _: &str) -> GateVerdict {
    GateVerdict::Passed
}

/// `feature` one commit ahead in the slot, and `main` one commit ahead in its own checkout.
fn diverged(repo: &Repo) -> (String, String) {
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let base = repo.commit_in(&repo.main, "other.txt", "main's\n", "main moves");
    (tip, base)
}

#[test]
fn a_branch_switch_while_the_merge_waits_moves_no_other_branch() {
    let repo = Repo::new();
    let (tip, base) = diverged(&repo);
    git(&repo.main, &["checkout", "-q", "--detach"]);
    let held = repo.hold(&repo.slot);
    let (handle, heard, _) = start(repo.request("feature"), |_, _| GateVerdict::Failed);
    waiting(&heard);
    git(&repo.slot, &["switch", "-q", "main"]);
    drop(held);
    let ended = handle.join().unwrap();
    assert!(ended.stop.is_some(), "it must not go on");
    assert_eq!(
        repo.tip("main"),
        base,
        "main never moves before a green gate"
    );
    assert_eq!(repo.tip("feature"), tip);
}

#[test]
fn an_edit_made_while_the_merge_waits_is_never_committed() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let mut request = repo.request("feature");
    request.version = vec!["true".to_owned()];
    let held = repo.hold(&repo.slot);
    let (handle, heard, _) = start(request, passing);
    waiting(&heard);
    std::fs::write(repo.slot.join("shared.txt"), "an edit in progress\n").unwrap();
    drop(held);
    let ended = handle.join().unwrap();
    assert_eq!(refused(&ended), "FG3021");
    assert_eq!(repo.tip("feature"), tip, "the edit stays uncommitted");
    assert_eq!(repo.tip("main"), repo.tip_in(&repo.main));
    assert!(ended.report.landed.is_none());
}

#[test]
fn an_interrupt_while_the_merge_waits_writes_nothing() {
    let repo = Repo::new();
    let (tip, base) = diverged(&repo);
    let held = repo.hold(&repo.slot);
    let (handle, heard, stop) = start(repo.request("feature"), passing);
    waiting(&heard);
    stop.store(true, Ordering::SeqCst);
    drop(held);
    let ended = handle.join().unwrap();
    assert!(
        matches!(ended.stop, Some(Stop::Interrupted { .. })),
        "{:?}",
        ended.stop
    );
    assert_eq!((repo.tip("feature"), repo.tip("main")), (tip.clone(), base));
    assert_eq!(repo.tip_in(&repo.slot), tip, "the slot did not move");
}

#[test]
fn a_receiving_checkout_that_switches_branch_moves_only_the_receiving_branch() {
    let repo = Repo::new();
    let (_, base) = diverged(&repo);
    let main = repo.main.clone();
    let (handle, _, _) = start(repo.request("feature"), move |_, _| {
        git(&main, &["switch", "-q", "-c", "other"]);
        GateVerdict::Passed
    });
    let ended = handle.join().unwrap();
    assert_eq!(
        repo.tip("other"),
        base,
        "a branch the merge never named stays"
    );
    if let Some(landed) = &ended.report.landed {
        assert_eq!(&repo.tip("main"), landed);
    } else {
        assert_eq!(repo.tip("main"), base);
    }
}

#[test]
fn a_receiving_branch_moved_past_the_candidate_is_refused() {
    let repo = Repo::new();
    diverged(&repo);
    let main = repo.main.clone();
    let (handle, _, _) = start(repo.request("feature"), move |_, commit| {
        git(&main, &["merge", "-q", "--ff-only", commit]);
        std::fs::write(main.join("later.txt"), "later\n").unwrap();
        git(&main, &["add", "later.txt"]);
        git(&main, &["commit", "-q", "-m", "a later commit"]);
        GateVerdict::Passed
    });
    let ended = handle.join().unwrap();
    assert_eq!(refused(&ended), "FG3023");
    assert!(ended.report.landed.is_none(), "{:?}", ended.report);
}

#[test]
fn a_receiving_branch_checked_out_during_the_gate_gets_its_files() {
    let repo = Repo::new();
    diverged(&repo);
    git(&repo.main, &["checkout", "-q", "--detach"]);
    let main = repo.main.clone();
    let (handle, _, _) = start(repo.request("feature"), move |_, _| {
        git(&main, &["switch", "-q", "main"]);
        GateVerdict::Passed
    });
    let ended = handle.join().unwrap();
    let landed = ended.report.landed.clone().expect("it lands");
    assert_eq!(repo.tip("main"), landed);
    assert!(repo.clean(&repo.main), "{}", git(&repo.main, &["status"]));
    assert!(repo.main.join("feature.txt").exists());
}

#[test]
fn a_squash_merge_option_cannot_fake_a_landing() {
    let repo = Repo::new();
    diverged(&repo);
    git(
        &repo.main,
        &["config", "branch.main.mergeOptions", "--squash"],
    );
    let (handle, _, _) = start(repo.request("feature"), passing);
    let ended = handle.join().unwrap();
    let landed = ended.report.landed.clone().expect("it lands");
    assert_eq!(
        repo.tip("main"),
        landed,
        "the receiving branch is the landed commit"
    );
    assert!(repo.clean(&repo.main), "{}", git(&repo.main, &["status"]));
}

#[test]
fn a_version_command_that_moves_the_branch_lands_nothing() {
    let repo = Repo::new();
    let (_, base) = diverged(&repo);
    git(&repo.main, &["checkout", "-q", "--detach"]);
    let mut request = repo.request("feature");
    request.version = ["sh", "-c", "git reset -q --keep HEAD~1 && echo v > VERSION"]
        .map(str::to_owned)
        .to_vec();
    let (handle, _, _) = start(request, passing);
    let ended = handle.join().unwrap();
    assert!(ended.stop.is_some(), "{:?}", ended.report);
    assert_eq!(repo.tip("main"), base);
}

#[test]
fn a_rejected_ref_update_leaves_the_receiving_checkout_as_it_was() {
    let repo = Repo::new();
    let (_, base) = diverged(&repo);
    let hook = repo.hooks.join("reference-transaction");
    std::fs::write(
        &hook,
        "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\ngrep -q ' refs/heads/main$' && exit 1\nexit 0\n",
    )
    .unwrap();
    set_executable(&hook);
    let (handle, _, _) = start(repo.request("feature"), passing);
    let ended = handle.join().unwrap();
    assert!(ended.stop.is_some(), "the hook refused the landing");
    assert_eq!(repo.tip("main"), base);
    assert_eq!(repo.tip_in(&repo.main), base);
    assert!(repo.clean(&repo.main), "{}", git(&repo.main, &["status"]));
    assert!(!repo.main.join("feature.txt").exists());
}

#[test]
fn a_tracked_path_never_overwrites_an_ignored_file_in_the_receiving_checkout() {
    let repo = Repo::ignoring("local.json\n");
    std::fs::write(repo.main.join("local.json"), "mine\n").unwrap();
    std::fs::write(repo.slot.join("local.json"), "theirs\n").unwrap();
    git(&repo.slot, &["add", "-f", "local.json"]);
    git(&repo.slot, &["commit", "-q", "-m", "track local.json"]);
    let base = repo.tip("main");
    let (handle, _, _) = start(repo.request("feature"), passing);
    let ended = handle.join().unwrap();
    assert!(ended.stop.is_some(), "{:?}", ended.report);
    assert_eq!(repo.tip("main"), base);
    let kept = std::fs::read_to_string(repo.main.join("local.json")).unwrap();
    assert_eq!(kept, "mine\n");
}

#[test]
fn a_tracked_path_never_overwrites_an_ignored_file_in_the_branch_checkout() {
    let repo = Repo::ignoring("cache.txt\n");
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    std::fs::write(repo.slot.join("cache.txt"), "local cache\n").unwrap();
    std::fs::write(repo.main.join("cache.txt"), "main's\n").unwrap();
    git(&repo.main, &["add", "-f", "cache.txt"]);
    git(&repo.main, &["commit", "-q", "-m", "track cache.txt"]);
    let tip = repo.tip("feature");
    let (handle, _, _) = start(repo.request("feature"), passing);
    let ended = handle.join().unwrap();
    assert!(ended.stop.is_some(), "{:?}", ended.report);
    assert_eq!(repo.tip("feature"), tip);
    let kept = std::fs::read_to_string(repo.slot.join("cache.txt")).unwrap();
    assert_eq!(kept, "local cache\n");
}

fn set_executable(path: &PathBuf) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn every_worktree_of_a_repository_takes_one_lease() {
    let repo = Repo::new();
    let from_main = fastgate_merge::lease_path(&repo.main).unwrap();
    let from_slot = fastgate_merge::lease_path(&repo.slot).unwrap();
    assert_eq!(from_main, from_slot);
    let clone = repo._dir.path().join("clone");
    let path = clone.to_str().unwrap();
    git(&repo.main, &["clone", "-q", "--no-hardlinks", ".", path]);
    let from_clone = fastgate_merge::lease_path(&clone).unwrap();
    assert_ne!(from_clone, from_main, "a clone is another repository");
}

#[test]
fn a_dry_run_leaves_every_index_as_it_was() {
    let repo = Repo::new();
    diverged(&repo);
    let index = |checkout: &Path| {
        let path = git(
            checkout,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        );
        let meta = std::fs::metadata(&path).unwrap();
        (std::fs::read(&path).unwrap(), meta.modified().unwrap())
    };
    let before = (index(&repo.main), index(&repo.slot));
    let mut request = repo.request("feature");
    request.dry_run = true;
    let (handle, _, _) = start(request, passing);
    assert!(handle.join().unwrap().stop.is_none());
    assert_eq!((index(&repo.main), index(&repo.slot)), before);
}

#[test]
fn a_repository_replaced_while_the_merge_waits_for_its_lease_is_never_written() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let base = repo.tip("main");
    let common = git(
        &repo.main,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let lease = fastgate_merge::Lease::take(Path::new(&common), |_| {}).unwrap();
    let mut request = repo.request("feature");
    request.version = ["sh", "-c", "echo 2 > VERSION"].map(str::to_owned).to_vec();
    let (handle, heard, _) = start(request, passing);
    loop {
        let line = heard.recv().expect("the landing ended before it waited");
        if line.starts_with("waiting for the merge lease") {
            break;
        }
    }
    let aside = repo.main.with_file_name("main-aside");
    std::fs::rename(&repo.main, &aside).unwrap();
    std::fs::rename(&repo.slot, repo.slot.with_file_name("slot-aside")).unwrap();
    git(
        aside.parent().unwrap(),
        &[
            "clone",
            "-q",
            aside.to_str().unwrap(),
            repo.main.to_str().unwrap(),
        ],
    );
    git(&repo.main, &["worktree", "add", "-q", "../slot", "feature"]);
    drop(lease);
    let ended = handle.join().unwrap();
    assert!(ended.stop.is_some(), "{:?}", ended.report);
    for (dir, name) in [(&aside, "original"), (&repo.main, "second clone")] {
        assert_eq!(
            git(dir, &["rev-parse", "refs/heads/main"]),
            base,
            "{name}'s main"
        );
        assert_eq!(
            git(dir, &["rev-parse", "refs/heads/feature"]),
            tip,
            "{name}'s feature"
        );
    }
}

#[test]
fn a_replacement_made_while_the_landing_waits_for_the_main_checkout_is_refused() {
    let repo = Repo::new();
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let base = repo.commit_in(&repo.main, "main.txt", "main\n", "main moves");
    let held = repo.hold(&repo.main);
    let (handle, heard, _) = start(repo.request("feature"), passing);
    waiting(&heard);
    let candidate = repo.tip("feature");
    git(&repo.main, &["replace", "-f", &candidate, &base]);
    drop(held);
    let ended = handle.join().unwrap();
    git(&repo.main, &["replace", "-d", &candidate]);
    assert!(ended.report.landed.is_none(), "{:?}", ended.stop);
    assert_eq!(repo.tip("main"), base);
}

#[test]
fn a_staged_edit_made_while_the_version_command_runs_is_kept_and_nothing_lands() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let base = repo.tip("main");
    let pipe = repo.main.with_file_name("version-pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    let mut request = repo.request("feature");
    let script = format!("echo 2 > VERSION; cat '{}' > /dev/null", pipe.display());
    request.version = ["sh", "-c", &script].map(str::to_owned).to_vec();
    let gated = std::sync::Arc::new(AtomicBool::new(false));
    let seen = gated.clone();
    let (handle, _heard, _) = start(request, move |_, _| {
        seen.store(true, Ordering::SeqCst);
        GateVerdict::Passed
    });
    // Opening the pipe waits until the version command reads it, after it wrote VERSION.
    let mut writer = std::fs::OpenOptions::new().write(true).open(&pipe).unwrap();
    std::fs::write(repo.slot.join("shared.txt"), "valuable\n").unwrap();
    git(&repo.slot, &["add", "shared.txt"]);
    let staged = git(&repo.slot, &["rev-parse", ":shared.txt"]);
    std::fs::write(repo.slot.join("shared.txt"), "one\ntwo\nthree\n").unwrap();
    std::io::Write::write_all(&mut writer, b"go\n").unwrap();
    drop(writer);
    let ended = handle.join().unwrap();
    assert_eq!(refused(&ended), "FG3021", "{:?}", ended.stop);
    let said = format!("{:?}", ended.stop);
    assert!(said.contains("git diff --cached"), "{said}");
    assert!(said.contains("Save any staged-only work"), "{said}");
    assert!(
        !said.contains("unstage or commit"),
        "no advice that drops the staged copy: {said}"
    );
    assert_eq!(
        git(&repo.slot, &["rev-parse", ":shared.txt"]),
        staged,
        "the staged edit stays"
    );
    assert_eq!((repo.tip("main"), repo.tip("feature")), (base, tip));
    assert!(!gated.load(Ordering::SeqCst), "no gate started");
}
