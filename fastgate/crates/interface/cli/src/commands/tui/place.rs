//! Keeps where the live view was left in `last-page` in fastgate's home, and reads it back for
//! `--last-page`. The view owns the text. It is a convenience: a place that cannot be kept or read
//! is no place, and nobody is told.

use fastgate_base::fs::{atomic, regular};
use fastgate_store::{Area, Home, Located};
use std::path::Path;

/// Longer than any place that the view gives. What is longer is not from it.
const MAX_BYTES: usize = 64 * 1024;

/// Keeps `place` in the home at `located`, if one is set up there. The write is atomic and each has
/// a temporary file of its own, so of two views that keep theirs at once the last one counts and a
/// reader never sees a part. It does not wait for the disk: after a power cut the view opens on Now.
pub(super) fn keep(located: &Located, place: &str) {
    if let Ok(Some(home)) = Home::existing(located) {
        drop(atomic::write_unflushed(
            &home.path(Area::LastPage),
            place.as_bytes(),
        ));
    }
}

/// The place kept last in the home at `root`.
pub(super) fn kept(root: &Path) -> Option<String> {
    let bytes = regular::read(&Area::LastPage.path(root), MAX_BYTES).ok()??;
    String::from_utf8(bytes).ok()
}

#[cfg(all(test, unix))]
mod unix_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_store::Source;

    pub(super) fn located(dir: &Path) -> Located {
        Located {
            path: dir.join("home"),
            source: Source::Variable,
        }
    }

    /// The names in the home that begin as a temporary file does.
    fn left_behind(root: &Path) -> usize {
        let names = std::fs::read_dir(root).expect("the home").flatten();
        names
            .filter(|e| {
                let name = e.file_name();
                name.to_string_lossy().starts_with(atomic::TEMP_PREFIX)
            })
            .count()
    }

    #[test]
    fn the_place_kept_last_is_read_back() {
        let dir = tempfile::tempdir().expect("temp");
        let at = located(dir.path());
        keep(&at, "page=Runs\n");
        assert!(!at.path.exists(), "a look makes no home");
        let home = Home::open(&at).expect("home");
        assert_eq!(kept(home.root()), None);
        for place in ["page=Runs\nfind=api\n", "page=Disk\n"] {
            keep(&at, place);
            assert_eq!(kept(home.root()).as_deref(), Some(place));
        }
    }

    #[test]
    fn what_is_no_text_of_the_view_is_no_place() {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::open(&located(dir.path())).expect("home");
        let file = home.path(Area::LastPage);
        for broken in [vec![0xff, 0xfe, b'='], vec![b'a'; MAX_BYTES + 1]] {
            std::fs::write(&file, broken).expect("write");
            assert_eq!(kept(home.root()), None);
        }
        std::fs::remove_file(&file).expect("gone");
        std::fs::create_dir(&file).expect("a folder in its place");
        assert_eq!(kept(home.root()), None);
        keep(&located(dir.path()), "page=Runs\n");
        assert!(file.is_dir(), "it stays as it is");
        assert_eq!(left_behind(home.root()), 0);
    }

    #[test]
    fn two_views_that_keep_at_once_leave_one_whole_place() {
        let dir = tempfile::tempdir().expect("temp");
        let at = located(dir.path());
        let home = Home::open(&at).expect("home");
        let places = ["a", "b"].map(|c| format!("find={}\n", c.repeat(4_000)));
        keep(&at, &places[0]);
        std::thread::scope(|views| {
            for place in &places {
                views.spawn(|| (0..200).for_each(|_| keep(&at, place)));
            }
            for _ in 0..200 {
                let now = kept(home.root()).expect("always a place");
                assert!(places.contains(&now), "a part of one: {} bytes", now.len());
            }
        });
        assert_eq!(left_behind(home.root()), 0);
    }
}
