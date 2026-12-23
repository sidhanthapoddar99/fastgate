//! A command that turns an ability on has the terminal for a while. Whatever ends the view or the
//! command meanwhile, the terminal is as before, and nothing of the command reads from it.

use super::*;
use crate::common::io_host::{IoHost, State};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// Stands for `sudo` at its question, with nothing typed shown. The real one belongs to root, so
/// no signal of the view's user reaches it, and only the end of its terminal ends it.
const SUDO: &str = r#"#!/bin/sh
trap '' TERM HUP
stty -echo
echo $$ > "$0.pid"
printf 'Password: '
IFS= read -r word
echo "read $? '$word'" > "$0.read"
"#;

/// Makes the program that follows the leader of a session whose terminal is on stdin, so that
/// Ctrl-C there is a signal.
const LEADS: &str = r"
import fcntl, os, sys, termios
os.setsid()
fcntl.ioctl(0, termios.TIOCSCTTY, 0)
os.execv(sys.argv[1], sys.argv[1:])
";

struct Repair {
    view: View,
    folder: tempfile::TempDir,
    _host: IoHost,
}

impl Repair {
    /// A view whose repair is at its own question, before anything changes.
    fn at_the_question() -> Self {
        let sample = last_page::sample();
        let host = IoHost::new(State::Off);
        let folder = tempfile::tempdir().expect("a folder");
        let sudo = folder.path().join("sudo");
        std::fs::write(&sudo, SUDO).expect("the stand-in");
        let runs = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&sudo, runs).expect("it can run");
        let (name, files) = host.env();
        let mut command = sample.command_of("/usr/bin/python3".as_ref());
        command
            .args(["-I", "-S", "-c", LEADS, env!("CARGO_BIN_EXE_fastgate")])
            .arg("tui")
            .env(name, files)
            .env("FG_TEST_SUDO", &sudo);
        let view = View::of(sample, command);
        view.wait_for("first frame", |v| {
            v.is_raw() && v.text().contains("Integrations")
        });
        view.press("9\r");
        projects::shows(&view, "1 can be turned on");
        view.press("/writing right now\r");
        projects::shows(&view, "f turn it on now");
        view.press("f");
        view.wait_for("question", |v| v.text().contains("Type yes to proceed"));
        Self {
            view,
            folder,
            _host: host,
        }
    }

    /// The person said yes, and the password is asked.
    fn at_the_password() -> Self {
        let repair = Self::at_the_question();
        repair.view.press("yes\r");
        let asked = |v: &View| v.text().contains("Password: ");
        repair.view.wait_for("password", asked);
        repair
    }

    fn file(&self, end: &str) -> PathBuf {
        self.folder.path().join(format!("sudo.{end}"))
    }

    /// The one that asks for a password is gone, and it never got what is typed after the view.
    fn nothing_reads_on(&self) {
        let pid = std::fs::read_to_string(self.file("pid")).expect("it started");
        let alive = || PathBuf::from(format!("/proc/{}", pid.trim())).exists();
        self.view.press("typed at the shell\r");
        let end = Instant::now() + Duration::from_secs(5);
        while alive() {
            assert!(Instant::now() < end, "it still waits for a password");
            std::thread::sleep(Duration::from_millis(20));
        }
        let read = std::fs::read_to_string(self.file("read")).unwrap_or_default();
        assert!(!read.contains("typed at the shell"), "{read}");
    }

    fn is_back(&self) {
        self.view.wait_for("the view again", |v| {
            let text = v.text();
            v.is_raw() && text.rfind(ENTERS) > text.rfind(LEAVES)
        });
    }
}

#[test]
fn a_request_to_stop_at_a_password_gives_the_terminal_back_and_ends_the_question() {
    in_session(|| {
        for signal in [Signal::TERM, Signal::HUP] {
            let mut repair = Repair::at_the_password();
            repair.view.signal(signal);
            repair.view.ends_within(ENDS);
            repair.view.is_given_back();
            repair.nothing_reads_on();
        }
    });
}

/// Nothing can run in a view that is killed, so the end of its files has to do it.
#[test]
fn a_view_that_is_killed_at_a_password_leaves_nobody_who_reads_the_terminal() {
    in_session(|| {
        let mut repair = Repair::at_the_password();
        repair.view.signal(Signal::KILL);
        repair.view.ends_within(ENDS);
        repair.nothing_reads_on();
    });
}

#[test]
fn a_ctrl_c_ends_the_password_and_then_the_wait_and_the_view_goes_on() {
    in_session(|| {
        let mut repair = Repair::at_the_password();
        repair.view.press("\x03");
        repair
            .view
            .wait_for("end", |v| v.text().contains("Press Enter"));
        repair.view.press("\x03");
        repair.is_back();
        repair.view.press("q");
        assert!(repair.view.ends_within(ENDS).success());
        repair.view.is_given_back();
        repair.nothing_reads_on();
    });
}

#[test]
fn a_ctrl_c_at_the_question_changes_nothing_and_the_view_goes_on() {
    in_session(|| {
        let mut repair = Repair::at_the_question();
        repair.view.press("\x03");
        repair
            .view
            .wait_for("end", |v| v.text().contains("Press Enter"));
        repair.view.press("\r");
        repair.is_back();
        assert!(!repair.file("pid").exists(), "nothing started");
        repair.view.press("q");
        assert!(repair.view.ends_within(ENDS).success());
        repair.view.is_given_back();
    });
}
