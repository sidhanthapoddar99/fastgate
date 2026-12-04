use super::*;

#[test]
fn a_nonplain_intervening_mutation_cannot_prefill_an_empty_directory() {
    let build = Build::new();
    fs::write(&build.entry, "foreign inode").unwrap();
    let foreign = change(2, "linkat", &build.dir.join("sub/../dep-lib"));
    let from = change(2, "linkat", &build.target.join("outside"));
    let create = open(3, &build.entry, "O_RDWR|O_CREAT");
    assert!(
        !build
            .prove(&[build.mkdir(), from, foreign, create.clone()])
            .proves(&create)
    );
}

#[test]
fn an_unproven_alias_mutation_cannot_supply_a_new_regular_generation() {
    let build = Build::new();
    let alias = build._tmp.path().join("alias");
    std::os::unix::fs::symlink(&build.dir, &alias).unwrap();
    fs::write(&build.entry, "foreign inode").unwrap();
    let foreign = change(2, "symlinkat", &alias.join("dep-lib"));
    let create = open(3, &build.entry, "O_RDWR|O_CREAT");
    assert!(
        !build
            .prove(&[build.mkdir(), foreign, create.clone()])
            .proves(&create)
    );
}

#[test]
fn an_alias_inside_the_target_can_hide_a_foreign_mutation() {
    let build = Build::new();
    let alias = build.target.join("preexisting-symlink");
    std::os::unix::fs::symlink(&build.dir, &alias).unwrap();
    fs::write(&build.entry, "foreign inode").unwrap();
    let foreign = change(2, "symlinkat", &alias.join("dep-lib"));
    let create = open(3, &build.entry, "O_RDWR|O_CREAT");
    assert!(
        !build
            .prove(&[build.mkdir(), foreign, create.clone()])
            .proves(&create)
    );
}

#[test]
fn a_retired_intermediate_alias_cannot_supply_a_new_regular_generation() {
    let build = Build::new();
    let outside = build._tmp.path().join("alias");
    let alias = build.dir.join("former-alias");
    fs::write(&build.entry, "foreign inode").unwrap();
    let install = change(2, "symlinkat", &outside.join("former-alias"));
    let foreign = change(3, "mknodat", &alias.join("dep-lib"));
    let clear = change(4, "unlinkat", &outside.join("former-alias"));
    let create = open(5, &build.entry, "O_RDWR|O_CREAT");
    assert!(
        !build
            .prove(&[build.mkdir(), install, foreign, clear, create.clone()])
            .proves(&create)
    );
}

#[test]
fn a_replaced_intermediate_alias_cannot_supply_a_new_regular_generation() {
    let build = Build::new();
    let outside = build._tmp.path().join("alias");
    let alias = build.dir.join("former-alias");
    fs::create_dir(&alias).unwrap();
    fs::write(&build.entry, "foreign inode").unwrap();
    let install = change(2, "symlinkat", &outside.join("former-alias"));
    let foreign = change(3, "mknodat", &alias.join("dep-lib"));
    let clear = change(4, "unlinkat", &outside.join("former-alias"));
    let replace = change(5, "mkdirat", &alias);
    let create = open(6, &build.entry, "O_RDWR|O_CREAT");
    assert!(
        !build
            .prove(&[
                build.mkdir(),
                install,
                foreign,
                clear,
                replace,
                create.clone()
            ])
            .proves(&create)
    );
}
