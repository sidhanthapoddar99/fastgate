//! On a new machine, or in a new checkout, only the target's own `wrap` may lead to the project's
//! Cargo, such as `mise exec --`, while the version manager's own `cargo` refuses to start. The key
//! asks the Cargo that the runner starts, so the first run there stores its passes like any other.

use super::cold_build::{assert_first_run_counts, stored};
use super::{Checkout, DECLARED, LEAF2_ASSERT_3, ONE_THREAD, targets};
use crate::common::manager::Manager;
use crate::common::{target, write_script};
use std::path::Path;

const LEAVES: [&str; 2] = ["leaf", "leaf2"];
const REFUSED: &str = "#!/bin/sh\necho 'the config file is not trusted' >&2\nexit 1\n";

/// Two targets that start everything under a `wrap`, which finds its programs in the last folder of
/// `PATH` before all others. Gives that folder too.
fn wrapped(share: &str) -> (Checkout, std::path::PathBuf) {
    let wrap = r#"wrap = ['sh', '-c', 'PATH="${PATH##*:}:$PATH" exec "$0" "$@"']"#;
    let config = format!(
        "{share}{}",
        targets(&LEAVES, &format!("{DECLARED}{wrap}\n"))
    );
    let mut checkout = Checkout::two_leaves(&config, LEAF2_ASSERT_3, LEAF2_ASSERT_3);
    let inner = checkout.tools.path().join("inner");
    std::fs::create_dir(&inner).expect("the folder of the wrap");
    let first = checkout.path.split(':').next().expect("a folder");
    std::fs::copy(Path::new(first).join("cargo"), inner.join("cargo")).expect("cargo");
    std::os::unix::fs::symlink(real("rustc"), inner.join("rustc")).expect("rustc");
    checkout.path = format!("{}:{}", checkout.path, inner.display());
    (checkout, inner)
}

/// The file of `tool` that the toolchain of this test starts.
fn real(tool: &str) -> std::path::PathBuf {
    let path = std::env::var_os("PATH").expect("PATH");
    let mut found = std::env::split_paths(&path).map(|folder| folder.join(tool));
    found.find(|file| file.is_file()).expect("the tool")
}

/// Puts a `cargo` and a `rustc` that say `script` before every other one but those of the `wrap`.
fn in_front(checkout: &mut Checkout, script: &str) {
    let bin = checkout.tools.path().join("manager");
    std::fs::create_dir(&bin).expect("a version manager");
    for tool in ["cargo", "rustc"] {
        write_script(&bin.join(tool), script);
    }
    checkout.path = format!("{}:{}", bin.display(), checkout.path);
}

#[test]
fn the_first_run_stores_a_pass_when_only_the_wrap_leads_to_cargo() {
    for (share, names) in [(ONE_THREAD, &LEAVES[..]), ("", &LEAVES), ("", &["leaf"])] {
        let (mut checkout, _) = wrapped(share);
        in_front(&mut checkout, REFUSED);
        assert_first_run_counts(&checkout, names);
    }
}

/// A pass names the compiler that the `wrap` chose, not the one that `PATH` shows without it.
#[test]
fn another_compiler_under_the_wrap_runs_the_targets_again() {
    let (checkout, inner) = wrapped(ONE_THREAD);
    assert_first_run_counts(&checkout, &LEAVES);
    let rustc = inner.join("rustc");
    std::fs::remove_file(&rustc).expect("the old compiler");
    let real = real("rustc");
    let script = format!(
        "#!/bin/sh\n'{}' \"$@\" || exit\ncase \"$*\" in -vV) echo 'patched: yes';; esac\n",
        real.display()
    );
    write_script(&rustc, &script);
    let (doc, exit) = checkout.run(&LEAVES);
    assert_eq!(exit, 0, "{doc}");
    for name in LEAVES {
        assert_eq!(target(&doc, name)["cache"]["state"], "fresh", "{doc}");
        assert!(stored(&doc, name), "{doc}");
    }
}

/// Two targets that start everything under `manager`.
fn managed(manager: &Manager) -> Checkout {
    let config = targets(&LEAVES, &format!("{DECLARED}{}\n", manager.wrap()));
    let config = format!("{ONE_THREAD}{config}");
    Checkout::two_leaves(&config, LEAF2_ASSERT_3, LEAF2_ASSERT_3)
}

#[track_caller]
fn assert_all_run_again(checkout: &Checkout) {
    let (doc, exit) = checkout.run(&LEAVES);
    assert_eq!(exit, 0, "{doc}");
    for name in LEAVES {
        assert_eq!(target(&doc, name)["cache"]["state"], "fresh", "{doc}");
    }
}

/// The `wrap` leads Cargo to another compiler with `RUSTC`, while the `rustc` on `PATH` stays.
#[test]
fn another_compiler_that_the_wrap_names_runs_the_targets_again() {
    let manager = Manager::new("");
    let patched = manager.dir().join("rustc-of-the-wrap");
    let script = |said: &str| {
        let real = real("rustc");
        let real = real.display();
        let own = format!("case \"$*\" in -vV) echo 'patched: {said}';; esac");
        write_script(
            &patched,
            &format!("#!/bin/sh\n'{real}' \"$@\" || exit\n{own}\n"),
        );
    };
    script("one");
    manager.sets(&format!("RUSTC='{}'", patched.display()));
    let checkout = managed(&manager);
    assert_first_run_counts(&checkout, &LEAVES);
    script("two");
    assert_all_run_again(&checkout);
}

/// The compiler stays the same, and only the settings of the `wrap` say another value.
#[test]
fn another_value_that_the_wrap_sets_runs_the_targets_again() {
    let manager = Manager::new("FLAVOUR=one");
    let checkout = managed(&manager);
    assert_first_run_counts(&checkout, &LEAVES);
    manager.sets("FLAVOUR=two");
    assert_all_run_again(&checkout);
}
