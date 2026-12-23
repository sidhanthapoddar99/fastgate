use super::*;
use fastgate_base::terminal::inner;
use std::process::Command;

/// Set in the process that has a terminal of its own.
const CHILD: &str = "FG_TEST_SCREEN_CHILD";

/// Runs a program at a terminal of its own and says how it ended, and whether the terminal has the
/// modes of before.
const TERMINAL: &str = r"
import os, pty, sys, termios
ours, its = pty.openpty()
before = termios.tcgetattr(its)
pid = os.fork()
if pid == 0:
    os.login_tty(its)
    os.execv(sys.argv[1], sys.argv[1:])
seen = b''
while b'ENDED' not in seen:
    seen += os.read(ours, 4096)
_, status = os.waitpid(pid, 0)
now = termios.tcgetattr(its)
sys.stdout.write(f'{seen.decode()}\nsame={now[:4] == before[:4]}')
";

/// The command hides what is typed and waits for it, as at a password, when the view's own code
/// fails beside it.
#[test]
fn a_panic_beside_the_screen_gives_the_terminal_back_and_ends_the_command() {
    if std::env::var_os(CHILD).is_some() {
        let dir = tempfile::tempdir().expect("a folder");
        let (asks, read) = (dir.path().join("asks"), dir.path().join("read"));
        let script = r#"stty -echo; : > "$1"; read -r word; echo "read $?" > "$2""#;
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script, "sh"]).arg(&asks).arg(&read);
        let mut screen = Owned::enter().expect("a terminal");
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let fails = || {
                assert!(!asks.exists(), "the view's own fault");
                false
            };
            screen.aside(|| inner::run(command, &fails))
        }));
        assert!(failed.is_err());
        // Its terminal is closed, so its wait ends without a word from anybody.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::fs::read_to_string(&read).unwrap_or_default() != "read 1\n" {
            assert!(std::time::Instant::now() < end, "it still waits");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut out = std::io::stdout().lock();
        out.write_all(b"ENDED").expect("a terminal");
        return;
    }
    let thread = std::thread::current();
    let name = thread.name().expect("a named test");
    let mut terminal = Command::new("/usr/bin/python3");
    terminal
        .args(["-I", "-S", "-c", TERMINAL])
        .arg(std::env::current_exe().expect("the test binary"))
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1");
    let out = fastgate_base::launch::output(&mut terminal).expect("a terminal");
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("the view's own fault"), "{said}\n{why}");
    assert!(said.ends_with("same=True"), "{said}\n{why}");
}
