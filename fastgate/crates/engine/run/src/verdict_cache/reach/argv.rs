//! Locate the command and script operand without treating data arguments as programs.
pub(super) mod resources;
use super::base;

fn wrapper(first: &str, rest: &[String]) -> Option<usize> {
    if base(first) == "command"
        && rest
            .first()
            .is_some_and(|s| matches!(s.as_str(), "-v" | "-V"))
    {
        return None;
    }
    match base(first) {
        "env" | "exec" | "command" | "sudo" | "time" | "npx" | "nohup" | "nice" => Some(0),
        "uv" | "poetry" | "pipenv" | "mise" if rest.first().is_some_and(|s| s == "run") => Some(1),
        _ => None,
    }
}

/// Follow each wrapper separately. Environment settings are in force
/// only for the next program, and option values are never programs.
fn next(words: &[String]) -> Option<&[String]> {
    let (first, rest) = words.split_first()?;
    let skip = wrapper(first, rest)?;
    let mut args = &rest[skip..];
    while let Some((arg, tail)) = args.split_first() {
        let value = matches!(
            (base(first), arg.as_str()),
            (
                "env",
                "-u" | "--unset" | "-C" | "--chdir" | "-a" | "--argv0" | "-S" | "--split-string"
            ) | ("nice", "-n" | "--adjustment")
                | ("exec", "-a")
                | ("time", "-o" | "--output" | "-f" | "--format")
        );
        if value {
            args = tail.get(1..)?;
        } else if arg.starts_with('-') || arg.contains('=') {
            args = tail;
        } else {
            return Some(args);
        }
    }
    None
}

pub(super) fn wrapped<'a>(
    mut words: &'a [String],
    search: &mut &'a str,
    tools: &mut std::collections::BTreeSet<(String, String)>,
) -> Result<(), String> {
    let mut complete = Ok(());
    while let Some((first, rest)) = words.split_first() {
        if wrapper(first, rest).is_none() || rest.is_empty() {
            break;
        }
        if !matches!(
            base(first),
            "env" | "exec" | "command" | "time" | "nice" | "nohup"
        ) || rest[0].starts_with('-')
            || rest[0].contains(['=', '$'])
        {
            complete = Err(
                "use a fixed stop program without wrapper options or environment changes".into(),
            );
        }
        let Some(inner) = next(words) else { break };
        for arg in &rest[..rest.len() - inner.len()] {
            if let Some(path) = arg.strip_prefix("PATH=") {
                *search = path;
            }
        }
        tools.insert(((*search).to_owned(), inner[0].clone()));
        words = inner;
    }
    complete
}

pub(super) fn program(mut words: &[String]) -> &[String] {
    while let Some(inner) = next(words) {
        words = inner;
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
            "-W" | "-X"
                if program == "python" || program.starts_with("python3") || program == "py" =>
            {
                args.next();
            }
            "-O" | "-o" if shell => {
                args.next();
            }
            "--cwd" | "--config" | "-r" | "--require" | "--import" | "--preload" | "--loader"
            | "--env-file"
                if !shell =>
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
