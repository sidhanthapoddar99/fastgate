//! Locate the command and script operand without treating data arguments as programs.
use super::base;

pub(super) fn program(mut words: &[String]) -> &[String] {
    while let Some((first, rest)) = words.split_first() {
        if base(first) == "command"
            && rest
                .first()
                .is_some_and(|s| matches!(s.as_str(), "-v" | "-V"))
        {
            break;
        }
        let skip = match base(first) {
            "env" | "exec" | "command" | "sudo" | "time" | "npx" | "nohup" | "nice" => 0,
            "uv" | "poetry" | "pipenv" | "mise" if rest.first().is_some_and(|s| s == "run") => 1,
            _ => break,
        };
        let Some(at) = rest[skip..]
            .iter()
            .position(|s| !s.starts_with('-') && !s.contains('='))
        else {
            break;
        };
        words = &rest[skip + at..];
    }
    words
}

pub(super) enum Action<'a> {
    Script(&'a str),
    Shell(&'a str),
    None,
}

pub(super) fn action(words: &[String]) -> Action<'_> {
    let Some((first, args)) = words.split_first() else {
        return Action::None;
    };
    let program = base(first);
    let shell = matches!(program, "bash" | "sh" | "zsh" | "dash" | "ksh");
    if !(shell
        || matches!(
            program,
            "." | "source"
                | "node"
                | "bun"
                | "deno"
                | "ruby"
                | "php"
                | "perl"
                | "lua"
                | "pwsh"
                | "powershell"
                | "python"
                | "py"
        )
        || program.starts_with("python3"))
    {
        return Action::None;
    }
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "-m" | "-e" | "--eval" if !shell => return Action::None,
            "--cwd" | "--config" | "-r" | "--require" | "--import" | "--preload" | "--loader"
            | "--env-file" | "-O" | "-o"
                if !shell || matches!(arg.as_str(), "-O" | "-o") =>
            {
                args.next();
            }
            "run" if matches!(program, "bun" | "deno") => {}
            flag if shell
                && flag.starts_with('-')
                && !flag.starts_with("--")
                && flag.contains('c') =>
            {
                return args.next().map_or(Action::None, |s| Action::Shell(s));
            }
            flag if flag.starts_with('-') => {}
            _ => return Action::Script(arg),
        }
    }
    Action::None
}

/// The name before a script's own arguments. In particular, an argument
/// after `npm run task --` cannot select another task.
pub(super) fn task(words: &[String]) -> Option<&str> {
    let mut args = words.get(1..)?.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--prefix" | "--cwd" | "-C" | "--filter" | "--workspace" | "-w" | "-F" | "--dir" => {
                args.next();
            }
            "run" | "run-script" | "--run" => {}
            "--" => break,
            opt if opt.starts_with('-') => {}
            name => return Some(name),
        }
    }
    None
}
