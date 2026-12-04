//! A queued launch and its read-only lookup must agree under inherited signal states.

use super::{
    Sample, TARGET, Value, assert_read_only_hit, code, guard_off, sample, target_hit, until_hit,
};
use std::process::Command;

const START: &str = r#"
import signal
import subprocess
import sys

names = [signal.SIGHUP, signal.SIGINT, signal.SIGQUIT, signal.SIGPIPE, signal.SIGTSTP, signal.SIGTERM]
for name in names:
    signal.signal(name, signal.SIG_DFL)
if sys.argv[1] == "blocked":
    signal.pthread_sigmask(signal.SIG_SETMASK, names)
else:
    signal.signal(getattr(signal, sys.argv[1]), signal.SIG_IGN)
sys.exit(subprocess.call(sys.argv[2:], close_fds=True, restore_signals=False))
"#;

fn run_with_state(s: &Sample, state: &str) -> Value {
    let fixture = s.command();
    let out = Command::new("/usr/bin/python3")
        .current_dir(s.dir.path())
        .env_clear()
        .envs(fixture.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .env("PATH", "/usr/bin:/bin")
        .env("FASTGATE_CACHE_SAMPLE_BPS", "0")
        .args(["-c", START, state])
        .arg(fixture.get_program())
        .args(["run", "--cache", "t", "--json"])
        .output()
        .unwrap();
    let doc = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|why| panic!("{why}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(code(&out), 0, "{state}: {doc}");
    doc
}

fn assert_state(state: &str) {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    until_hit(&s, &[], || run_with_state(&s, state), target_hit);
    assert_read_only_hit(&s, || run_with_state(&s, state), target_hit);
}

#[test]
fn ignored_sigint_keeps_the_early_lookup_read_only() {
    assert_state("SIGINT");
}

#[test]
fn ignored_sigquit_keeps_the_early_lookup_read_only() {
    assert_state("SIGQUIT");
}

#[test]
fn ignored_sigpipe_keeps_the_early_lookup_read_only() {
    assert_state("SIGPIPE");
}

#[test]
fn ignored_sigtstp_keeps_the_early_lookup_read_only() {
    assert_state("SIGTSTP");
}

#[test]
fn a_blocked_mask_keeps_the_early_lookup_read_only() {
    assert_state("blocked");
}

#[test]
fn ignored_sighup_keeps_the_early_lookup_read_only() {
    assert_state("SIGHUP");
}

#[test]
fn ignored_sigterm_keeps_the_early_lookup_read_only() {
    assert_state("SIGTERM");
}
