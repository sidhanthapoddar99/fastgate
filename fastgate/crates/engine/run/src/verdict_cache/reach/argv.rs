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

/// Separate workspace selectors and task names from arguments passed to
/// the chosen task. Multi-task runners schedule more than one name.
pub(super) fn tasks(words: &[String]) -> Vec<&str> {
    let program = base(&words[0]);
    let many = matches!(program, "npm-run-all" | "run-p" | "run-s" | "turbo");
    let mut tasks = Vec::new();
    let mut args = words[1..].iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "workspace" if matches!(program, "yarn" | "lerna") => {
                args.next();
            }
            "workspaces" | "foreach" if program == "yarn" => {}
            "--prefix" | "--cwd" | "-C" | "--filter" | "--workspace" | "-w" | "-F" | "--dir"
            | "--scope" | "--max-parallel" => {
                args.next();
            }
            "run" | "run-script" | "--run" => {}
            "--" => break,
            opt if opt.starts_with('-') => {}
            name => {
                tasks.push(if many {
                    name.split_whitespace().next().unwrap_or_default()
                } else {
                    name
                });
                if !many {
                    break;
                }
            }
        }
    }
    tasks
}

/// Preloads execute even when the entry module is empty.
pub(super) fn preloads(words: &[String]) -> Vec<&str> {
    if !matches!(base(&words[0]), "node" | "bun" | "deno") {
        return Vec::new();
    }
    let mut paths = Vec::new();
    let mut args = words[1..].iter();
    while let Some(arg) = args.next() {
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        match flag {
            "--require"
            | "-r"
            | "--import"
            | "--preload"
            | "--loader"
            | "--experimental-loader" => {
                paths.extend(value.or_else(|| args.next().map(String::as_str)));
            }
            "--cwd" | "--config" | "--env-file" if value.is_none() => {
                args.next();
            }
            "--" => break,
            _ if !arg.starts_with('-') => break,
            _ => {}
        }
    }
    paths
}

/// Data operands still contribute inputs. They cannot select a second
/// package task or invoke the program named in a printed message.
pub(super) fn data_start(words: &[String]) -> usize {
    match base(&words[0]) {
        "echo" | "printf" => 1,
        "command"
            if words
                .get(1)
                .is_some_and(|s| matches!(s.as_str(), "-v" | "-V")) =>
        {
            2
        }
        "npm" | "pnpm" | "yarn" | "bun" => {
            words.iter().position(|w| w == "--").unwrap_or(words.len())
        }
        _ => words.len(),
    }
}
