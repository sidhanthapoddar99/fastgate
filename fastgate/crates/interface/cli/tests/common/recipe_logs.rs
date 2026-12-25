//! Include a failed fixture's recipe logs in the test harness's stderr before its home goes away.

use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

const LIMIT: u64 = 64 * 1024;

pub(super) fn captured(home: &Path) -> String {
    let mut output = String::new();
    let mut left = LIMIT;
    let mut dropped = 0u64;
    for root in ["logs", "fastgate/logs", ".fastgate/logs"] {
        dropped = dropped.saturating_add(walk(&home.join(root), 4, &mut output, &mut left));
    }
    if dropped != 0 {
        let _ = writeln!(
            output,
            "\n[fixture recipe log limit: {dropped} bytes dropped]"
        );
    }
    output
}

fn walk(dir: &Path, depth: usize, output: &mut String, left: &mut u64) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut dropped = 0u64;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() && depth > 0 {
            dropped = dropped.saturating_add(walk(&entry.path(), depth - 1, output, left));
        } else if kind.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("recipe.") && name.ends_with(".log"))
        {
            match append(&entry.path(), output, left) {
                Ok(omitted) => dropped = dropped.saturating_add(omitted),
                Err(error) => {
                    let _ = writeln!(
                        output,
                        "[could not copy recipe log {}: {error}]",
                        entry.path().display()
                    );
                }
            }
        }
    }
    dropped
}

fn append(path: &Path, output: &mut String, left: &mut u64) -> std::io::Result<u64> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = fs::File::options()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::other(
            "the recipe log is no longer a regular file",
        ));
    }
    if *left == 0 {
        return Ok(metadata.len());
    }
    let mut bytes = Vec::new();
    file.take(*left).read_to_end(&mut bytes)?;
    let read = bytes.len() as u64;
    *left -= read;
    let _ = writeln!(output, "\n---- fixture recipe log {} ----", path.display());
    output.push_str(&String::from_utf8_lossy(&bytes));
    Ok(metadata.len().saturating_sub(read))
}

#[test]
fn failure_output_copies_fixture_recipe_logs_with_a_byte_limit() {
    let home = tempfile::tempdir().unwrap();
    let default_runs = home.path().join(".fastgate/logs/project/run");
    fs::create_dir_all(&default_runs).unwrap();
    fs::write(default_runs.join("recipe.other.log"), "text").unwrap();
    assert!(captured(home.path()).contains("recipe.other.log"));

    let run = home.path().join("fastgate/logs/project/run/part");
    fs::create_dir_all(&run).unwrap();
    fs::write(
        run.join("recipe.prepare.log"),
        "a".repeat(LIMIT as usize + 7),
    )
    .unwrap();
    let output = captured(home.path());
    assert!(output.contains("recipe.prepare.log"));
    assert!(output.contains(&"a".repeat(LIMIT as usize)));
    assert!(output.contains("11 bytes dropped"));
    assert!(!output.contains("recipe.other.log"));
}
