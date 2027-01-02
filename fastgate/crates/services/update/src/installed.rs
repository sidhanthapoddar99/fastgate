//! The newest fastgate on this computer, as far as its runs say it, so a run of an older one can
//! name it.

use crate::record;
use fastgate_base::own_program::{Own, Stamp, stamp};
use fastgate_base::version::{newer, parse_semver};
use fastgate_store::Area;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The newest fastgate that has run with a home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub version: String,
    /// Its file.
    pub program: PathBuf,
    /// What that file was when it ran.
    file: Stamp,
}

impl Installed {
    /// The fastgate that is newer than `have`, the version of this process. `own` is this
    /// process's program, when it is one that a person installed: it is recorded where the record
    /// names an older one, or none that is still there. So only a first run with a program writes.
    pub fn newer_than(home: &Path, have: &str, own: Option<&Own>) -> Option<Self> {
        let known = Self::in_place(home);
        match known {
            Some(known) if newer(&known.version, have) => Some(known),
            Some(known) if known.version == have => None,
            _ => {
                if let Some(own) = own.and_then(|own| Self::of(own, have)) {
                    // A record that cannot be written costs only the line in a later run.
                    drop(record::write(home, Area::Program, &own));
                }
                None
            }
        }
    }

    /// The record, while the file it names is still the one that ran. Once that is gone or another
    /// file took its place, which can be an older fastgate too, nobody knows what is installed
    /// until a newer one runs again. Asking the file for its version would cost a start in each run.
    fn in_place(home: &Path) -> Option<Self> {
        let read: Self = record::read(home, Area::Program)?;
        let there = stamp(&read.program).ok()?;
        (there == read.file && parse_semver(&read.version).is_some()).then_some(read)
    }

    fn of(own: &Own, have: &str) -> Option<Self> {
        if own.replaced || parse_semver(have).is_none() {
            return None;
        }
        Some(Self {
            version: have.to_owned(),
            program: own.path.clone(),
            file: stamp(&own.path).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_store::VERSION_FILE;

    const OLD: &str = "0.10.9";
    const NEW: &str = "0.10.13";

    /// A home that is set up, and a folder for programs.
    struct Computer {
        home: tempfile::TempDir,
        bin: tempfile::TempDir,
    }

    impl Computer {
        fn new() -> Self {
            let [home, bin] = [(); 2].map(|()| tempfile::tempdir().expect("a folder"));
            std::fs::write(home.path().join(VERSION_FILE), "1 1\n").expect("write");
            Self { home, bin }
        }

        /// The program `name`, with a file that holds `text`.
        fn program(&self, name: &str, text: &str) -> Own {
            let path = self.bin.path().join(name);
            let new = self.bin.path().join("new");
            std::fs::write(&new, text).expect("a program");
            std::fs::rename(&new, &path).expect("in place");
            Own {
                path,
                replaced: false,
            }
        }

        /// What a run of `own` learns, which is `have`.
        fn run(&self, own: &Own, have: &str) -> Option<(String, PathBuf)> {
            let newer = Installed::newer_than(self.home.path(), have, Some(own))?;
            Some((newer.version, newer.program))
        }

        fn recorded(&self) -> Option<String> {
            record::read(self.home.path(), Area::Program).map(|read: Installed| read.version)
        }

        fn record(&self) -> Stamp {
            stamp(&Area::Program.path(self.home.path())).expect("a record")
        }
    }

    #[test]
    fn the_older_of_two_programs_learns_of_the_newer_and_the_newer_of_none() {
        let c = Computer::new();
        let (old, new) = (c.program("old", OLD), c.program("new-one", NEW));
        assert_eq!(c.run(&old, OLD), None, "the newer one has not run yet");
        assert_eq!(c.run(&new, NEW), None);
        for _ in 0..2 {
            let known = Some((NEW.to_owned(), new.path.clone()));
            assert_eq!(c.run(&old, OLD), known);
            assert_eq!(c.run(&new, NEW), None);
        }
    }

    #[test]
    fn only_the_first_run_of_a_newer_program_writes() {
        let c = Computer::new();
        let (old, new) = (c.program("old", OLD), c.program("new-one", NEW));
        let same = c.program("same", NEW);
        c.run(&old, OLD);
        c.run(&new, NEW);
        let first = c.record();
        for (own, have) in [(&new, NEW), (&old, OLD), (&same, NEW), (&new, NEW)] {
            c.run(own, have);
            assert_eq!(c.record(), first, "{have}");
        }
    }

    #[test]
    fn a_newer_program_that_was_removed_or_replaced_is_installed_no_more() {
        let c = Computer::new();
        let (old, new) = (c.program("old", OLD), c.program("new-one", NEW));
        c.run(&new, NEW);
        // An older release was put in its place.
        c.program("new-one", "0.10.8");
        assert_eq!(c.run(&old, OLD), None);
        assert_eq!(c.recorded().as_deref(), Some(OLD));

        let new = c.program("new-one", NEW);
        assert_eq!(c.run(&new, NEW), None);
        assert!(c.run(&old, OLD).is_some());
        std::fs::remove_file(&new.path).expect("removed");
        assert_eq!(c.run(&old, OLD), None);
        assert_eq!(c.recorded().as_deref(), Some(OLD));
    }

    #[test]
    fn a_program_that_nobody_installed_or_that_is_gone_is_not_recorded() {
        let c = Computer::new();
        let mut own = c.program("new-one", NEW);
        assert_eq!(Installed::newer_than(c.home.path(), NEW, None), None);
        assert_eq!(c.run(&own, "unknown"), None);
        own.replaced = true;
        assert_eq!(c.run(&own, NEW), None);
        assert_eq!(c.recorded(), None);
        own.replaced = false;
        std::fs::remove_file(c.home.path().join(VERSION_FILE)).expect("no home yet");
        assert_eq!(c.run(&own, NEW), None);
        assert_eq!(c.recorded(), None);
    }

    #[test]
    fn a_record_that_does_not_read_is_made_again() {
        let c = Computer::new();
        let new = c.program("new-one", NEW);
        for text in ["", "{", r#"{"version": "rm -rf"}"#] {
            std::fs::write(Area::Program.path(c.home.path()), text).expect("write");
            assert_eq!(c.run(&new, NEW), None, "{text}");
            assert_eq!(c.recorded().as_deref(), Some(NEW), "{text}");
        }
    }
}
