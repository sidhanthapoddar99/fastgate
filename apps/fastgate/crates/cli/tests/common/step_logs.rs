//! Include a failed fixture's step logs in the test harness's stderr before its home goes away.

use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

const LIMIT: u64 = 64 * 1024;

pub(super) fn captured(home: &Path) -> String {
    let mut output = String::new();
    let mut left = LIMIT;
    for root in [home.join("runs"), home.join("fastgate/runs")] {
        walk(&root, 4, &mut output, &mut left);
    }
    output
}

fn walk(dir: &Path, depth: usize, output: &mut String, left: &mut u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() && depth > 0 {
            walk(&entry.path(), depth - 1, output, left);
        } else if kind.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("step.") && name.ends_with(".log"))
        {
            let path = entry.path();
            let _ = writeln!(output, "\n---- fixture step log {} ----", path.display());
            if let Err(error) = append(&path, output, left) {
                let _ = writeln!(output, "[could not copy step log: {error}]");
            }
        }
    }
}

fn append(path: &Path, output: &mut String, left: &mut u64) -> std::io::Result<()> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = fs::File::options()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::other(
            "the step log is no longer a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(*left).read_to_end(&mut bytes)?;
    let read = bytes.len() as u64;
    *left -= read;
    output.push_str(&String::from_utf8_lossy(&bytes));
    if metadata.len() > read {
        let _ = writeln!(
            output,
            "\n[fixture step log limit: {} bytes dropped]",
            metadata.len() - read
        );
    }
    Ok(())
}

#[test]
fn failure_output_copies_fixture_step_logs_with_a_byte_limit() {
    let home = tempfile::tempdir().unwrap();
    let run = home.path().join("fastgate/runs/project/run/part");
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("step.prepare.log"), "a".repeat(LIMIT as usize + 7)).unwrap();
    let output = captured(home.path());
    assert!(output.contains("step.prepare.log"));
    assert!(output.contains(&"a".repeat(LIMIT as usize)));
    assert!(output.contains("7 bytes dropped"));
}
