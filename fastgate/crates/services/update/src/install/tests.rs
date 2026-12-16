use super::*;
use crate::testing::Releases;
use std::cell::Cell;

/// An installed program in a folder of its own.
struct Installed {
    dir: tempfile::TempDir,
    program: PathBuf,
}

const OLD_BYTES: &str = "the old program";

impl Installed {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let program = dir.path().join("fastgate");
        std::fs::write(&program, OLD_BYTES).expect("the program");
        Self { dir, program }
    }

    fn bytes(&self) -> String {
        std::fs::read_to_string(&self.program).expect("the program")
    }

    /// Nothing but the program is left in its folder.
    fn is_tidy(&self) {
        let names = std::fs::read_dir(self.dir.path()).expect("the folder");
        let names: Vec<_> = names.flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, ["fastgate"]);
    }

    fn update(&self, releases: &Releases, version: &str) -> fastgate_diag::Result<()> {
        let source = releases.source();
        let release = source.named(version)?;
        install(&source, &release, &self.program, false, &|| Ok(()))
    }

    /// The update is refused with this code and changes nothing.
    fn refuses(&self, releases: &Releases, version: &str, id: &str) -> String {
        let error = self.update(releases, version).expect_err("refused");
        assert_eq!(error.code.id, id, "{error}");
        assert_eq!(self.bytes(), OLD_BYTES);
        self.is_tidy();
        error.cause
    }
}

#[test]
fn a_release_takes_the_program_s_place_and_leaves_nothing_beside_it() {
    use std::os::unix::fs::PermissionsExt;
    let (releases, here) = (Releases::new(), Installed::new());
    releases.add("0.3.2");
    here.update(&releases, "0.3.2").expect("updated");
    assert!(here.bytes().contains("fastgate 0.3.2"));
    let mode = here.program.metadata().expect("there").permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    here.is_tidy();
}

#[test]
fn a_link_to_the_program_stays_a_link() {
    let (releases, here) = (Releases::new(), Installed::new());
    releases.add("0.3.2");
    let links = tempfile::tempdir().expect("a folder");
    let link = links.path().join("fastgate");
    std::os::unix::fs::symlink(&here.program, &link).expect("a link");
    let source = releases.source();
    let release = source.named("0.3.2").expect("there");
    install(&source, &release, &link, false, &|| Ok(())).expect("updated");
    assert!(link.symlink_metadata().expect("there").is_symlink());
    assert!(here.bytes().contains("fastgate 0.3.2"));
}

#[test]
fn a_file_with_another_sum_is_refused() {
    let (releases, here) = (Releases::new(), Installed::new());
    releases.add("0.3.2");
    let archive = crate::source::archive().expect("a system with a release");
    releases.sums("0.3.2", &format!("{}  {archive}\n", "ab".repeat(32)));
    let cause = here.refuses(&releases, "0.3.2", code::UPDATE_MISMATCH.id);
    assert!(cause.contains("SHA-256"), "{cause}");
}

#[test]
fn a_program_that_says_another_version_is_refused() {
    let (releases, here) = (Releases::new(), Installed::new());
    releases.add_saying("0.3.2", "fastgate 0.3.1");
    let cause = here.refuses(&releases, "0.3.2", code::UPDATE_MISMATCH.id);
    assert!(cause.contains("fastgate 0.3.1"), "{cause}");
}

#[test]
fn a_release_without_its_file_is_refused() {
    let (releases, here) = (Releases::new(), Installed::new());
    releases.add("0.3.2");
    let archive = crate::source::archive().expect("a system with a release");
    std::fs::remove_file(releases.folder("0.3.2").join(archive)).expect("removed");
    here.refuses(&releases, "0.3.2", code::UPDATE_UNREADABLE.id);
}

#[test]
fn a_run_that_starts_during_the_download_stops_the_change() {
    let (releases, here) = (Releases::new(), Installed::new());
    releases.add("0.3.2");
    let source = releases.source();
    let release = source.named("0.3.2").expect("there");
    let asked = Cell::new(0);
    let ready = || {
        asked.set(asked.get() + 1);
        match asked.get() {
            1 => Ok(()),
            _ => Err(Diagnostic::error(&code::UPDATE_RUN_ACTIVE, "a run").boxed()),
        }
    };
    let error = install(&source, &release, &here.program, false, &ready).expect_err("refused");
    assert_eq!(error.code.id, code::UPDATE_RUN_ACTIVE.id);
    assert_eq!(asked.get(), 2);
    assert_eq!(here.bytes(), OLD_BYTES);
    here.is_tidy();
}

#[test]
fn a_second_update_is_refused_until_the_first_one_s_folder_is_old() {
    let (releases, here) = (Releases::new(), Installed::new());
    releases.add("0.3.2");
    let work = here.dir.path().join(WORK);
    std::fs::create_dir(&work).expect("another update");
    let error = here.update(&releases, "0.3.2").expect_err("refused");
    assert_eq!(error.code.id, code::UPDATE_NOT_PLACED.id);
    assert!(error.cause.contains("another update is running"), "{error}");
    assert!(work.exists(), "the other update's folder stays");
    let before = std::time::SystemTime::now() - STALE - Duration::from_secs(1);
    let folder = File::open(&work).expect("the folder");
    folder.set_modified(before).expect("made old");
    here.update(&releases, "0.3.2").expect("updated");
    here.is_tidy();
}

#[test]
fn the_old_program_goes_aside_and_comes_back_when_the_new_one_cannot_take_its_place() {
    let here = Installed::new();
    let (new, aside) = (
        here.dir.path().join("new"),
        here.dir.path().join(format!("{OLD}7.exe")),
    );
    swap(&new, &here.program, Some(&aside)).expect_err("there is no new program");
    assert_eq!(here.bytes(), OLD_BYTES);
    assert!(!aside.exists());

    std::fs::write(&new, "new").expect("the new program");
    swap(&new, &here.program, Some(&aside)).expect("swapped");
    assert_eq!(here.bytes(), "new");
    assert_eq!(std::fs::read_to_string(&aside).expect("aside"), OLD_BYTES);
    sweep(here.dir.path());
    here.is_tidy();

    std::fs::write(&new, "newer").expect("the newer program");
    swap(&new, &here.program, None).expect("swapped in one step");
    assert_eq!(here.bytes(), "newer");
    here.is_tidy();
}
