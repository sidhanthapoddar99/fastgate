//! Git, mise and rustup in front of the real tools. Each logs how it was asked, so a test can count
//! the questions, and each answers from files that a test can change.

use super::write_script;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Where the real tools are.
const SYSTEM: &str = "/usr/bin:/bin";

/// A program that every command target counts as one it may start.
pub(crate) const TOOL: &str = "perl";

/// `perl` is mise's stand-in, and mise lists the folders in `folders`, or in `later` once it was
/// asked for them `switch` times. The tools that it uses are in `tools`, its config files in `configs`,
/// and the variables that it sets in `sets`. For a program with a file `says-<name>`, mise names and
/// starts what that file says, whatever its folders hold.
pub(crate) struct Tools {
    dir: tempfile::TempDir,
    pub(crate) path: String,
}

impl Tools {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display().to_string();
        for folder in ["bin", "shims", "one", "two"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let git = real("git");
        let log = format!("printf '%s\\n' \"$*\" >> '{root}/git'");
        let body = format!("#!/bin/sh\n{log}\nexec '{}' \"$@\"\n", git.display());
        write_script(&dir.path().join("bin/git"), &body);
        let mise = format!(
            "#!/bin/sh\nhere=$PWD; cd '{root}' || exit 1\nlist() {{\n  switch=$(cat switch 2>/dev/null || echo 99)\n  \
             if [ \"$(grep -c bin-paths mise)\" -gt \"$switch\" ]; then cat later; else cat folders; fi\n}}\n\
             find() {{ for d in $(list); do [ -x \"$d/$1\" ] && echo \"$d/$1\" && return; done; return 1; }}\n\
             which() {{ cat \"says-$1\" 2>/dev/null || find \"$1\"; }}\n\
             case \"${{0##*/}} $1\" in\n\
             'mise bin-paths') echo \"$*\" >> mise; list;;\n\
             'mise ls') echo \"$*\" >> mise; cat tools;;\n\
             'mise config') echo \"$*\" >> mise; [ ! -e grows ] || echo >> \"$(cat grows)\"; cat usage >&2 2>/dev/null && exit 2; cat configs;;\n\
             'mise env') echo \"$*\" >> mise; sed \"s/PID/$$/\" sets || exit 1;;\n\
             'mise which') echo \"$*\" >> mise; which \"$2\";;\n\
             *) p=$(which \"${{0##*/}}\") && cd \"$here\" || exit 1; exec \"$p\" \"$@\";;\nesac\n"
        );
        write_script(&dir.path().join("bin/mise"), &mise);
        let path = format!("{root}/shims:{root}/bin:{SYSTEM}");
        let tools = Self { dir, path };
        tools.stand_in(TOOL);
        write_script(&tools.dir().join("two").join(TOOL), "#!/bin/sh\nexit 1\n");
        tools.write("folders", &format!("{root}/one\n"));
        tools.write("later", &format!("{root}/two\n"));
        tools.write("tools", "{}\n");
        tools.write("configs", "[]");
        tools
    }

    /// Mise stands in for `name` too, and has it in its first folder.
    pub(crate) fn stand_in(&self, name: &str) {
        let shim = self.dir().join("shims").join(name);
        std::os::unix::fs::symlink(self.dir().join("bin/mise"), shim).unwrap();
        write_script(&self.dir().join("one").join(name), "#!/bin/sh\nexit 0\n");
    }

    /// Mise is a file with a name of its own, as it is downloaded, and `mise` a link to it. Gives the
    /// file.
    pub(crate) fn downloaded(&self) -> PathBuf {
        let (link, file) = ["mise", "mise-2026-linux-x64"]
            .map(|name| self.dir().join("bin").join(name))
            .into();
        fs::rename(&link, &file).unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        file
    }

    /// Mise starts `command` in place of `name`, by a config file in the folder above every project.
    pub(crate) fn wraps(&self, name: &str, command: &str) {
        let stand_ins = self.dir().join("command-wrappers/bin");
        if !stand_ins.exists() {
            fs::create_dir_all(&stand_ins).unwrap();
            std::os::unix::fs::symlink(self.dir().join("bin/mise"), stand_ins.join(TOOL)).unwrap();
        }
        self.write(".tool-versions", "node 99\n");
        let config = format!("[wrappers]\n{name} = '{command}'\n");
        self.configures(&config, &[".tool-versions"]);
    }

    /// Mise has a config file with this `text` in the folder above every project, and lists `others`
    /// there too.
    pub(crate) fn configures(&self, text: &str, others: &[&str]) {
        self.write("mise.toml", text);
        let path = |name| format!("{{\"path\": \"{}\"}}", self.dir().join(name).display());
        let configs = others.iter().copied().chain(["mise.toml"]).map(path);
        let configs = configs.collect::<Vec<_>>().join(", ");
        self.write("configs", &format!("[{configs}]"));
    }

    /// Mise ends the question for its config files as a wrong use, and says `usage` for it.
    pub(crate) fn lists_no_configs(&self, usage: &str) {
        self.write("usage", usage);
    }

    /// Mise sets `sets` for each tool behind a shim, a JSON table in which `PID` is another number at
    /// each start.
    pub(crate) fn sets(&self, sets: &str) {
        self.write("sets", sets);
    }

    /// The file `name` gets another line each time that mise is asked for its config files.
    pub(crate) fn grows(&self, name: &str) {
        self.write("grows", name);
    }

    /// Rustup's stand-ins for `cargo` and `rustc` come first on the search path.
    pub(crate) fn with_rustup(mut self) -> Self {
        let root = self.dir().display().to_string();
        for folder in ["rust", "toolchain"] {
            fs::create_dir(self.dir().join(folder)).unwrap();
        }
        let rustup = format!(
            "#!/bin/sh\necho \"${{0##*/}} $*\" >> '{root}/rustup'\necho \"{root}/toolchain/$2\"\n"
        );
        write_script(&self.dir().join("rust/rustup"), &rustup);
        for name in ["cargo", "rustc"] {
            let rustup = self.dir().join("rust/rustup");
            fs::hard_link(rustup, self.dir().join("rust").join(name)).unwrap();
            let program = self.dir().join("toolchain").join(name);
            write_script(&program, "#!/bin/sh\nexit 0\n");
        }
        self.path = format!("{root}/rust:{}", self.path);
        self
    }

    pub(crate) fn dir(&self) -> &Path {
        self.dir.path()
    }

    pub(crate) fn write(&self, name: &str, text: &str) {
        fs::write(self.dir().join(name), text).unwrap();
    }

    pub(crate) fn start_count(&self) {
        for tool in ["git", "mise", "rustup"] {
            self.write(tool, "");
        }
    }

    /// How many calls of `tool` since the count began hold `words`.
    pub(crate) fn count(&self, tool: &str, words: &str) -> usize {
        let calls = self.read(tool);
        calls.lines().filter(|call| call.contains(words)).count()
    }

    pub(crate) fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir().join(name)).unwrap()
    }
}

fn real(name: &str) -> PathBuf {
    let at = |dir| Path::new(dir).join(name);
    let mut found = SYSTEM.split(':').map(at);
    found.find(|path| path.is_file()).expect("a real tool")
}
