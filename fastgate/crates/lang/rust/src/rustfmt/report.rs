//! Read the file paths rustfmt reports in its short check mode.

use fastgate_diag::findings::finding::{Finding, Level, Place, lexical, slashed};

pub(crate) fn read(stdout: &str, place: Place<'_>) -> Result<Vec<Finding>, String> {
    stdout
        .lines()
        .map(|file| {
            let path = lexical(&place.cwd.join(file));
            let relative = path
                .strip_prefix(place.root)
                .map_err(|_| "rustfmt reported a path outside the project")?;
            let file = slashed(relative);
            Ok(Finding {
                file: Some(file),
                rule: Some("format".into()),
                ..Finding::new(Level::Error, "rustfmt would change this file")
            })
        })
        .collect()
}
