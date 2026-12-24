//! What `rustup` starts for a program, told from what it starts for `rustc`.
//!
//! `rustup which <name>` names `<name>` in the `bin` folder of the toolchain that it chose, when that
//! file is there. It chooses the toolchain by the folder and the variables, never by the name, so one
//! question settles every program of the toolchain.

use super::shared::is_manager_which;
use crate::language::ToolQuery;
use std::path::Path;

const COMPILER: &str = "rustc";

/// The question whose answer settles `query`, when `query` asks rustup for another program.
pub(super) fn compiler_of(query: &ToolQuery) -> Option<ToolQuery> {
    let program = Path::new(&query.program);
    let rustup = is_manager_which(query) && program.file_stem()? == "rustup";
    (rustup && query.args.get(1)? != COMPILER)
        .then(|| ToolQuery::new(&query.program, ["which", COMPILER], &query.cwd))
}

/// What `query` answers when rustup starts `compiler`, or `None` when the program is not beside it.
/// Then only rustup can say why.
pub(super) fn beside(query: &ToolQuery, compiler: &str) -> Option<String> {
    let compiler = Path::new(compiler.trim_end());
    let name = format!("{}{}", query.args.get(1)?, std::env::consts::EXE_SUFFIX);
    let program = compiler.with_file_name(name);
    let there = compiler.is_absolute()
        && fastgate_base::path::resolve_guarded(&program).is_some_and(|program| program.is_file());
    there
        .then(|| program.into_os_string().into_string().ok())
        .flatten()
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::Answers;
    use super::*;
    use fastgate_store::Home;
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    /// A rustup whose toolchain has `programs`, asked for each of `names`: its answers, and what it
    /// was asked in the order of the names.
    fn asked(programs: &[&str], names: &[&str]) -> (Vec<Result<String, String>>, String) {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("bin")).unwrap();
        for program in programs {
            fs::write(at("bin").join(program), "").unwrap();
        }
        let root = dir.path().display();
        let text = format!(
            "#!/bin/sh\necho \"$2\" >> '{root}/asked'\ntest -f '{root}/bin/'\"$2\" && echo '{root}/bin/'\"$2\"\n"
        );
        fs::write(at("rustup"), text).unwrap();
        fs::set_permissions(at("rustup"), fs::Permissions::from_mode(0o755)).unwrap();

        let env = BTreeMap::from([("PATH".to_owned(), crate::verdict_cache::test_path::host())]);
        let answers = Answers::new(Home::fixture(at("home")).case_keys().unwrap());
        let answers = names.iter().map(|name| {
            let query = ToolQuery::new(at("rustup").to_string_lossy(), ["which", name], dir.path());
            let answer = answers.ask(&query, &[], &env)?;
            Ok(answer.trim().replace(&format!("{root}/"), ""))
        });
        let answers = answers.collect();
        (answers, fs::read_to_string(at("asked")).unwrap())
    }

    #[test]
    fn one_question_names_every_program_of_the_toolchain() {
        let programs = ["cargo", "clippy-driver", "rustc"];
        let (answers, asked) = asked(&programs, &programs);
        let named = programs.map(|name| Ok(format!("bin/{name}")));
        assert_eq!((&answers[..], &asked[..]), (&named[..], "rustc\n"));
    }

    /// A linked toolchain can lack cargo, and rustup says so itself.
    #[test]
    fn a_program_that_is_not_beside_the_compiler_is_asked_for() {
        let (answers, asked) = asked(&["rustc"], &["cargo", "rustc"]);
        assert!(
            answers[0]
                .as_ref()
                .unwrap_err()
                .ends_with(super::super::NO_ANSWER)
        );
        assert_eq!(
            (&answers[1], &asked[..]),
            (&Ok("bin/rustc".into()), "rustc\ncargo\n")
        );
    }

    #[test]
    fn a_toolchain_without_a_compiler_is_asked_for_each_program() {
        let (answers, asked) = asked(&["cargo"], &["cargo"]);
        assert_eq!(
            (&answers[0], &asked[..]),
            (&Ok("bin/cargo".into()), "rustc\ncargo\n")
        );
    }

    #[test]
    fn only_rustup_is_asked_for_its_compiler() {
        let at = Path::new("/work");
        for (program, name) in [
            ("/opt/bin/rustup", "rustc"),
            ("/opt/bin/mise", "cargo"),
            ("rustup", "cargo"),
        ] {
            let query = ToolQuery::new(program, ["which", name], at);
            assert_eq!(compiler_of(&query), None, "{program} {name}");
        }
    }
}
