//! Links through the store, each checked against what a bare link of the same words makes at the
//! same moment. Each worktree holds a library `q` that gives its own number, and the program
//! prints it.

use super::*;
use crate::sharing::link::words;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

mod needed;

const MAIN: &str =
    "#include <stdio.h>\nint q(void);\nint main(void) { printf(\"%d\", q()); return 0; }\n";

struct Lab {
    dir: tempfile::TempDir,
    store: Store,
    /// A driver that runs `after` once, after the first link once it is armed.
    cc: PathBuf,
}

impl Lab {
    /// `None` when this machine has no `gcc`.
    fn new() -> Option<Self> {
        let works = Command::new("gcc").arg("--version").output();
        if !works.is_ok_and(|out| out.status.success()) {
            eprintln!("ignored: `gcc` is not installed here");
            return None;
        }
        let dir = tempfile::tempdir().expect("a folder");
        let store = Store::at(dir.path().join("all/compiled"));
        store.make().expect("the store");
        let cc = dir.path().join("bin/cc");
        let after = dir.path().join("after").display().to_string();
        let script = format!(
            "#!/bin/sh\ngcc \"$@\"; rc=$?\nif [ -e '{after}' ]; then sh '{after}'; rm '{after}'; fi\nexit $rc\n"
        );
        write(&cc, &script);
        fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).expect("a program");
        Some(Self { dir, store, cc })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// A worktree whose library in `libs` gives `number`, with its build folder and object.
    fn tree(&self, tree: &str, number: u32) {
        let root = self.path(&format!("trees/{tree}"));
        library(&root.join("libs"), number);
        let folder = self.path(&format!("all/{tree}"));
        let build = folder.join("build");
        write(&build.join("main.c"), MAIN);
        gcc(&build, &["-c", "main.c", "-o", "main.o"]);
        symlink(&root, folder.join("fastgate-checkout")).expect("the link");
    }

    /// Runs `command` in `tree`'s checkout after the next link that runs.
    fn arm(&self, tree: &str, command: &str) {
        let root = self.path(&format!("trees/{tree}"));
        write(
            &self.path("after"),
            &format!("cd '{}' && {command}\n", root.display()),
        );
    }

    /// Links `tree` through the store with `flags` before the library, then bare, and gives what
    /// each program printed and how the store did.
    fn link(&self, tree: &str, flags: &[&str], env: &[(&str, &str)]) -> (String, String, String) {
        settle();
        let folder = self.path(&format!("all/{tree}"));
        let cwd = folder.join("build");
        let mut given = vec!["main.o", "-o", "prog"];
        given.extend(flags);
        given.extend(["-L../fastgate-checkout/libs", "-lq"]);
        let given: Vec<OsString> = given.into_iter().map(OsString::from).collect();
        let call = words::read(&given).expect("a call the store takes");
        let get = |name: &str| env.iter().find(|(n, _)| *n == name).map(|(_, v)| v.into());
        let all = self.path("all");
        let at = At {
            store: &self.store,
            folder: &folder,
            all: &all,
            cwd: &cwd,
            identity: "cc",
            env: &get,
        };
        let ended = link(&at, self.cc.as_os_str(), &call).expect("a link");
        assert_eq!(
            ended.code,
            Some(0),
            "{}",
            String::from_utf8_lossy(&ended.stderr)
        );
        let cached = printed(&cwd);
        gcc(
            &cwd,
            &given
                .iter()
                .map(|word| word.to_str().expect("text"))
                .collect::<Vec<_>>(),
        );
        let how = ended.how.split(':').next().unwrap_or_default().to_owned();
        (cached, printed(&cwd), how)
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a folder")).expect("its folder");
    fs::write(path, text).expect("a file");
}

/// Writes `libq.a` in `dir`, whose `q` gives `number`.
fn library(dir: &Path, number: u32) {
    write(
        &dir.join("q.c"),
        &format!("int q(void) {{ return {number}; }}\n"),
    );
    gcc(dir, &["-c", "q.c", "-o", "q.o"]);
    let made = Command::new("ar")
        .args(["rcs", "libq.a.new", "q.o"])
        .current_dir(dir)
        .status();
    assert!(made.expect("ar").success());
    fs::rename(dir.join("libq.a.new"), dir.join("libq.a")).expect("the library");
}

/// The command that makes `libq.a` in `dir` give `number`, for a race.
fn library_command(dir: &str, number: u32) -> String {
    format!(
        "mkdir -p {dir} && cd {dir} && echo 'int q(void) {{ return {number}; }}' > q.c && \
         gcc -c q.c -o q.o && ar rcs libq.a.new q.o && mv libq.a.new libq.a"
    )
}

fn gcc(cwd: &Path, words: &[&str]) {
    let done = Command::new("gcc").args(words).current_dir(cwd).status();
    assert!(done.expect("gcc").success(), "gcc {words:?}");
}

/// What the linked program prints. The store writes the program in this process, and a child that
/// another test starts during the write holds it open, so starting it could fail with "text file
/// busy". `cp` writes the copy that runs here, and no other test's child can hold that one.
fn printed(cwd: &Path) -> String {
    let out = Command::new("sh")
        .args(["-c", "cp prog prog.run && exec ./prog.run"])
        .current_dir(cwd)
        .output()
        .expect("the program");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Lets the clock pass every file written so far, so the race rule keeps what is linked next.
fn settle() {
    std::thread::sleep(Duration::from_millis(30));
}

#[test]
fn a_link_is_kept_then_taken_in_the_same_and_another_worktree() {
    let Some(lab) = Lab::new() else { return };
    lab.tree("a", 1);
    lab.tree("b", 1);
    assert_eq!(
        lab.link("a", &[], &[]),
        ("1".into(), "1".into(), "kept".into())
    );
    assert_eq!(
        lab.link("a", &[], &[]),
        ("1".into(), "1".into(), "hit".into())
    );
    assert_eq!(
        lab.link("b", &[], &[]),
        ("1".into(), "1".into(), "hit".into())
    );
}

#[test]
fn a_changed_library_is_no_hit() {
    let Some(lab) = Lab::new() else { return };
    lab.tree("a", 1);
    lab.tree("b", 2);
    assert_eq!(lab.link("a", &[], &[]).2, "kept");
    assert_eq!(
        lab.link("b", &[], &[]),
        ("2".into(), "2".into(), "kept".into())
    );
}

#[test]
fn a_library_now_found_in_an_earlier_folder_is_no_hit() {
    let Some(lab) = Lab::new() else { return };
    lab.tree("a", 1);
    let first = ["-L../fastgate-checkout/first"];
    assert_eq!(lab.link("a", &first, &[]).2, "kept");
    library(&lab.path("trees/a/first"), 3);
    assert_eq!(
        lab.link("a", &first, &[]),
        ("3".into(), "3".into(), "kept".into())
    );
}

#[test]
fn a_library_changed_during_the_link_is_not_kept() {
    let Some(lab) = Lab::new() else { return };
    lab.tree("a", 1);
    lab.tree("b", 5);
    // The first link asks the driver about itself, which runs it before any race is armed.
    assert_eq!(lab.link("a", &[], &[]).2, "kept");
    lab.arm("b", &library_command("libs", 6));
    let (cached, _, how) = lab.link("b", &[], &[]);
    assert_eq!((cached.as_str(), how.as_str()), ("5", "compiled"));
    assert_eq!(
        lab.link("b", &[], &[]),
        ("6".into(), "6".into(), "kept".into())
    );
}

#[test]
fn a_variable_the_linker_reads_is_keyed_and_one_that_writes_a_file_is_refused() {
    let Some(lab) = Lab::new() else { return };
    lab.tree("a", 1);
    assert_eq!(lab.link("a", &[], &[]).2, "kept");
    let run_path = [("LD_RUN_PATH", "/nowhere")];
    assert_eq!(lab.link("a", &[], &run_path).2, "kept");
    let folder = lab.path("all/a");
    let cwd = folder.join("build");
    let all = lab.path("all");
    // One writes another file, and one names a program the key cannot see change.
    for refused in ["LLD_REPRODUCE", "COLLECT_LTO_WRAPPER"] {
        let get = |name: &str| (name == refused).then(|| OsString::from("/w"));
        let at = At {
            store: &lab.store,
            folder: &folder,
            all: &all,
            cwd: &cwd,
            identity: "cc",
            env: &get,
        };
        let given: Vec<OsString> = ["main.o", "-o", "prog"].map(OsString::from).into();
        let call = words::read(&given).expect("a call");
        assert!(link(&at, lab.cc.as_os_str(), &call).is_err(), "{refused}");
    }
}

#[test]
fn the_loader_variables_add_folders_and_an_empty_part_is_the_build_folder() {
    let env = |name: &str| match name {
        "LD_LIBRARY_PATH" => Some(OsString::from("/a::b")),
        "LD_RUN_PATH" => Some(OsString::from("/r")),
        _ => None,
    };
    assert_eq!(
        loader_folders(&env),
        Ok(vec!["/r".into(), "/a".into(), ".".into(), "b".into()])
    );
    assert_eq!(loader_folders(&|_: &str| None), Ok(Vec::new()));
}

#[test]
fn every_file_the_linker_opened_is_looked_for_by_its_name() {
    assert_eq!(found_as("/x/crt1.o"), ["crt1.o"]);
    assert_eq!(found_as("/x/engine.so"), ["engine.so"]);
    assert_eq!(
        found_as("/x/libbar.so.1"),
        ["libbar.so", "libbar.a", "libbar.so.1"]
    );
}

#[test]
fn a_loader_variable_with_a_sign_the_linker_fills_in_is_no_folder() {
    let env = |name: &str| (name == "LD_RUN_PATH").then(|| OsString::from("$ORIGIN/lib"));
    assert!(loader_folders(&env).is_err());
}
