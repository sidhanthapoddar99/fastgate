use super::run;
use fastgate_queue::launch::Interrupt;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;

/// Set in the process that has the terminal: where the stand-in for a repair lies.
const CHILD: &str = "FG_TEST_REPAIR_CHILD";

/// A person at a terminal of their own: each line waits for a text of the program and then types.
/// It prints all that the terminal showed, and whether typed text shows at the end.
const PERSON: &str = r"
import os, pty, select, sys, termios, time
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
        if b'BACK' in read or b'BACK' in seen:
            shows = termios.tcgetattr(terminal)[3] & termios.ECHO
    if steps and steps[0][0].encode() in seen:
        time.sleep(0.05)
        os.write(terminal, steps.pop(0)[1].encode().decode('unicode_escape').encode())
_, status = os.waitpid(pid, 0)
sys.stdout.write(seen.decode() + f'\nstatus={status} echo={bool(shows)} left={len(steps)}')
";

/// Runs just this test again with a terminal of its own, whose person takes these `steps`, and
/// gives what the terminal showed. `None` in that process, once `work` is done there.
fn at_a_terminal(steps: &str, work: impl FnOnce()) -> Option<String> {
    let thread = std::thread::current();
    let name = thread.name().expect("a named test");
    if std::env::var_os(CHILD).is_some() {
        work();
        return None;
    }
    let dir = tempfile::tempdir().expect("a folder");
    let script = dir.path().join("fake-repair");
    let does = "#!/bin/sh\nstty -echo\necho \"WORKING $*\"\nexec sleep 60\n";
    std::fs::write(&script, does).expect("the stand-in");
    let runs = std::fs::Permissions::from_mode(0o700);
    std::fs::set_permissions(&script, runs).expect("it can run");
    let path = std::env::var("PATH").unwrap_or_default();
    let mut person = std::process::Command::new("/usr/bin/python3");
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
    Some(said)
}

/// As the view does it, with the word that it is back.
fn here() {
    let stop = Interrupt::catch().expect("signals");
    let ended = stop.lend_ctrl_c(|| run("fake-repair --now"));
    let mut out = std::io::stdout().lock();
    writeln!(out, "BACK {ended:?} asked={}", stop.requested()).expect("a terminal");
}

#[test]
fn a_ctrl_c_ends_the_command_and_not_the_view_and_the_terminal_shows_what_is_typed_again() {
    let steps = "Type yes=>yes\\n|WORKING --now=>\\x03|Press Enter=>\\n";
    let Some(said) = at_a_terminal(steps, here) else {
        return;
    };
    assert!(said.contains("$ fake-repair --now"), "{said}");
    let back = "BACK Err(\"the command was stopped\") asked=false";
    assert!(said.contains(back), "{said}");
    assert!(said.contains("status=0 echo=True left=0"), "{said}");
}

#[test]
fn a_command_that_does_not_ask_itself_runs_only_after_a_yes() {
    let Some(said) = at_a_terminal("Type yes=>no\\n|Press Enter=>\\n", here) else {
        return;
    };
    assert!(!said.contains("WORKING"), "{said}");
    assert!(said.contains("BACK Err(\"nothing ran"), "{said}");
}
