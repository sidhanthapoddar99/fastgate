//! A group capture requires exclusive ownership of the process's children.
//! Group retirement can also kill children of unrelated tests sharing libtest.

use std::process::Command;

/// True in the parent after running this test alone in a fresh process.
#[track_caller]
pub(crate) fn reran() -> bool {
    const CHILD: &str = "FG_TEST_RUN_ALONE";
    let thread = std::thread::current();
    let name = thread.name().expect("named test thread");
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return false;
    }
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    command
        .args(["--exact", name, "--nocapture", "--test-threads", "1"])
        .env(CHILD, name);
    let output = fastgate_base::launch::output(&mut command).expect("run the isolated test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed;"),
        "{name}: {}\n{stdout}{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
