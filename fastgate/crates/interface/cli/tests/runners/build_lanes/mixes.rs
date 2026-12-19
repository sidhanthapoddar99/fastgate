//! Ways in which one build could pass for another one, each of which once gave a wrong pass.

use super::{Lab, RUN, Report, write};
use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

pub(super) fn script(root: &Path, name: &str, body: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().expect("a folder")).expect("fixture folder");
    crate::common::write_script(&path, &format!("#!/bin/sh\n{body}\n"));
}

/// Runs the crate's tests in `root` with the checkout's `bin` first on `PATH`.
fn with_bin(lab: &Lab, root: &Path) -> Report {
    let path = std::env::var("PATH").expect("PATH");
    let path = format!("{}:{path}", root.join("bin").display());
    Report::of(lab.command(root, &RUN).env("PATH", path))
}

/// Cargo copies a program to another file system, so only its bytes tell which build made it. Two
/// sets of compiler flags can give equal bytes until the code changes.
fn each_flag_gets_its_own_code(lab: &Lab, placement: &str) {
    let root = lab.first();
    // A library's record would tell the two builds apart as well.
    let _ = fs::remove_file(root.join("app/src/lib.rs"));
    let code = |panics: &str| {
        let code = format!("fn main() {{ {panics} print!(\"1\"); }}\n");
        let main = fs::File::create(root.join("app/src/main.rs")).expect("main.rs");
        (&main).write_all(code.as_bytes()).expect("main.rs");
        // Every edit keeps the old file time, and the check for stale builds needs a quiet file.
        main.set_modified(UNIX_EPOCH).expect("a file time");
        std::thread::sleep(Duration::from_millis(2100));
    };
    let run = |flag: &str, exit| {
        let flags = format!("--cfg {flag}");
        let report = Report::of(lab.command(root, &RUN).env("RUSTFLAGS", flags));
        report.went(exit, placement, "");
    };
    code("");
    for flag in ["strict", "a", "b", "c", "d"] {
        run(flag, 0);
    }
    code("#[cfg(strict)] panic!();");
    run("a", 0);
    run("strict", 1);
    run("b", 0);
}

#[test]
fn a_program_that_fits_several_builds_is_trusted_only_when_they_all_are_good() {
    let Some(mut lab) = Lab::new() else { return };
    let dev = |path: &Path| fs::metadata(path).map(|meta| meta.dev()).ok();
    let disks = ["/dev/shm", "/tmp", "/var/tmp"].map(Path::new);
    let other = |disk: &&Path| dev(disk).is_some_and(|there| dev(lab.first()) != Some(there));
    let Some(far) = disks.into_iter().find(other) else {
        return;
    };
    let far = tempfile::tempdir_in(far).expect("a folder on another file system");
    let elsewhere = format!("[build]\nbuild-dir = '{}/builds'\n", far.path().display());
    write(lab.first(), ".cargo/config.toml", &elsewhere);
    each_flag_gets_its_own_code(&lab, "disk");
    fs::remove_file(lab.first().join(".cargo/config.toml")).expect("config");
    lab.far = Some(far);
    each_flag_gets_its_own_code(&lab, "lane");
}

/// Each of these makes the outside crate's value `value` in one checkout, and Cargo cannot tell
/// whose it is.
const UNTOLD: [fn(&Path, u32); 5] = [
    |root, value| {
        let variable = format!("[env]\nOUTSIDE_VALUE = '{value}'\n");
        write(root, ".cargo/config.toml", &variable);
    },
    |root, value| script(root, "bin/outside-value", &format!("echo {value}")),
    // Without the program, the value is 1.
    |root, value| {
        if value == 2 {
            script(root, "bin/outside-value", "echo 2");
        }
    },
    // The program is the same one, and the file that it reads is declared.
    |root, value| {
        write(root, "bin/value", &format!("{value}\n"));
        let program = "file=$(dirname \"$0\")/value; cat \"$file\"; echo \"$file\"";
        script(root, "bin/outside-value", program);
    },
    |root, value| {
        let compiler =
            "case \"$*\" in *--crate-name*) set -- \"$@\" VALUE;; esac; exec rustc \"$@\"";
        let value = if value == 2 { "--cfg two" } else { "" };
        script(root, "tools/compiler", &compiler.replace("VALUE", value));
        write(
            root,
            ".cargo/config.toml",
            "[build]\nrustc = 'tools/compiler'\n",
        );
    },
];

#[test]
fn what_an_outside_crate_reads_and_cargo_does_not_track_never_reaches_another_checkout() {
    for set in UNTOLD {
        let Some(lab) = Lab::new() else { return };
        let (a, b) = (lab.first(), lab.checkout("b", 1));
        set(a, 1);
        set(&b, 2);
        assert_eq!(with_bin(&lab, a).exit, 0);
        // Its tests pass with the other checkout's value alone.
        let wrong = with_bin(&lab, &b);
        assert_eq!(wrong.exit, 1, "{wrong:?}");
        assert_eq!(with_bin(&lab, a).exit, 0);
    }
}
