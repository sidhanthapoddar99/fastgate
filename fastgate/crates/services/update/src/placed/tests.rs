use super::*;
use crate::testing::Releases;
use std::os::unix::fs::PermissionsExt;

/// A folder whose program's file was replaced: the running one is gone, and `words` is what the
/// program at its place says now, or `None` for no file there.
struct Replaced {
    _dir: tempfile::TempDir,
    place: PathBuf,
}

impl Replaced {
    fn new(words: Option<&str>) -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let place = dir.path().join("fastgate");
        if let Some(words) = words {
            std::fs::write(&place, format!("#!/bin/sh\necho '{words}'\n")).expect("a program");
            std::fs::set_permissions(&place, std::fs::Permissions::from_mode(0o755))
                .expect("it may start");
        }
        Self { _dir: dir, place }
    }

    /// This process's file, which another took the place of.
    fn own(&self) -> Own {
        Own {
            path: self.place.clone(),
            replaced: true,
        }
    }

    fn bytes(&self) -> Option<String> {
        std::fs::read_to_string(&self.place).ok()
    }
}

#[test]
fn a_replaced_program_s_place_holds_the_fastgate_there_and_an_update_installs_there() {
    let here = Replaced::new(Some("fastgate 0.3.1"));
    let placed = placed(here.own(), "0.3.0").expect("a fastgate is there");
    assert_eq!(placed.program, here.place);
    assert_eq!(placed.have, "0.3.1", "the version there, not this one's");
    assert!(placed.replaced);
    let releases = Releases::new();
    releases.add("0.3.2");
    let source = releases.source();
    let release = source.named("0.3.2").expect("the release");
    crate::install(&source, &release, &placed.program, false, &|| Ok(())).expect("installed");
    assert!(here.bytes().expect("there").contains("fastgate 0.3.2"));
}

#[test]
fn a_replaced_program_s_place_without_a_fastgate_says_restart_and_changes_nothing() {
    for words in [None, Some("not fastgate"), Some("fastgate soon")] {
        let here = Replaced::new(words);
        let before = here.bytes();
        let error = placed(here.own(), "0.3.0").expect_err("nothing proved there");
        let path = here.place.display();
        let said = format!("fastgate at {path} was replaced since this one started; restart it");
        assert_eq!(error.cause, said, "{words:?}");
        assert_eq!(here.bytes(), before);
    }
}

#[test]
fn a_program_still_in_its_place_is_this_one_and_starts_nothing() {
    let own = Own {
        path: PathBuf::from("/nowhere/fastgate"),
        replaced: false,
    };
    let placed = placed(own, "0.3.0").expect("this one");
    assert_eq!(placed.program, PathBuf::from("/nowhere/fastgate"));
    assert_eq!((placed.have.as_str(), placed.replaced), ("0.3.0", false));
}

#[test]
fn a_version_is_read_only_from_a_fastgate_that_says_one() {
    assert_eq!(
        version_of(&Replaced::new(Some("fastgate 1.2.3")).place).as_deref(),
        Some("1.2.3")
    );
    for words in ["fastgate", "fastgate 1.2", "other 1.2.3"] {
        assert_eq!(
            version_of(&Replaced::new(Some(words)).place),
            None,
            "{words}"
        );
    }
    assert_eq!(version_of(&Replaced::new(None).place), None);
}
