//! A shared library that another one needs. The linker finds it through the folders of the
//! words and the variables, as it finds a `-l` library, so a new file of its name in an earlier
//! folder changes the link.

use super::*;

/// `tree` with `libs/libfoo.so`, which needs the library `needed` in `dir2`, and the object
/// `uses.o`, whose program says whether `foo` gives 2.
fn shared(lab: &Lab, tree: &str, needed: &str) {
    lab.tree(tree, 1);
    let root = lab.path(&format!("trees/{tree}"));
    fs::create_dir_all(root.join("dir1")).expect("dir1");
    library_of(&root.join("dir2"), needed, "int bar(void) { return 1; }");
    write(
        &root.join("libs/foo.c"),
        "int bar(void);\nint foo(void) { return bar() + 1; }\n",
    );
    let needed = format!("../dir2/{needed}");
    gcc(
        &root.join("libs"),
        &["-shared", "-fPIC", "-o", "libfoo.so", "foo.c", &needed],
    );
    let build = lab.path(&format!("all/{tree}/build"));
    write(
        &build.join("uses.c"),
        "int foo(void);\nint main(void) { return foo() == 2 ? 0 : 1; }\n",
    );
    gcc(&build, &["-c", "uses.c", "-o", "uses.o"]);
}

/// Writes the shared library `name` in `dir`, with `text` as its source.
fn library_of(dir: &Path, name: &str, text: &str) {
    write(&dir.join("lib.c"), text);
    let soname = format!("-Wl,-soname,{name}");
    gcc(dir, &["-shared", "-fPIC", &soname, "-o", name, "lib.c"]);
}

/// Links `uses.o` in `tree` with `flags` and `env` through the store, then bare, and gives each
/// exit status and how the store did.
fn link_uses(
    lab: &Lab,
    tree: &str,
    flags: &[&str],
    env: &[(&str, &str)],
) -> (Option<i32>, Option<i32>, String) {
    settle();
    let folder = lab.path(&format!("all/{tree}"));
    let cwd = folder.join("build");
    let mut given = vec!["uses.o", "-o", "uses"];
    given.extend(flags);
    given.extend(["-L../fastgate-checkout/libs", "-lfoo"]);
    let given: Vec<OsString> = given.into_iter().map(OsString::from).collect();
    let call = words::read(&given).expect("a call the store takes");
    let get = |name: &str| env.iter().find(|(n, _)| *n == name).map(|(_, v)| v.into());
    let all = lab.path("all");
    let at = At {
        store: &lab.store,
        folder: &folder,
        all: &all,
        cwd: &cwd,
        identity: "cc",
        env: &get,
    };
    let ended = link(&at, lab.cc.as_os_str(), &call).expect("a link");
    let mut bare = Command::new("gcc");
    bare.args(&given)
        .current_dir(&cwd)
        .envs(env.iter().copied());
    let bare = bare.output().expect("gcc").status.code();
    let how = ended.how.split(':').next().unwrap_or_default().to_owned();
    (ended.code, bare, how)
}

#[test]
fn a_needed_library_now_found_in_an_earlier_folder_is_no_hit() {
    let folders = "../fastgate-checkout/dir1:../fastgate-checkout/dir2";
    let rpath_link = format!("-Wl,-rpath-link,{folders}");
    let rpath = format!("-Wl,-rpath,{folders}");
    let none: Vec<(&str, &str)> = Vec::new();
    for (flags, env) in [
        (vec![rpath_link.as_str()], none.clone()),
        (vec![rpath.as_str()], none.clone()),
    ] {
        let Some(lab) = Lab::new() else { return };
        shared(&lab, "a", "libbar.so.1");
        let first = link_uses(&lab, "a", &flags, &env);
        assert_eq!(
            first,
            (Some(0), Some(0), "kept".to_owned()),
            "{flags:?} {env:?}"
        );
        // Now the linker meets a `libbar.so.1` without `bar` first, and the link fails.
        library_of(
            &lab.path("trees/a/dir1"),
            "libbar.so.1",
            "int other(void) { return 0; }",
        );
        let (cached, bare, how) = link_uses(&lab, "a", &flags, &env);
        assert_ne!(bare, Some(0), "{flags:?} {env:?}");
        assert_eq!(
            (cached, how.as_str()),
            (bare, "failed"),
            "{flags:?} {env:?}"
        );
    }
}

#[test]
fn a_needed_library_not_named_lib_is_looked_for_too() {
    let Some(lab) = Lab::new() else { return };
    shared(&lab, "a", "engine.so");
    let rpath_link = "-Wl,-rpath-link,../fastgate-checkout/dir1:../fastgate-checkout/dir2";
    assert_eq!(link_uses(&lab, "a", &[rpath_link], &[]).2, "kept");
    library_of(
        &lab.path("trees/a/dir1"),
        "engine.so",
        "int other(void) { return 0; }",
    );
    let (cached, bare, _) = link_uses(&lab, "a", &[rpath_link], &[]);
    assert_ne!(bare, Some(0));
    assert_eq!(cached, bare);
}

#[test]
fn a_needed_library_now_found_in_a_folder_of_its_users_runpath_is_no_hit() {
    for runpath in ["$ORIGIN/../dir1:$ORIGIN/../dir2", "<root>/dir1:<root>/dir2"] {
        let Some(lab) = Lab::new() else { return };
        shared(&lab, "a", "libbar.so.1");
        let root = lab.path("trees/a");
        let runpath = runpath.replace("<root>", &root.display().to_string());
        let flag = format!("-Wl,-rpath,{runpath}");
        // `libfoo.so` names where its own needs lie, and the link names no folder for them.
        let args = [
            "-shared",
            "-fPIC",
            &flag,
            "-o",
            "libfoo.so",
            "foo.c",
            "../dir2/libbar.so.1",
        ];
        gcc(&root.join("libs"), &args);
        // Found by its whole path, so `$ORIGIN` is a folder outside the build folders.
        let libs = format!("-L{}", root.join("libs").display());
        let first = link_uses(&lab, "a", &[&libs], &[]);
        assert_eq!(first, (Some(0), Some(0), "kept".to_owned()), "{runpath}");
        library_of(
            &root.join("dir1"),
            "libbar.so.1",
            "int other(void) { return 0; }",
        );
        let (cached, bare, _) = link_uses(&lab, "a", &[&libs], &[]);
        assert_ne!(bare, Some(0), "{runpath}");
        assert_eq!(cached, bare, "{runpath}");
    }
}

/// GNU ld fills in `$ORIGIN` with the folder of the path it opened, which may be a link to the
/// library, and another linker may fill in the folder the link leads to. Both are looked in.
#[test]
fn a_linked_librarys_origin_is_both_the_links_folder_and_the_librarys() {
    let Some(lab) = Lab::new() else { return };
    shared(&lab, "a", "libbar.so.1");
    let root = lab.path("trees/a");
    let deep = root.join("real/deep");
    fs::create_dir_all(&deep).expect("a folder");
    let runpath = "-Wl,-rpath,$ORIGIN/dir1";
    let args = [
        "-shared",
        "-fPIC",
        runpath,
        "-o",
        "libfoo.so",
        "../../libs/foo.c",
    ];
    gcc(&deep, &args);
    let link = root.join("libs/libfoo.so");
    fs::remove_file(&link).expect("the old library");
    symlink("../real/deep/libfoo.so", &link).expect("a link");
    let folder = lab.path("all/a");
    let (cwd, all) = (folder.join("build"), lab.path("all"));
    let at = At {
        store: &lab.store,
        folder: &folder,
        all: &all,
        cwd: &cwd,
        identity: "cc",
        env: &|_: &str| None,
    };
    let hash = <Hash>::from(Sha256::digest(fs::read(&link).expect("the library")));
    let path = link.display().to_string();
    let folders = own_folders(&at, &path, &hash).expect("its folders");
    let real = fs::canonicalize(&deep).expect("the real folder");
    let wanted = [root.join("libs/dir1"), real.join("dir1")];
    let wanted = wanted.map(|folder| folder.display().to_string());
    assert_eq!(folders, wanted);
    // A library whose real folder cannot be found links alone.
    fs::remove_file(deep.join("libfoo.so")).expect("the real library");
    assert!(own_folders(&at, &path, &hash).is_err());
}
