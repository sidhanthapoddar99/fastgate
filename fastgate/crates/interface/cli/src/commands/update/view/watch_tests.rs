use super::*;
use std::os::unix::fs::PermissionsExt;

/// A program's place, and a log of every start of the programs put there.
struct Place {
    dir: tempfile::TempDir,
    path: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("fastgate");
        let place = Self { dir, path };
        place.put("0.3.1");
        place
    }

    /// Puts a program that says this version in the place, as an install does: by a rename.
    fn put(&self, version: &str) {
        let new = self.dir.path().join("new");
        let log = self.dir.path().join("starts");
        let script = format!(
            "#!/bin/sh\necho . >> '{}'\necho 'fastgate {version}'\n",
            log.display()
        );
        std::fs::write(&new, script).expect("a program");
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).expect("runs");
        std::fs::rename(&new, &self.path).expect("in place");
    }

    fn starts(&self) -> usize {
        let log = std::fs::read_to_string(self.dir.path().join("starts"));
        log.map_or(0, |text| text.lines().count())
    }

    fn watch(&self) -> Watch {
        let stamp = own_program::stamp(&self.path).ok();
        Watch::at(Some(self.path.clone()), "0.3.1", stamp)
    }
}

#[test]
fn a_newer_fastgate_put_in_the_place_is_seen_once_and_asked_once() {
    let place = Place::new();
    let watch = place.watch();
    assert_eq!(watch.newer(), None);
    assert_eq!(place.starts(), 0, "the file seen at the start is not asked");
    place.put("0.3.2");
    assert_eq!(watch.newer().as_deref(), Some("0.3.2"));
    assert_eq!(watch.newer().as_deref(), Some("0.3.2"));
    assert_eq!(
        place.starts(),
        1,
        "an unchanged file costs a stat, not a start"
    );
}

#[test]
fn an_older_fastgate_or_none_in_the_place_is_not_newer() {
    let place = Place::new();
    let watch = place.watch();
    place.put("0.3.0");
    assert_eq!(watch.newer(), None);
    std::fs::remove_file(&place.path).expect("gone");
    assert_eq!(watch.newer(), None);
    place.put("0.4.0");
    assert_eq!(watch.newer().as_deref(), Some("0.4.0"));
}

#[test]
fn a_file_replaced_before_the_watch_began_is_asked_at_the_first_look() {
    let place = Place::new();
    place.put("0.3.2");
    let watch = Watch::at(Some(place.path.clone()), "0.3.1", None);
    assert_eq!(watch.newer().as_deref(), Some("0.3.2"));
}
