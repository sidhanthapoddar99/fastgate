//! What `bun check` says on stderr after its errors: how many files it checked, and whether it
//! checked them all. It is the proof that a check covered the program, because Bun has no
//! `--showConfig`. Bun 1.5 writes it in `src/sema/driver/format.rs: write_summary`:
//!
//! ```text
//! ✓ No type errors in 5 files [14.65ms]
//! Found 2 errors in 1 file, checked 6 files [12.79ms]
//! ```

/// A summary that proves what Bun checked.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Summary {
    /// No error in `checked` files.
    Clean { checked: usize },
    /// `errors` errors, after `checked` files.
    Found { errors: usize, checked: usize },
}

/// The summary in Bun's stderr, or why it proves nothing: a check that skipped, stopped or left
/// files out, or one over referenced projects. A line of another kind is a remark, because the count
/// of the summary says whether Bun checked every file.
pub(super) fn read(stderr: &str) -> Result<Summary, String> {
    let mut found = None;
    for line in stderr.lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with("  ") {
            // A blank line, or a row of the table of files with errors.
            continue;
        }
        if let Some(note) = line.strip_prefix("note: ") {
            if let Some(why) = refused_note(note) {
                return Err(why.to_owned());
            }
            continue;
        }
        if line.starts_with("error: ") {
            return Err(format!("Bun could not check a file: {line}"));
        }
        let Some(summary) = summary(line) else {
            continue;
        };
        if found.replace(summary?).is_some() {
            return Err("two summary lines".to_owned());
        }
    }
    found.ok_or_else(|| "no summary line".to_owned())
}

/// Why a note means the check did not cover the program, or `None` for a note that says nothing
/// of what was checked, such as one about packages to install.
fn refused_note(note: &str) -> Option<&'static str> {
    if note.starts_with("Stopped before type checking") {
        Some("Bun stopped before type checking some files")
    } else if note.starts_with("Skipped type checking") {
        Some("Bun skipped type checking because noCheck is on")
    } else if note.starts_with("tsconfig.json has no files of its own") {
        Some("Bun checked referenced projects, whose coverage fastgate cannot prove")
    } else {
        None
    }
}

/// The summary `line`; `None` when it is not one, `Some(Err)` for one that proves nothing.
fn summary(line: &str) -> Option<Result<Summary, String>> {
    // The time it took, in brackets at the end.
    let line = match line.rsplit_once(" [") {
        Some((head, tail)) if tail.ends_with(']') => head,
        _ => line,
    };
    let refused = |why: &str| Some(Err(why.to_owned()));
    if line.contains(" across ") {
        return refused("Bun checked referenced projects, whose coverage fastgate cannot prove");
    }
    if line.starts_with("Skipped type checking") {
        return refused("Bun skipped type checking because noCheck is on");
    }
    if line.starts_with("Could not finish checking") {
        return refused("Bun could not finish checking some files");
    }
    if let Some(rest) = line.strip_prefix("✓ No type errors in ") {
        let checked = files(rest)?;
        return Some(Ok(Summary::Clean { checked }));
    }
    let rest = line.strip_prefix("Found ")?;
    let (errors, rest) = rest.split_once(' ')?;
    let errors = number(errors)?;
    let rest = rest
        .strip_prefix("errors")
        .or_else(|| rest.strip_prefix("error"))?;
    let (_, checked) = rest.split_once(", checked ")?;
    let checked = files(checked)?;
    Some(Ok(Summary::Found { errors, checked }))
}

/// `5 files` or `1 file`.
fn files(text: &str) -> Option<usize> {
    let (count, noun) = text.split_once(' ')?;
    matches!(noun, "file" | "files").then_some(())?;
    number(count)
}

/// A count as Bun writes it, with commas between thousands.
fn number(text: &str) -> Option<usize> {
    let digits: String = text.chars().filter(|&c| c != ',').collect();
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_check_and_a_failed_one_say_how_many_files_they_checked() {
        assert_eq!(
            read("✓ No type errors in 5 files [14.65ms]\n"),
            Ok(Summary::Clean { checked: 5 })
        );
        assert_eq!(
            read("Found 2 errors in 1 file, checked 1,206 files [12.79ms]\n"),
            Ok(Summary::Found {
                errors: 2,
                checked: 1206
            })
        );
        let table = "Found 3 errors in 2 files, checked 6 files [1.2s]\n\n  2  src/a.ts:1\n  1  src/b.ts:4\n";
        assert_eq!(
            read(table),
            Ok(Summary::Found {
                errors: 3,
                checked: 6
            })
        );
        let note = "note: 2 dependencies in package.json are not installed. Run: bun install\n✓ No type errors in 1 file [1ms]\n";
        assert_eq!(read(note), Ok(Summary::Clean { checked: 1 }));
        let remark = "warn: an old option in bunfig.toml\n✓ No type errors in 1 file [1ms]\n";
        assert_eq!(read(remark), Ok(Summary::Clean { checked: 1 }));
    }

    #[test]
    fn a_check_that_skipped_stopped_or_left_files_out_proves_nothing() {
        for stderr in [
            "Skipped type checking 5 files because noCheck is on. No syntax errors. [2ms]\n",
            "note: Skipped type checking 5 files because noCheck is on.\nFound 1 error in 1 file, checked 0 files [2ms]\n",
            "note: Stopped before type checking 5 files. Fix the errors above to see the rest.\nFound 1 error in 1 file, checked 0 files [9ms]\n",
            "Could not finish checking 1 file, checked 4 files [3ms]\n",
            "error: src/a.ts: too deep\nCould not finish checking 1 file, checked 4 files [3ms]\n",
            "note: tsconfig.json has no files of its own. Checked the projects it references, like tsc -b.\n✓ No type errors in 9 files across 2 projects [5ms]\n",
            "✓ No type errors in 9 files across 2 projects [5ms]\n",
            "",
            "✓ No type errors in 1 file [1ms]\n✓ No type errors in 1 file [1ms]\n",
            "Checked everything\n",
        ] {
            assert!(read(stderr).is_err(), "{stderr}");
        }
    }
}
