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
}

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
}
