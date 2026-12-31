//! What a later process learns about the commands of a capture, over real processes: libproc on
//! macOS, `/proc` on Linux.

use super::*;
use crate::isolation::darwin::producer::{Groups, Started};
use crate::isolation::poll;
use crate::producer::{Composed, Gate};
use std::process::{Child, Command};
use std::sync::Arc;

const FOLDER: &str = "FG_TEST_TRAIL";
const SCRIPT: &str = "FG_TEST_TRAIL_SCRIPT";
const LONG: Duration = Duration::from_secs(20);

/// Starts `script` as one command of the capture in `folder`, which `$1` names.
fn start(groups: &Groups, folder: &Path, script: &str) -> Started {
    let words = ["/bin/sh", "-c", script, "sh", folder.to_str().unwrap()];
    let composed = Composed {
        words: words.map(str::to_owned).to_vec(),
        environment: Vec::new(),
        removed: Vec::new(),
        isolated: false,
        low: false,
    };
    let mut gate = Gate {
        deadline: None,
        check: None,
        placed: &mut |_| Ok(()),
    };
    groups.start(&composed, folder, &mut gate).expect("a start")
}

fn noted(folder: &Path) -> (Arc<Trail>, Groups) {
    let trail = Arc::new(Trail::begin(folder).expect("a trail"));
    let groups = Groups::new(None, Duration::from_secs(1)).noted_in(Some(trail.clone()));
    (trail, groups)
}

/// The capture's owner, which runs one command, says so, and waits to be killed.
#[test]
fn trail_owner() {
    let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) else {
        return;
    };
    let (trail, groups) = noted(&folder);
    let script = std::env::var(SCRIPT).expect("a script");
    let _started = start(&groups, &folder, &script);
    let record = trail.record().expect("a record");
    std::fs::write(folder.join("record.new"), record).expect("written");
    std::fs::rename(folder.join("record.new"), folder.join("record")).expect("said");
    std::thread::sleep(Duration::from_secs(120));
}

struct Owner {
    folder: tempfile::TempDir,
    child: Child,
    record: String,
}

impl Owner {
    /// Its command says `ready` in a file and ends when there is a file `go`.
    fn running(script: &str) -> Self {
        let folder = tempfile::tempdir().expect("a folder");
        let child = Command::new(std::env::current_exe().expect("this program"))
            .args(["--exact", "isolation::darwin::trail::tests::trail_owner"])
            .env(FOLDER, folder.path())
            .env(SCRIPT, script)
            .stdout(Stdio::null())
            .spawn()
            .expect("an owner");
        let there = |name: &str| folder.path().join(name).exists();
        assert!(poll::wait(LONG, || there("record") && there("ready")));
        let record = std::fs::read_to_string(folder.path().join("record")).expect("its record");
        Self {
            folder,
            child,
            record,
        }
    }

    fn killed(script: &str) -> Self {
        let mut owner = Self::running(script);
        owner.child.kill().expect("killed");
        owner.child.wait().expect("reaped");
        owner
    }

    fn gone(&self) -> Result<(), String> {
        gone(&self.record, Duration::ZERO)
    }

    fn command_ends(&self) {
        std::fs::write(self.folder.path().join("go"), "").expect("let it end");
        gone(&self.record, LONG).expect("nothing of it runs any more");
    }
}

const WAITS: &str = ": > \"$1/ready\"; until [ -e \"$1/go\" ]; do sleep 0.05; done";

#[test]
fn a_command_of_a_killed_owner_is_in_the_way_until_it_ends() {
    let owner = Owner::killed(WAITS);
    let why = owner.gone().expect_err("its command still runs");
    assert!(why.contains("still runs, as process"), "{why}");
    assert!(why.contains("fastgate resources gc"), "{why}");
    owner.command_ends();
}

/// The owner can die between a start and its note, so the command's input alone must show it.
#[test]
fn a_command_that_no_ledger_names_is_in_the_way_until_it_ends() {
    let owner = Owner::killed(WAITS);
    for entry in std::fs::read_dir(owner.folder.path()).unwrap().flatten() {
        if entry.path().extension().is_some_and(|end| end == LEDGER) {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
    let why = owner.gone().expect_err("its command still runs");
    assert!(why.contains(INPUT), "{why}");
    owner.command_ends();
}

/// What a command leaves in the background has another input, and is found by its group.
#[test]
fn a_program_left_in_the_background_is_in_the_way_until_it_ends() {
    let owner = Owner::killed(&format!("( {WAITS} ) < /dev/null & exit 0"));
    let input = owner.folder.path().join(INPUT);
    assert!(poll::wait(LONG, || flock::held(&input) == Some(false)));
    let why = owner.gone().expect_err("what it left still runs");
    assert!(why.contains("still runs, as process"), "{why}");
    owner.command_ends();
}

#[test]
fn an_owner_that_runs_is_in_the_way_even_when_its_command_has_ended() {
    let mut owner = Owner::running(": > \"$1/ready\"");
    let why = owner.gone().expect_err("it can start another command");
    assert!(
        why.contains(&format!("as process {}", owner.child.id())),
        "{why}"
    );
    owner.child.kill().expect("killed");
    owner.child.wait().expect("reaped");
    owner.command_ends();
}

/// An owner takes the folder away itself, and a start of the computer ends every command.
#[test]
fn a_folder_that_its_owner_removed_and_another_boot_show_the_end() {
    let owner = Owner::killed(WAITS);
    let mut other: serde_json::Value = serde_json::from_str(&owner.record).unwrap();
    other["boot"] = "another".into();
    gone(&other.to_string(), Duration::ZERO).expect("another boot");
    owner.command_ends();
    let record = owner.record.clone();
    drop(owner);
    gone(&record, Duration::ZERO).expect("the folder is gone");
    gone("{}", Duration::ZERO).expect_err("no record");
}

/// The owner asks about its own capture after a command failed. It has the lock itself.
#[test]
fn an_owner_can_ask_about_its_own_commands() {
    let folder = tempfile::tempdir().expect("a folder");
    let (trail, groups) = noted(folder.path());
    let started = start(&groups, folder.path(), WAITS);
    let record = trail.record().expect("a record");
    gone(&record, Duration::ZERO).expect_err("its command runs");
    std::fs::write(folder.path().join("go"), "").expect("let it end");
    started.leader.wait_ended().expect("ended");
    let retired = groups.retire(Vec::new());
    assert_eq!(retired.retire, crate::process::Retire::Clean);
    gone(&record, Duration::ZERO).expect("nothing of it runs any more");
}

/// A command reads nothing, as from `/dev/null`, and cannot write to its input.
#[test]
fn a_command_s_input_is_empty() {
    let folder = tempfile::tempdir().expect("a folder");
    let (_, groups) = noted(folder.path());
    let script = "cat > \"$1/read\"; if echo x >&0; then exit 7; fi 2> /dev/null";
    let started = start(&groups, folder.path(), script);
    let ending = started.leader.wait_ended().expect("ended");
    assert_eq!(ending, crate::producer::Ending::Exited(0));
    assert_eq!(std::fs::read(folder.path().join("read")).unwrap(), b"");
    groups.retire(Vec::new());
}
