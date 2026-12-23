use super::*;
use std::os::unix::fs::PermissionsExt;

/// Set in the process that has the terminal: where the stand-in for a repair lies.
const CHILD: &str = "FG_TEST_REPAIR_CHILD";
/// Set in the process that is to lead the command's own terminal.
const LEADS: &str = "FG_TEST_REPAIR_LEADS";

/// A person at a terminal of their own: each line waits for a text of the program and then types.
/// It prints all that the terminal showed, and how many lines were not typed.
const PERSON: &str = r"
import os, pty, select, sys, time
steps = [step.split('=>') for step in sys.argv[1].split('|')]
pid, terminal = pty.fork()
if pid == 0:
    os.execv(sys.argv[2], sys.argv[2:])
seen, end = b'', time.monotonic() + 30
while time.monotonic() < end:
    if select.select([terminal], [], [], 0.1)[0]:
        try:
            read = os.read(terminal, 4096)
        except OSError:
            break
        if not read:
            break
        seen += read
    if steps and steps[0][0].encode() in seen:
        time.sleep(0.05)
        os.write(terminal, steps.pop(0)[1].encode().decode('unicode_escape').encode())
_, status = os.waitpid(pid, 0)
sys.stdout.write(seen.decode() + f'\nstatus={status} left={len(steps)}')
";

/// Runs just this test again with a terminal of its own, whose person takes these `steps`, and
/// gives what the terminal showed. `None` in that process, once it did what the view does.
fn at_a_terminal(command: &str, steps: &str) -> Option<String> {
    let thread = std::thread::current();
    let name = thread.name().expect("a named test");
    if std::env::var_os(CHILD).is_some() {
        as_the_view(command);
        return None;
    }
    let dir = tempfile::tempdir().expect("a folder");
    let script = dir.path().join("fake-repair");
    let does = "#!/bin/sh\nstty -echo\necho \"WORKING $*\"\nexec sleep 60\n";
    std::fs::write(&script, does).expect("the stand-in");
    let runs = std::fs::Permissions::from_mode(0o700);
    std::fs::set_permissions(&script, runs).expect("it can run");
    let path = std::env::var("PATH").unwrap_or_default();
    let mut person = Command::new("/usr/bin/python3");
    person
        .args(["-I", "-S", "-c", PERSON, steps])
        .arg(std::env::current_exe().expect("the test binary"))
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .env("PATH", format!("{}:{path}", dir.path().display()));
    let out = fastgate_base::launch::output(&mut person).expect("the terminal opens");
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}\n{why}");
    assert!(said.contains("status=0 left=0"), "{said}");
    Some(said)
}

/// This test binary as the leader, whose own test has the words of the command.
fn test_leader(own: &Path) -> Command {
    let mut leader = Command::new(own);
    let name = "commands::tui::here::tests::this_binary_leads";
    leader.args(["--exact", name, "--nocapture", "--"]);
    leader.env(LEADS, "1");
    leader
}

#[test]
fn this_binary_leads() {
    if std::env::var_os(LEADS).is_none() {
        return;
    }
    let words: Vec<OsString> = std::env::args_os()
        .skip_while(|word| word != "--")
        .collect();
    panic!("{}", lead(words[1..].iter()));
}

/// In raw mode, with the word that it is back and whether the modes are still its own.
fn as_the_view(command: &str) {
    use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
    let stdin = io::stdin();
    let before = tcgetattr(&stdin).expect("a terminal");
    let mut raw = before.clone();
    raw.make_raw();
    tcsetattr(&stdin, OptionalActions::Now, &raw).expect("raw mode");
    let ended = run_by(test_leader, command, &|| false);
    let now = tcgetattr(&stdin).expect("a terminal");
    let same = now.local_modes == raw.local_modes && now.input_modes == raw.input_modes;
    tcsetattr(&stdin, OptionalActions::Now, &before).expect("the modes before");
    say(&format!("BACK {ended:?} same={same}\n"));
}

#[test]
fn a_ctrl_c_ends_the_command_and_the_wait_after_it_and_not_the_view() {
    let steps = "Type yes=>yex\\x7fs\\r|WORKING --now=>\\x03|Press Enter=>\\x03";
    let Some(said) = at_a_terminal("fake-repair --now", steps) else {
        return;
    };
    assert!(said.contains("$ fake-repair --now"), "{said}");
    let back = "BACK Err(\"the command was stopped\") same=true";
    assert!(said.contains(back), "{said}");
}

#[test]
fn a_command_that_does_not_ask_itself_runs_only_after_a_yes() {
    for answer in ["no\\r", "\\r", "ye\\x03", "yes\\x1b"] {
        let steps = format!("Type yes=>{answer}");
        let Some(said) = at_a_terminal("fake-repair --now", &steps) else {
            return;
        };
        assert!(!said.contains("WORKING"), "{said}");
        assert!(said.contains("BACK Err(\"nothing ran"), "{said}");
    }
}

#[test]
fn a_command_that_ends_by_itself_says_how_and_shows_its_last_words() {
    let steps = "Type yes=>yes\\r|Press Enter=>\\r";
    let Some(said) = at_a_terminal("ls /no-such-folder", steps) else {
        return;
    };
    assert!(said.contains("No such file or directory"), "{said}");
    assert!(
        said.contains("the command ended with exit code 2"),
        "{said}"
    );
}
