use super::Recorder;
use crate::{Opened, Scope, Seen};
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A checkout with a few files, beside a folder that the run made for the program.
struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
    own: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let top = fs::canonicalize(dir.path()).unwrap();
        let (root, own) = (top.join("repo"), top.join("own"));
        fs::create_dir_all(root.join("data/sub")).unwrap();
        fs::create_dir(&own).unwrap();
        fs::create_dir_all(top.join("shared/data")).unwrap();
        fs::write(top.join("shared/data/left"), "").unwrap();
        for name in ["a", "data/b", "data/sub/c"] {
            fs::write(root.join(name), name).unwrap();
        }
        Self {
            _dir: dir,
            root,
            own,
        }
    }

    fn scope(&self) -> Scope {
        let shared = self.root.with_file_name("shared");
        Scope::new(&self.root, &self.own, [shared.join("data"), shared])
    }

    /// What a shell that runs `script` in the checkout opens, with the files of the system left out.
    fn shell(&self, recorder: &Recorder, script: &str) -> Opened {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]).env("OWN", &self.own);
        self.run(recorder, command).1
    }

    fn run(&self, recorder: &Recorder, mut command: Command) -> (std::process::ExitStatus, Opened) {
        command
            .current_dir(&self.root)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = recorder.spawn(command, self.scope()).unwrap();
        let status = child.wait().unwrap();
        let mut opened = recorder.take();
        opened.seen.retain(|seen| {
            let (Seen::There(path) | Seen::Missing(path) | Seen::Names(path)) = seen;
            Path::new(path).starts_with(self.root.parent().unwrap())
        });
        (status, opened)
    }

    fn there(&self, path: &str) -> Seen {
        Seen::There(self.text(path))
    }

    fn missing(&self, path: &str) -> Seen {
        Seen::Missing(self.text(path))
    }

    fn names(&self, path: &str) -> Seen {
        Seen::Names(self.text(path))
    }

    fn text(&self, path: &str) -> String {
        self.root.join(path).to_str().unwrap().to_owned()
    }
}

#[test]
fn a_child_process_is_recorded_with_what_it_reads_misses_and_lists() {
    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    let script = "cat a data/none; (cd data && cat b; ls sub)";
    let opened = place.shell(&recorder, script);
    assert_eq!(opened.unsure, None);
    for seen in [
        place.there("a"),
        place.missing("data/none"),
        place.there("data/b"),
        place.names("data/sub"),
    ] {
        assert!(opened.seen.contains(&seen), "{seen:?} in {opened:?}");
    }
    assert!(!opened.seen.contains(&place.there("data/sub/c")));
}

#[test]
fn a_path_that_goes_up_again_is_noted_by_its_short_name_unless_a_link_leads_away() {
    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    std::os::unix::fs::symlink("data/sub", place.root.join("link")).unwrap();
    let opened = place.shell(&recorder, "cat data/sub/../../a ./data//b link/../b");
    for seen in [
        place.there("a"),
        place.there("data"),
        place.there("data/b"),
        place.there("link/../b"),
    ] {
        assert!(opened.seen.contains(&seen), "{seen:?} in {opened:?}");
    }
}

#[test]
fn each_record_holds_one_program_alone() {
    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    let first = place.shell(&recorder, "cat a");
    let second = place.shell(&recorder, "cat data/b");
    assert!(first.seen.contains(&place.there("a")));
    assert!(second.seen.contains(&place.there("data/b")));
    assert!(!second.seen.contains(&place.there("a")));
}

#[test]
fn a_killed_program_leaves_all_that_it_read() {
    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "cat a; kill -9 $$"]);
    let (status, opened) = place.run(&recorder, command);
    assert_eq!(status.signal(), Some(9));
    assert!(opened.seen.contains(&place.there("a")));
}

#[test]
fn what_a_program_makes_for_itself_is_left_out() {
    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    let beside = place.root.with_file_name("beside");
    let script = format!(
        "echo x > $OWN/x; cat $OWN/x; mkdir {0}; echo y > {0}/y; cat {0}/y; mv {0}/y {0}/z; rm -r {0}",
        beside.display()
    );
    let opened = place.shell(&recorder, &script);
    assert_eq!(opened.unsure, None, "{opened:?}");
    let own = |seen: &Seen| {
        let (Seen::There(path) | Seen::Missing(path) | Seen::Names(path)) = seen;
        path.contains("/beside/") || path.contains("/own/")
    };
    assert!(!opened.seen.iter().any(own), "{opened:?}");
}

#[test]
fn a_write_for_others_makes_the_record_unsure() {
    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    let other = place.root.with_file_name("other");
    fs::write(&other, "x").unwrap();
    for (script, why) in [
        ("echo x > new".to_owned(), "it writes `new` in the checkout"),
        ("rm data/b".to_owned(), "it writes `data/b` in the checkout"),
        ("mkdir data/made".to_owned(), "in the checkout"),
        ("mv $OWN data/own".to_owned(), "in the checkout"),
        (
            format!("echo x >> {}", other.display()),
            "which it did not make",
        ),
        ("ln -s $PWD/data $OWN/link".to_owned(), "it makes a link"),
    ] {
        let opened = place.shell(&recorder, &script);
        let unsure = opened.unsure.unwrap_or_default();
        assert!(unsure.contains(why), "{script}: {unsure}");
    }
    // A clean-up of what is not there only learns that.
    let opened = place.shell(&recorder, "rm -f none");
    assert_eq!(opened.unsure, None);
    assert!(opened.seen.contains(&place.missing("none")), "{opened:?}");
}

#[test]
fn what_another_test_left_makes_the_record_unsure() {
    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    let script = "cd ../shared/data; test -e ../.git; mkdir x; echo > x/y; cat x/y";
    let opened = place.shell(&recorder, script);
    assert_eq!(opened.unsure, None);
    let git = place.root.with_file_name("shared").join(".git");
    let git = Seen::Missing(git.to_str().unwrap().into());
    assert_eq!(opened.seen.iter().filter(|seen| **seen == git).count(), 1);
    for script in [
        "cat ../shared/data/left",
        "ls ../shared/data",
        "ls ../shared",
    ] {
        let unsure = place.shell(&recorder, script).unsure.unwrap_or_default();
        assert!(unsure.contains("another test left"), "{script}: {unsure}");
    }
}

#[test]
fn the_program_that_a_script_names_is_recorded() {
    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    let script = place.root.join("run");
    let program = place.text("sh");
    fs::copy("/bin/sh", &program).unwrap();
    fs::write(&script, format!("#!{program}\ncat a\n")).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&script, mode).unwrap();
    let (status, opened) = place.run(&recorder, Command::new("./run"));
    assert!(status.success(), "{status}");
    for seen in [place.there("sh"), place.there("a")] {
        assert!(opened.seen.contains(&seen), "{seen:?} in {opened:?}");
    }
}

/// Only a test below starts this one, in a process of its own.
#[test]
#[ignore = "another test starts it"]
fn asks_for_a_ring() {
    super::kernel::ring();
}

/// The same.
#[test]
#[ignore = "another test starts it"]
fn opens_a_port() {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap();
}

#[test]
fn a_ring_or_the_network_makes_the_record_unsure() {
    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    for (test, why) in [("asks_for_a_ring", "io_uring"), ("opens_a_port", "network")] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        let test = format!("recorder::tests::{test}");
        command.args(["--ignored", "--exact", &test]);
        let (status, opened) = place.run(&recorder, command);
        assert!(status.success());
        let unsure = opened.unsure.unwrap_or_default();
        assert!(unsure.contains(why), "{unsure}");
    }
}

/// A program without any library: it opens `a` and ends.
#[cfg(target_arch = "x86_64")]
#[test]
fn a_static_program_is_recorded() {
    let code: &[u8] = &[
        0xb8, 2, 0, 0, 0, // mov eax, 2 (open)
        0x48, 0x8d, 0x3d, 13, 0, 0, 0, // lea rdi, [rip + 13] (the path)
        0x31, 0xf6, // xor esi, esi (to read)
        0x0f, 0x05, // syscall
        0xb8, 60, 0, 0, 0, // mov eax, 60 (exit)
        0x31, 0xff, // xor edi, edi
        0x0f, 0x05, // syscall
        b'a', 0,
    ];
    let start: u64 = 0x40_0000;
    let size = (120 + code.len()) as u64;
    let mut program = b"\x7fELF\x02\x01\x01".to_vec();
    program.resize(16, 0);
    for half in [2_u16, 62] {
        program.extend(half.to_le_bytes());
    }
    program.extend(1_u32.to_le_bytes());
    for long in [start + 120, 64, 0] {
        program.extend(long.to_le_bytes());
    }
    program.extend(0_u32.to_le_bytes());
    for half in [64_u16, 56, 1, 0, 0, 0] {
        program.extend(half.to_le_bytes());
    }
    for word in [1_u32, 5] {
        program.extend(word.to_le_bytes());
    }
    for long in [0, start, start, size, size, 0x1000] {
        program.extend(long.to_le_bytes());
    }
    program.extend(code);

    let (place, recorder) = (Place::new(), Recorder::start().unwrap());
    let path = place.own.join("static");
    fs::write(&path, program).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&path, mode).unwrap();
    let (status, opened) = place.run(&recorder, Command::new(&path));
    assert!(status.success(), "{status}");
    assert!(opened.seen.contains(&place.there("a")), "{opened:?}");
}
