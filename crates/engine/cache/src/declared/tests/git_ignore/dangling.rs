use super::*;
use std::os::unix::fs::symlink;

fn store() -> (Fixture, PathBuf) {
    let fixture = fixture("", "");
    let root = &fixture.project.root;
    fs::write(root.join(".gitignore"), "/app/node_modules/\n/ignored/\n").unwrap();
    fs::write(root.join("bun.lock"), "locked").unwrap();
    let store = root.join("app/node_modules");
    fs::create_dir_all(store.join(".bin")).unwrap();
    (fixture, store)
}

#[test]
fn studio_shape_hits_until_the_dangling_store_link_resolves() {
    let (fixture, store) = store();
    fs::create_dir(store.join("detect-libc")).unwrap();
    symlink(
        "../detect-libc/bin/detect-libc.js",
        store.join(".bin/detect-libc"),
    )
    .unwrap();
    prime_run(&fixture);

    fs::create_dir(store.join("detect-libc/bin")).unwrap();
    fs::write(store.join("detect-libc/bin/detect-libc.js"), "tool").unwrap();
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

#[test]
fn retargeting_an_in_store_link_changes_a_dangling_chain_key() {
    let (fixture, store) = store();
    fs::create_dir_all(store.join("package/real")).unwrap();
    let alias = store.join("package/alias");
    symlink("real", &alias).unwrap();
    symlink("../package/alias/missing", store.join(".bin/tool")).unwrap();
    prime_run(&fixture);

    fs::remove_file(&alias).unwrap();
    // The intermediate live link and the missing name resolve the same way.
    symlink("./real", alias).unwrap();
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

#[test]
fn when_the_missing_name_leads_outside_the_store_the_live_link_rules_apply() {
    let (fixture, store) = store();
    symlink("../missing", store.join(".bin/tool")).unwrap();
    prime_run(&fixture);

    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("exists"), "outside").unwrap();
    symlink(outside.path().join("exists"), store.join("missing")).unwrap();
    let Err(error) = fixture.run_inputs() else {
        panic!("a newly resolved external link supplied cache inputs");
    };
    assert!(
        error.0.contains("outside the declared project"),
        "{error:?}"
    );
}

#[test]
fn an_external_dangling_chain_still_refuses_even_when_the_direct_link_is_unchanged() {
    let (fixture, store) = store();
    let outside = fixture.project.root.join("ignored");
    fs::create_dir(&outside).unwrap();
    let alias = outside.join("alias");
    let link = store.join(".bin/tool");
    symlink("../../../ignored/alias", &link).unwrap();
    for target in ["missing-a", "missing-b"] {
        symlink(target, &alias).unwrap();
        let Err(error) = fixture.run_inputs() else {
            panic!("an unkeyed external link supplied cache inputs");
        };
        assert!(error.0.contains("app/node_modules/.bin/tool"), "{error:?}");
        fs::remove_file(&alias).unwrap();
    }
}
