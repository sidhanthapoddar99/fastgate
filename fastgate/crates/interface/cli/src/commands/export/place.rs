//! Where the zip goes: the person's Downloads folder, else their home folder with a note that
//! says why.

use std::path::PathBuf;

/// The folder the zip is written in, and why it is not Downloads when it is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) folder: PathBuf,
    pub(crate) note: Option<String>,
}

impl Place {
    /// A folder the person named.
    pub(crate) fn given(folder: PathBuf) -> Self {
        Self { folder, note: None }
    }

    /// The Downloads folder this system names, else the account's home folder.
    pub(crate) fn downloads() -> Result<Self, String> {
        pick(fastgate_store::downloads(), fastgate_store::user_home())
    }

    /// The exports that lie there, the newest first, by the names that they were given when they
    /// were made. None when the folder cannot be read.
    pub(crate) fn exports(&self) -> Vec<PathBuf> {
        let is_export = |path: &PathBuf| {
            let name = path.file_name().and_then(|name| name.to_str());
            name.is_some_and(|name| name.starts_with(PREFIX) && name.ends_with(ZIP))
        };
        let entries = std::fs::read_dir(&self.folder).into_iter().flatten();
        let paths = entries.flatten().map(|entry| entry.path());
        let mut found: Vec<PathBuf> = paths.filter(is_export).collect();
        found.sort_by(|a, b| b.cmp(a));
        found
    }
}

/// An export is named with its day and time between these, so the names sort by when they were made.
pub(super) const PREFIX: &str = "fastgate-export-";
pub(super) const ZIP: &str = ".zip";

/// The first of `downloads` that is a folder, else `home` with a note.
fn pick(downloads: Vec<PathBuf>, home: Option<PathBuf>) -> Result<Place, String> {
    if let Some(folder) = downloads.into_iter().find(|d| d.is_dir()) {
        return Ok(Place::given(folder));
    }
    match home.filter(|h| h.is_dir()) {
        Some(home) => Ok(Place {
            folder: home,
            note: Some(
                "This system names no Downloads folder, so the zip is in your home folder.".into(),
            ),
        }),
        None => Err(
            "this system names no Downloads folder and no home folder; give a folder with --to"
                .into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{Place, pick};

    #[test]
    fn downloads_wins_else_the_home_with_a_note_else_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        let (home, downloads) = (dir.path().to_path_buf(), dir.path().join("Downloads"));
        let gone = dir.path().join("gone");
        let fell = pick(vec![downloads.clone()], Some(home.clone())).expect("the home");
        assert_eq!(fell.folder, home);
        assert!(fell.note.is_some_and(|n| n.contains("home folder")));
        std::fs::create_dir(&downloads).expect("Downloads");
        let found = pick(vec![gone.clone(), downloads.clone()], Some(home));
        assert_eq!(found, Ok(Place::given(downloads)));
        assert!(pick(Vec::new(), Some(gone)).is_err());
    }

    #[test]
    fn the_exports_of_a_folder_are_found_by_their_name_the_newest_first() {
        let dir = tempfile::tempdir().expect("temp");
        for name in [
            "fastgate-export-2026-12-03.zip",
            "fastgate-export-2026-12-11.zip",
            "fastgate-export-2026-12-12.zip.part",
            "holiday.zip",
        ] {
            std::fs::write(dir.path().join(name), "").expect("a file");
        }
        let found = Place::given(dir.path().to_path_buf()).exports();
        let names = found.iter().filter_map(|path| path.file_name());
        let names: Vec<_> = names.collect();
        assert_eq!(
            names,
            [
                "fastgate-export-2026-12-11.zip",
                "fastgate-export-2026-12-03.zip"
            ]
        );
        let gone = Place::given(dir.path().join("gone"));
        assert!(gone.exports().is_empty());
    }
}
