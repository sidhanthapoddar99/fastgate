use super::*;
use crate::contract::{Runner, Schedule};
use crate::verdict_cache::behind::checkout;
use crate::verdict_cache::tests::committed_checkout;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, Run, load};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Counts how often somebody reads the texts of its settings.
#[derive(Default)]
struct Counting(AtomicUsize);

impl Language for Counting {
    fn runs(&self, _run: &Run) -> bool {
        true
    }

    fn runner<'a>(&'a self, _: &'a Run, _: Schedule<'a>) -> Option<Box<dyn Runner + 'a>> {
        None
    }

    fn named_in(&self, settings: &BTreeSet<PathBuf>, _cwd: &Path) -> BTreeSet<PathBuf> {
        self.0.fetch_add(1, Ordering::SeqCst);
        settings.clone()
    }
}

fn project(dir: &Path) -> Loaded {
    let write = |file: &str, text: &str| std::fs::write(dir.join(file), text).expect("a file");
    std::fs::create_dir_all(dir.join(".fastgate/boundaries")).expect("a folder");
    write(".fastgate/boundaries/all.yaml", "paths: ['**']\n");
    for file in [".fastgate/fastgate.yaml", "own.config", "web.config"] {
        write(file, "");
    }
    let main = dir.join(".fastgate/fastgate.yaml");
    committed_checkout(dir);
    load(&LoadOptions::files_only(Find::File(main))).unwrap_or_else(|why| panic!("{why:#?}"))
}

/// A run looks at the files at least twice, and settings can be hundreds of files.
#[test]
fn a_later_look_reads_the_settings_again_only_when_one_of_them_changed() {
    let dir = tempfile::tempdir().expect("a folder");
    let loaded = project(dir.path());
    let (language, texts) = (Counting::default(), Texts::default());
    let settings = ["own.config", "web.config"].map(str::to_owned);
    let look = |cwd: &str, settings: &[String]| {
        let own = Own {
            language: &language,
            tool: "vitest",
            cwd: Path::new(cwd),
            settings,
        };
        texts.of(&checkout(&loaded).expect("a look"), &own).len()
    };
    let read = || language.0.load(Ordering::SeqCst);
    assert_eq!(
        (look("", &settings), look("", &settings), read()),
        (2, 2, 1)
    );
    assert_eq!((look("web", &settings), read()), (2, 2), "another folder");
    assert_eq!((look("", &settings[..1]), read()), (1, 3), "other settings");
    std::fs::write(dir.path().join("web.config"), "more").expect("a file");
    assert_eq!((look("", &settings), read()), (2, 4), "another text");
    let unknown = ["none.config".to_owned()];
    assert_eq!((look("", &unknown), look("", &unknown), read()), (1, 1, 6));
}
