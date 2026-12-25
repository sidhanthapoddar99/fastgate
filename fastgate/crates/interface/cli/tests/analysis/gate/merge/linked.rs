//! A merge whose project file is a link: the merged tree decides where it leads, and a file that no
//! commit holds decides nothing.

use super::{Diverged, MAIN, MERGE, tip};
use crate::common::{LIGHT_JOBS, code, commit, git, guard_off};
use std::path::Path;

/// Makes the project file of the checkout `dir` a link to `to`, which is seen from `.fastgate/`.
fn link_main(dir: &Path, to: &str) {
    let main = dir.join(MAIN);
    std::fs::remove_file(&main).unwrap();
    std::os::unix::fs::symlink(to, main).unwrap();
}

/// The project file is a link the branch points elsewhere: main's `fastgate.yaml` leads to
/// `green.yaml`, and the branch's leads to `red.yaml`, whose gate cannot pass, because it leaves
/// out a check that a boundary has. Both files stay in both.
#[test]
fn the_merge_gates_the_config_the_branchs_link_selects() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    let red = format!("{MERGE}gate: {{ without: [lint] }}\n");
    crate::common::write(root, "green.yaml", MERGE);
    crate::common::write(root, "red.yaml", &red);
    link_main(root, "../green.yaml");
    commit(root, "the project file is a link to green.yaml");
    git(slot, &["merge", "-q", "--no-edit", "main"]);
    link_main(slot, "../red.yaml");
    commit(slot, "the branch selects red.yaml");
    let base = tip(root, "main");
    let (doc, out) = diverged
        .sample
        .json_env(&["merge", "feature"], &[LIGHT_JOBS]);
    assert_ne!(code(&out), 0, "the branch's config cannot pass: {doc:#}");
    assert_eq!(doc["stopped_at"], "gate", "{doc:#}");
    assert_eq!(tip(root, "main"), base, "main did not move");
}

/// The branch's tracked project link selects an ignored local config: the commit does not hold
/// what the gate would read, so nothing lands.
#[test]
fn a_tracked_link_to_an_ignored_config_lands_nothing() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    crate::common::write(root, ".git/info/exclude", "local.yaml\n");
    crate::common::write(slot, "local.yaml", MERGE);
    link_main(slot, "../local.yaml");
    commit(slot, "the project file links to an ignored local config");
    let base = tip(root, "main");
    let (doc, out) = diverged
        .sample
        .json_env(&["merge", "feature"], &[LIGHT_JOBS]);
    assert_ne!(code(&out), 0, "the commit lacks its config: {doc:#}");
    assert_eq!(doc["stopped_at"], "gate", "{doc:#}");
    let said = doc.to_string();
    assert!(
        said.contains("local.yaml") && said.contains("does not track"),
        "{doc:#}"
    );
    assert_eq!(tip(root, "main"), base, "main did not move");
}

/// The branch's project link reaches its config through a folder link that only the branch's
/// checkout has, and git ignores: the commit alone cannot select that config, so nothing lands.
#[test]
fn an_ignored_folder_link_on_the_way_to_the_config_lands_nothing() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    crate::common::write(root, ".git/info/exclude", "selected\n");
    crate::common::write(slot, "green/gate.yaml", MERGE);
    link_main(slot, "../selected/gate.yaml");
    commit(
        slot,
        "the project file reaches its config through `selected`",
    );
    std::os::unix::fs::symlink("green", slot.join("selected")).unwrap();
    let base = tip(root, "main");
    let (doc, out) = diverged
        .sample
        .json_env(&["merge", "feature"], &[LIGHT_JOBS]);
    assert_ne!(
        code(&out),
        0,
        "the commit cannot select its config: {doc:#}"
    );
    let said = doc.to_string();
    assert!(
        said.contains("selected") && said.contains("does not track"),
        "{doc:#}"
    );
    assert_eq!(tip(root, "main"), base, "main did not move");
}
