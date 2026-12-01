//! Saving one machine setting into the global config. The file keeps its comments, its layout and
//! every other key; only the one value changes. The new file is written beside the old one and
//! renamed over it, so a reader sees the old file or the new one, never a half-written one.

use crate::keys::global::GLOBAL_FILE;
use fast_gate_diag::{Diagnostic, Location, codes::config as code};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Sets `section.key` to the string `value` in the global config in the home at `home`, and
/// returns the file. A missing file is created. A file that does not parse, a `section` that is
/// not a table, or a file that is a link is left as it is and is an error.
pub fn set_global(
    home: &Path,
    section: &str,
    key: &str,
    value: &str,
) -> fast_gate_diag::Result<PathBuf> {
    let file = home.join(GLOBAL_FILE);
    let text = match std::fs::symlink_metadata(&file) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(fault(&file, "it is a link; edit the file it names by hand"));
        }
        Ok(_) => std::fs::read_to_string(&file).map_err(|e| fault(&file, &e.to_string()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(fault(&file, &e.to_string())),
    };
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| fault(&file, &format!("it does not parse: {e}")))?;
    let table = doc
        .entry(section)
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .ok_or_else(|| fault(&file, &format!("`{section}` is not a table")))?;
    table.insert(key, toml_edit::value(value));
    replace(&file, doc.to_string().as_bytes())?;
    Ok(file)
}

/// Writes `bytes` to a new file beside `file` and renames it over `file`. The new file keeps the
/// old one's mode, or is private to its owner when there was none, so saving never opens a file
/// to other users.
fn replace(file: &Path, bytes: &[u8]) -> fast_gate_diag::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = file
        .parent()
        .ok_or_else(|| fault(file, "it has no folder"))?;
    let temp = dir.join(format!(".{GLOBAL_FILE}.{}", std::process::id()));
    let mode = match std::fs::metadata(file) {
        Ok(meta) => meta.permissions().mode() & 0o7777,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0o600,
        Err(e) => return Err(fault(file, &e.to_string())),
    };
    let write = || -> std::io::Result<()> {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)?;
        // The umask narrowed the mode at creation; set it exactly.
        out.set_permissions(std::fs::Permissions::from_mode(mode))?;
        out.write_all(bytes)?;
        out.sync_all()?;
        std::fs::rename(&temp, file)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        fault(file, &e.to_string())
    })
}

fn fault(file: &Path, why: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::GLOBAL_WRITE,
            format!("{} could not be written: {why}", file.display()),
        )
        .at(Location::file(file)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_saved_with_the_files_comments_and_other_keys() {
        let home = tempfile::tempdir().expect("home");
        let file = home.path().join(GLOBAL_FILE);
        std::fs::write(&file, "# mine\n[reserve]\ncpu = \"4\" # four\n").expect("config");
        set_global(home.path(), "tui", "theme", "blue").expect("saved");
        let text = std::fs::read_to_string(&file).expect("read");
        assert!(
            text.contains("# mine") && text.contains("cpu = \"4\" # four"),
            "{text}"
        );
        assert!(text.contains("[tui]\ntheme = \"blue\""), "{text}");
        set_global(home.path(), "tui", "theme", "grey").expect("saved again");
        let text = std::fs::read_to_string(&file).expect("read");
        assert_eq!(text.matches("theme").count(), 1, "{text}");
        let loaded = crate::load_global(home.path()).expect("it still loads");
        assert_eq!(
            loaded.global.tui.theme.map(|t| t.value).as_deref(),
            Some("grey")
        );
    }

    #[test]
    fn a_file_that_does_not_parse_is_left_as_it_is() {
        let home = tempfile::tempdir().expect("home");
        let file = home.path().join(GLOBAL_FILE);
        std::fs::write(&file, "[reserve\n").expect("config");
        let error = set_global(home.path(), "tui", "theme", "blue").expect_err("refused");
        assert_eq!(error.code.id, code::GLOBAL_WRITE.id);
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "[reserve\n");
    }

    #[test]
    fn a_missing_file_is_created() {
        let home = tempfile::tempdir().expect("home");
        set_global(home.path(), "tui", "theme", "dark").expect("saved");
        let text = std::fs::read_to_string(home.path().join(GLOBAL_FILE)).expect("read");
        assert_eq!(text, "[tui]\ntheme = \"dark\"\n");
    }

    #[test]
    fn saving_keeps_the_files_mode_and_a_new_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let mode =
            |path: &Path| std::fs::metadata(path).expect("meta").permissions().mode() & 0o777;
        let home = tempfile::tempdir().expect("home");
        let file = set_global(home.path(), "tui", "theme", "blue").expect("saved");
        assert_eq!(mode(&file), 0o600, "a new global config is private");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).expect("chmod");
        set_global(home.path(), "tui", "theme", "green").expect("saved again");
        assert_eq!(mode(&file), 0o640, "an existing file keeps its mode");
    }
}
