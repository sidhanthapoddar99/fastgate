//! The check behind every committed snapshot in the engine's tests.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::Path;

/// Fails when `now` differs from the committed file at `path`; `what` says what the file pins.
/// `FASTGATE_WRITE_GOLDEN=1` writes the file again after a deliberate change.
#[track_caller]
pub fn check(path: impl AsRef<Path>, now: &str, what: &str) {
    let path = path.as_ref();
    if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("folder")).expect("snapshot folder");
        std::fs::write(path, now).expect("write the snapshot");
        return;
    }
    let file = path.display();
    let committed = std::fs::read_to_string(path).unwrap_or_else(|why| {
        panic!(
            "no snapshot {file}: {why}. Record it on unchanged code with FASTGATE_WRITE_GOLDEN=1"
        )
    });
    assert!(committed == now, "{what} changed from {file}:\n{now}");
}

/// Mask only the host's resolved manager helper. Keep every other program path exact.
pub fn manager_program(program: &OsStr) -> &str {
    match Path::new(program).file_name().and_then(OsStr::to_str) {
        Some(name @ ("systemd-run" | "busctl"))
            if program == fastgate_base::executable::program(name).as_os_str() =>
        {
            name
        }
        _ => program.to_str().expect("a text program name"),
    }
}

/// Pin each word of the startup command, including any paths in its arguments.
pub fn startup_words(out: &mut String, words: &[String]) {
    for (i, word) in words.iter().enumerate() {
        let word = if i == 0 {
            manager_program(OsStr::new(word))
        } else {
            word
        };
        for line in word.lines() {
            let _ = writeln!(out, "| {line}");
        }
        out.push_str("--\n");
    }
}
