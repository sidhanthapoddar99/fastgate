//! A version manager with a stand-in for one program, `keep`. It runs a shell script, which finds
//! the version that started it in `KEPT`. The program `neighbour` says which folder it is from.
use crate::common::write_script;
use std::{fs, os::unix::fs::symlink};

pub(super) struct Manager {
    dir: tempfile::TempDir,
    /// The search path, with the stand-in in front, then the folder `first`, which has only a
    /// `neighbour`, and version 2 behind it.
    pub(super) search: String,
}

impl Manager {
    /// It chooses version 1 in the project, and version 3 in any other folder.
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().display();
        for folder in ["first", "1", "2", "3"] {
            let folder_at = dir.path().join(folder);
            fs::create_dir(&folder_at).unwrap();
            let says = format!("#!/bin/sh\necho {folder}\n");
            write_script(&folder_at.join("neighbour"), &says);
            if folder != "first" {
                let runs = format!("#!/bin/sh\nKEPT={folder} exec sh \"$@\"\n");
                write_script(&folder_at.join("keep"), &runs);
            }
        }
        write_script(
            &dir.path().join("mise"),
            &format!(
                r#"#!/bin/sh
choose() {{
    if test -e .fastgate/fastgate.yaml; then cat '{at}/chosen'; else echo '{at}/3/keep'; fi
}}
if test "$(basename "$0")" = mise; then
    case $1 in config) echo '[]' && exit ;; bin-paths) exit ;; esac
    test "$1 $2" = 'which keep' && echo "$PWD" >> '{at}/asked' && choose
    exit
fi
program=$(choose) || program='{at}/2/keep'
exec "$program" "$@"
"#
            ),
        );
        fs::create_dir(dir.path().join("shims")).unwrap();
        symlink(dir.path().join("mise"), dir.path().join("shims/keep")).unwrap();
        let search = format!("{at}/shims:{at}/first:{at}/2:/usr/local/bin:/usr/bin:/bin");
        let this = Self { dir, search };
        this.choose("1");
        this
    }

    /// It has no version for the project, so its stand-in starts version 2, which is behind it.
    pub(super) fn idle() -> Self {
        let this = Self::new();
        fs::remove_file(this.dir.path().join("chosen")).unwrap();
        this
    }

    pub(super) fn choose(&self, version: &str) {
        let program = self.dir.path().join(version).join("keep");
        fs::write(self.dir.path().join("chosen"), program.to_str().unwrap()).unwrap();
    }

    pub(super) fn asked(&self) -> usize {
        fs::read_to_string(self.dir.path().join("asked")).map_or(0, |text| text.lines().count())
    }
}
