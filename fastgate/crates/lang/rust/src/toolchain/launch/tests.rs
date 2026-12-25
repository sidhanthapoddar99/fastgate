use super::*;
use std::fs;

/// Windows gives each program the ending `.exe`, and no file has the bare name there.
#[test]
fn a_toolchains_programs_are_looked_up_by_their_file_names_on_this_system() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    for name in ["cargo", "cargo-clippy", "clippy-driver", "rustc", "rustfmt"] {
        fs::write(bin.join(program_file(name)), "").unwrap();
    }
    let launch = Launch::of(dir.path().to_owned());
    for tool in [Tool::Clippy, Tool::Rustfmt] {
        let mut programs = launch.files(tool);
        programs.extend([launch.program(tool), launch.rustc()]);
        for program in programs {
            assert!(program.is_file(), "{}", program.display());
        }
    }
}

#[test]
fn only_a_whole_release_is_an_exact_pin() {
    for channel in ["1.100.1", "1.100.1-x86_64-unknown-linux-gnu"] {
        assert!(is_exact(channel), "{channel}");
    }
    for channel in ["1.100", "stable", "nightly-2026-12-01", "mine"] {
        assert!(!is_exact(channel), "{channel}");
    }
}

#[cfg(unix)]
mod unpinned {
    use super::*;
    use fastgate_workspace::check::ClippyOptions;
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    /// A machine whose `rustc` says that the toolchain `home` started, with the programs of Rust in
    /// the folders `bins`.
    struct Machine {
        dir: tempfile::TempDir,
        path: OsString,
    }

    impl Machine {
        fn new(home: &str, bins: &[(&str, &[&str])]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let at = |name: &str| dir.path().join(name);
            for (bin, programs) in bins {
                fs::create_dir_all(at(bin)).unwrap();
                for program in *programs {
                    fs::write(at(bin).join(program), "").unwrap();
                }
            }
            fs::create_dir_all(at("shell")).unwrap();
            fs::create_dir_all(at("project")).unwrap();
            let script = format!(
                "#!/bin/sh\necho \"$*\" >> '{root}/asked'\necho '{root}/{home}'\n",
                root = dir.path().display()
            );
            fs::write(at("shell/rustc"), script).unwrap();
            fs::set_permissions(at("shell/rustc"), fs::Permissions::from_mode(0o755)).unwrap();
            let bins = bins.iter().map(|(bin, _)| *bin);
            let path = std::env::join_paths(std::iter::once("shell").chain(bins).map(at)).unwrap();
            Self { dir, path }
        }

        fn launch(&self, args: &[&str]) -> Result<Launch, String> {
            let home = self.dir.path().join("rustup").into_os_string();
            let set = BTreeMap::from([("PATH", self.path.clone()), ("RUSTUP_HOME", home)]);
            let launch = launch_with(&unit(args), &self.dir.path().join("project"), &|name| {
                set.get(name).cloned()
            });
            let shown = self.dir.path().display().to_string();
            launch.map_err(|why| why.cause.replace(&shown, "$dir"))
        }
    }

    fn unit(args: &[&str]) -> Unit {
        Unit {
            name: "rust.lint".to_owned(),
            tool: Tool::Clippy,
            root: ".".to_owned(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: String::new(),
            project_file: None,
            args: args.iter().map(|&arg| arg.to_owned()).collect(),
            clippy: ClippyOptions::default(),
            incremental: false,
        }
    }

    const ALL: &[&str] = &["cargo", "cargo-clippy", "clippy-driver", "rustc"];
    const STABLE: &str = "rustup/toolchains/stable-x86_64-unknown-linux-gnu";

    /// Every check of a run looks for its toolchain several times, and each question starts two
    /// programs.
    #[test]
    fn the_toolchain_that_starts_in_the_folder_is_asked_for_once() {
        let bin = format!("{STABLE}/bin");
        let machine = Machine::new(STABLE, &[(&bin, ALL)]);
        for file in [None, Some("stable\n")] {
            if let Some(text) = file {
                fs::write(machine.dir.path().join("project/rust-toolchain"), text).unwrap();
            }
            let launch = machine.launch(&[]).unwrap();
            assert_eq!(launch.rustc(), machine.dir.path().join(&bin).join("rustc"));
            let mut command = Command::new("cargo");
            launch.apply(&mut command);
            let named = command
                .get_envs()
                .find(|(name, _)| *name == "RUSTUP_TOOLCHAIN");
            let name = Path::new(STABLE).file_name();
            assert_eq!(named.and_then(|(_, value)| value), name);
        }
        let asked = fs::read_to_string(machine.dir.path().join("asked")).unwrap();
        assert_eq!(asked, "--print sysroot\n");
    }

    #[test]
    fn what_a_toolchain_lacks_is_named_with_the_command_that_installs_it() {
        let own = "stable-x86_64-unknown-linux-gnu";
        let bin = format!("{STABLE}/bin");
        let machine = Machine::new(STABLE, &[(&bin, &["cargo", "rustc"])]);
        let wanted = format!(
            "rust.lint: the Rust toolchain `{own}` has no clippy; install it with \
             `rustup component add clippy --toolchain {own}`"
        );
        assert_eq!(machine.launch(&[]).err(), Some(wanted));

        let machine = Machine::new(STABLE, &[(&bin, ALL)]);
        let wanted = format!(
            "rust.lint: the Rust toolchain `{own}` has no standard library for `wasm32-wasip1`; \
             install it with `rustup target add wasm32-wasip1 --toolchain {own}`"
        );
        let cross = ["--target=wasm32-wasip1"];
        assert_eq!(machine.launch(&cross).err(), Some(wanted));
        let library = format!("{STABLE}/lib/rustlib/wasm32-wasip1/lib");
        fs::create_dir_all(machine.dir.path().join(library)).unwrap();
        assert!(machine.launch(&cross).is_ok());
    }

    /// Rustup's own programs start a toolchain that rustup chooses, so none stands in for a program
    /// that the toolchain lacks.
    #[test]
    fn a_rust_without_rustup_can_have_its_programs_in_several_folders() {
        let apart: &[(&str, &[&str])] = &[
            ("usr/bin", &["rustc"]),
            ("clippy/bin", &["cargo-clippy", "clippy-driver"]),
            ("cargo/bin", &["cargo"]),
        ];
        let machine = Machine::new("usr", apart);
        let launch = machine.launch(&[]).unwrap();
        let found = launch.files(Tool::Clippy);
        let names = ["cargo/bin/cargo", "clippy/bin/cargo-clippy"];
        assert_eq!(found[..2], names.map(|name| machine.dir.path().join(name)));

        let machine = Machine::new("usr", &apart[..1]);
        let why = machine.launch(&[]).err().unwrap();
        assert!(
            why.contains("install it from where that Rust came"),
            "{why}"
        );
        let rustup = ["rustup", "cargo", "rustc", "cargo-clippy", "clippy-driver"];
        let machine = Machine::new("usr", &[apart[0], ("proxies", &rustup)]);
        for name in rustup {
            let at = machine.dir.path().join("proxies").join(name);
            fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let why = machine.launch(&[]).err();
        assert!(why.is_some_and(|why| why.contains("has no cargo")));
    }
}
