//! Fable's cases, each built twice: in the same worktree, and once more in another one. A case is
//! wrong when the program the cache gives prints something other than a build with the bare
//! compiler at the same moment. The build reaches each worktree through the link that CMake's
//! words name, as a shared build does.

use super::*;
use crate::sharing::compile::words;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

mod calls;
mod headers;
mod review;

const LIGHT: &str = "#include <stdio.h>\n#include \"x.h\"\n#ifndef V\n#define V 0\n#endif\nint main() { BODY return 0; }\n";
const NUMBER: &str = "printf(\"%d\", X);";

struct Lab {
    dir: tempfile::TempDir,
    store: Store,
    /// A compiler that runs `before` and `after` around the first compile after each is armed.
    cxx: PathBuf,
}

/// What one build gave: the program's output, or the compiler's failure, and how the cache did.
#[derive(Debug)]
struct Built {
    printed: String,
    how: String,
}

impl Lab {
    /// `None` when this machine has no `g++`.
    fn new() -> Option<Self> {
        let works = Command::new("g++").arg("--version").output();
        if !works.is_ok_and(|out| out.status.success()) {
            eprintln!("ignored: `g++` is not installed here");
            return None;
        }
        let dir = tempfile::tempdir().expect("a folder");
        let store = Store::at(dir.path().join("all/compiled"));
        store.make().expect("the store");
        let cxx = dir.path().join("bin/cxx");
        let arm = |name: &str| dir.path().join(name).display().to_string();
        let script = format!(
            "#!/bin/sh\nif [ -e '{b}' ]; then sh '{b}'; rm '{b}'; fi\ng++ \"$@\"; rc=$?\n\
             if [ -e '{a}' ]; then sh '{a}'; rm '{a}'; fi\nexit $rc\n",
            b = arm("before"),
            a = arm("after")
        );
        write(&cxx, &script);
        fs::set_permissions(&cxx, fs::Permissions::from_mode(0o755)).expect("a program");
        Some(Self { dir, store, cxx })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// A worktree `tree` with `main` as its source and `x.h` in `far`, and its build folder.
    fn tree(&self, tree: &str, main: &str) {
        let root = self.path(&format!("trees/{tree}"));
        write(&root.join("src/main.cpp"), main);
        write(&root.join("src/data.txt"), &format!("data of {tree}\n"));
        write(&root.join("far/x.h"), "#define X 1\n");
        fs::create_dir_all(root.join("near")).expect("near");
        let folder = self.path(&format!("all/{tree}"));
        fs::create_dir_all(folder.join("build")).expect("a build folder");
        symlink(&root, folder.join("fastgate-checkout")).expect("the link");
    }

    fn write(&self, name: &str, text: &str) {
        write(&self.path(name), text);
    }

    /// Runs `command` in `tree`'s checkout as the first compile's race.
    fn arm(&self, when: &str, tree: &str, command: &str) {
        let root = self.path(&format!("trees/{tree}"));
        self.write(when, &format!("cd '{}' && {command}\n", root.display()));
    }

    /// Builds `tree` through the cache, then with the bare compiler, and runs each program.
    fn build(
        &self,
        tree: &str,
        flags: &[&str],
        compiler: Option<(&Path, &str)>,
        env: &[(&str, &str)],
    ) -> (Built, String) {
        settle();
        let folder = self.path(&format!("all/{tree}"));
        let cwd = folder.join("build");
        let given = self.words_with(tree, flags);
        let (compiler, identity) = compiler.unwrap_or((&self.cxx, "cxx"));
        let call = words::call(&given, &folder, &cwd).expect("a call the cache takes");
        self.run_both(&folder, compiler, identity, &call, env)
    }

    /// The words CMake gives the compiler of `tree`.
    fn words(&self, tree: &str) -> Vec<OsString> {
        self.words_with(tree, &[])
    }

    fn words_with(&self, tree: &str, flags: &[&str]) -> Vec<OsString> {
        let folder = self.path(&format!("all/{tree}"));
        let link = folder.join("fastgate-checkout").display().to_string();
        let mut given: Vec<String> = flags
            .iter()
            .map(|flag| flag.replace("<root>", &link))
            .collect();
        given.extend([
            "-O1".to_owned(),
            format!("-I{link}/near"),
            format!("-I{link}/far"),
        ]);
        given.extend(
            [
                "-MD", "-MT", "main.o", "-MF", "main.o.d", "-o", "main.o", "-c",
            ]
            .map(str::to_owned),
        );
        given.push(format!("{link}/src/main.cpp"));
        given.into_iter().map(OsString::from).collect()
    }

    /// Compiles `call` through the cache and then bare, and runs each program.
    fn run_both(
        &self,
        folder: &Path,
        compiler: &Path,
        identity: &str,
        call: &words::Call,
        env: &[(&str, &str)],
    ) -> (Built, String) {
        let cwd = folder.join("build");
        let vars: Vec<(String, OsString)> = env
            .iter()
            .map(|(n, v)| ((*n).to_owned(), OsString::from(v)))
            .collect();
        let get = |name: &str| vars.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
        let all = self.path("all");
        let at = At {
            store: &self.store,
            folder,
            all: &all,
            cwd: &cwd,
            identity,
            env: &get,
        };
        let ended = compile(&at, compiler.as_os_str(), call).expect("a compile");
        let cached = Built {
            printed: run(&cwd, ended.code, &ended.stderr),
            how: ended.how,
        };
        let bare = Command::new(compiler)
            .args(&call.words)
            .current_dir(&cwd)
            .output()
            .expect("g++");
        let bare = run(&cwd, bare.status.code(), &bare.stderr);
        (cached, bare)
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a folder")).expect("its folder");
    fs::write(path, text).expect("a file");
}

/// Lets the clock pass every file written so far, so the race rule keeps what is compiled next.
fn settle() {
    std::thread::sleep(Duration::from_millis(30));
}

/// Links the object in `cwd` and gives what the program printed, or how the compile failed.
fn run(cwd: &Path, code: Option<i32>, stderr: &[u8]) -> String {
    if code != Some(0) {
        let text = String::from_utf8_lossy(stderr);
        return format!(
            "failed: {}",
            text.lines().any(|line| line.contains("error"))
        );
    }
    let linked = Command::new("g++")
        .args(["main.o", "-o", "main"])
        .current_dir(cwd)
        .status();
    assert!(linked.expect("a link").success());
    let out = Command::new("./main")
        .current_dir(cwd)
        .output()
        .expect("the program");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// One case, in the same worktree (`b` is `a`) or in another one. `between` changes the
/// worktree of the second build after the first.
struct Case<'a> {
    main: &'a str,
    flags: [&'a [&'a str]; 2],
    before: Option<&'a str>,
    after: Option<&'a str>,
    between: &'a dyn Fn(&Lab, &str),
}

fn check(name: &str, case: &Case<'_>, hows: [&[&str]; 2]) {
    for (other, hows) in [false, true].into_iter().zip(hows) {
        let Some(lab) = Lab::new() else { return };
        let second = if other { "b" } else { "a" };
        lab.tree("a", case.main);
        if other {
            lab.tree("b", case.main);
        }
        if let Some(command) = case.before {
            lab.arm("before", "a", command);
        }
        if let Some(command) = case.after {
            lab.arm("after", "a", command);
        }
        let (first, _) = lab.build("a", case.flags[0], None, &[]);
        (case.between)(&lab, second);
        let (cached, bare) = lab.build(second, case.flags[1], None, &[]);
        let what = format!("{name} (other worktree: {other}): first {first:?}");
        assert_eq!(cached.printed, bare, "{what}");
        let said = [first.how.as_str(), cached.how.as_str()];
        let said: Vec<&str> = said
            .iter()
            .map(|how| how.split(':').next().unwrap_or(how))
            .collect();
        assert!(
            hows.contains(&said.join(" ").as_str()),
            "{what}: {said:?} not in {hows:?}"
        );
    }
}

fn none(_: &Lab, _: &str) {}

fn light(body: &str) -> String {
    LIGHT.replace("BODY", body)
}
