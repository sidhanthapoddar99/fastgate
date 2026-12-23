//! How Cargo gets the tokens of a build whose jobs can change: a jobserver on a named pipe.
//!
//! Cargo and its compilers take a jobserver's pipe only as a descriptor that is already open. Older
//! versions of make refuse to start when they are told a path. So a shell opens the pipe and becomes
//! Cargo. It starts after the target's own `wrap`, which may close descriptors, change variables or
//! not see the pipe at all, and it names the pipe only when it has it open: a compiler warns of a
//! jobserver that it cannot reach.

use std::collections::BTreeMap;
use std::path::Path;

/// `$0` is the pipe, and the arguments are the command. Cargo reads its own variable before make's,
/// and gives it to its compilers and build scripts alone.
const OPEN: &str = r#"if [ -p "$0" ] && [ -r "$0" ] && [ -w "$0" ]; then
  exec 8<>"$0"
  export CARGO_MAKEFLAGS='-j --jobserver-fds=8,8 --jobserver-auth=8,8'
fi
exec "$@""#;

/// The variables that a shell may set for what it starts, which nothing else of a build has.
const OF_A_SHELL: [&str; 3] = ["PWD", "OLDPWD", "SHLVL"];

/// The words before a Cargo call that give it the tokens in `pipe`. A variable that a shell sets
/// keeps the value the target's `env` gives it.
pub(crate) fn opening(pipe: &Path, env: &BTreeMap<String, String>) -> Vec<String> {
    let mut words = ["/bin/sh", "-c", OPEN].map(str::to_owned).to_vec();
    words.push(pipe.to_string_lossy().into_owned());
    words.push("/usr/bin/env".into());
    for name in OF_A_SHELL {
        words.extend(["-u".to_owned(), name.to_owned()]);
    }
    let own = OF_A_SHELL
        .iter()
        .filter_map(|name| env.get_key_value(*name));
    words.extend(own.map(|(name, value)| format!("{name}={value}")));
    words
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::process::Command;

    const SHOW: &str = r#"echo "$CARGO_MAKEFLAGS|$PWD|$(test -e /proc/$$/fd/8 && echo open)""#;

    fn shown(pipe: &Path, env: &[(&str, &str)]) -> String {
        let env = env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned()));
        let words = opening(pipe, &env.collect());
        let mut command = Command::new(&words[0]);
        // `env` prints what the command is given, before any shell of this test adds to it.
        command.args(&words[1..]).env_clear();
        let ran = |last: &[&str]| {
            let mut command = Command::new(&words[0]);
            let ran = command.args(&words[1..]).args(last).env_clear().output();
            let ran = ran.expect("a shell");
            assert!(ran.status.success(), "{ran:?}");
            String::from_utf8(ran.stdout).expect("text")
        };
        ran(&["/usr/bin/env"]) + &ran(&["/bin/sh", "-c", SHOW])
    }

    #[test]
    fn a_command_is_told_of_the_pipe_only_when_it_has_it_open() {
        let dir = tempfile::tempdir().expect("a folder");
        let pipe = dir.path().join("it's a $pipe");
        let none = shown(&pipe, &[]);
        assert!(
            !none.contains("jobserver") && !none.contains("open"),
            "{none}"
        );
        assert!(
            Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        let open = shown(&pipe, &[]);
        assert!(open.contains("--jobserver-auth=8,8|"), "{open}");
        assert!(open.trim_end().ends_with("|open"), "{open}");
        for name in OF_A_SHELL {
            assert!(!open.contains(&format!("\n{name}=")), "{open}");
        }
        let own = shown(&pipe, &[("PWD", "/own"), ("OTHER", "1")]);
        assert!(
            own.contains("PWD=/own\n") && !own.contains("OTHER"),
            "{own}"
        );
    }
}
