//! What a target that always runs counts beside the inputs that its language names.

use super::*;
use crate::verdict_cache::Always;
use fastgate_workspace::config::keys::target::CacheInputs;

/// Rust names the folders that a build reads, and an ignored link is in none of them. A test can
/// still read through it, and what lies behind it is no file of the checkout.
#[test]
fn a_rust_target_that_always_runs_counts_the_files_behind_an_ignored_link() {
    let mut c = Checkout::new(vec!["t".into()], |_| "read.txt");
    let target = c.loaded.project.target.get_mut("t.unit").unwrap();
    target.value.cache_inputs = CacheInputs::Never;
    let beside = c.dir.path().join("beside");
    fs::create_dir(&beside).unwrap();
    fs::write(beside.join("list.txt"), "one").unwrap();
    c.write(".gitignore", "/linked\n");
    std::os::unix::fs::symlink(&beside, c.loaded.root.join("linked")).unwrap();

    let answers = |name: &str| {
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let dir = c.claim(name);
        let run = c.run(&c.home, &dir, &languages);
        let mut run = run.with_always(Always::Answers);
        let decided = run.decide_all(&c.asked(&c.names));
        if !decided.reused.contains_key("t.unit") {
            run.mark("t.unit", Mark::Start);
        }
        run.finish(&passing_report(&c.names), Ok(()));
        decided.reused.contains_key("t.unit")
    };
    assert!(!answers("first"), "no pass is there");
    assert!(answers("again"), "nothing changed");
    fs::write(beside.join("list.txt"), "two").unwrap();
    assert!(!answers("edited"), "a file behind the link changed");
}
