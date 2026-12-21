//! A handoff can retain literal tool evidence even where an opaque
//! operation prevents a complete pass key or a verified cleanup.
use super::{argv, shell, shell_builtin};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

type Names = BTreeSet<(String, String)>;
const UNSTABLE: &str =
    "resource shell commands must keep the project directory and tool search path fixed";
const WRAPPER: &str = "use a fixed stop program without wrapper options or environment changes";

#[derive(Clone)]
struct Search {
    cwd: PathBuf,
    path: String,
}

impl Search {
    fn path(&self) -> Result<String, String> {
        if self.cwd.as_os_str().is_empty() {
            return Ok(self.path.clone());
        }
        std::env::join_paths(std::env::split_paths(&self.path).map(|p| self.cwd.join(p)))
            .ok()
            .and_then(|s| s.into_string().ok())
            .ok_or_else(|| UNSTABLE.into())
    }

    fn record(&self, tool: &str, names: &mut Names) -> Result<(), String> {
        let path = self.path()?;
        let tool = if tool.contains('/') {
            self.cwd.join(tool).to_str().ok_or(UNSTABLE)?.to_owned()
        } else {
            tool.to_owned()
        };
        names.insert((path, tool));
        Ok(())
    }

    fn settings(&mut self, args: &[String]) {
        let mut words = args.iter();
        while let Some(arg) = words.next() {
            if let Some(path) = arg.strip_prefix("PATH=") {
                self.path = path.into();
            } else if matches!(arg.as_str(), "-C" | "--chdir")
                && let Some(dir) = words.next()
            {
                self.cwd.push(dir);
            } else if let Some(dir) = arg
                .strip_prefix("--chdir=")
                .or_else(|| arg.strip_prefix("-C"))
            {
                self.cwd.push(dir);
            }
        }
    }
}

pub(crate) fn collect_tools(
    root: &Path,
    search: &str,
    words: &[String],
    names: &mut Names,
) -> Result<(), String> {
    let search = Search {
        cwd: PathBuf::new(),
        path: search.into(),
    };
    inspect(root, search, words, names, super::super::super::DEEPEST)
}

fn inspect(
    root: &Path,
    mut search: Search,
    mut words: &[String],
    names: &mut Names,
    depth: u8,
) -> Result<(), String> {
    let mut complete = Ok(());
    while let Some((first, rest)) = words.split_first() {
        if argv::wrapper(first, rest).is_none() || rest.is_empty() {
            break;
        }
        let tool = argv::base(first);
        if !matches!(tool, "env" | "exec" | "command" | "time" | "nice" | "nohup")
            || rest[0].starts_with('-')
            || rest[0].contains(['=', '$'])
        {
            complete = Err(WRAPPER.into());
        }
        let next = argv::next(words);
        let options = &rest[..rest.len() - next.map_or(0, <[String]>::len)];
        if tool == "env"
            && let Some(expanded) = split_args(words, options)
        {
            if depth > 0 {
                let _ = inspect(root, search, &expanded, names, depth - 1);
            }
            return Err(WRAPPER.into());
        }
        let Some(inner) = next else { break };
        search.settings(options);
        search.record(&inner[0], names)?;
        words = inner;
    }
    if let argv::Action::Shell(body) = argv::action(words) {
        if depth == 0 {
            return Err(UNSTABLE.into());
        }
        complete = complete.and(inline(root, search, body, names, depth - 1));
    }
    complete
}

/// A literal split string supplies arguments at the option position.
/// Its syntax is never accepted for replay or seed publication.
fn split_args(words: &[String], options: &[String]) -> Option<Vec<String>> {
    for (i, option) in options.iter().enumerate() {
        let (body, n) = if matches!(option.as_str(), "-S" | "--split-string") {
            (options.get(i + 1)?.as_str(), 2)
        } else if let Some(body) = option
            .strip_prefix("--split-string=")
            .or_else(|| option.strip_prefix("-S"))
        {
            (body, 1)
        } else {
            continue;
        };
        let parsed = shell::parse_with_settings(&format!("env {body}"));
        let mut expanded = words[..i + 1].to_vec();
        expanded.extend(parsed.calls.first()?.words.iter().skip(1).cloned());
        expanded.extend_from_slice(&words[i + 1 + n..]);
        return Some(expanded);
    }
    None
}

fn inline(
    root: &Path,
    search: Search,
    body: &str,
    names: &mut Names,
    depth: u8,
) -> Result<(), String> {
    let parsed = shell::parse_with_settings(body);
    let mut complete = Ok(());
    let mut paths = BTreeSet::from([search.path.clone()]);
    paths.extend(
        parsed
            .settings
            .iter()
            .filter_map(|s| s.strip_prefix("PATH=").map(str::to_owned)),
    );
    if parsed.unknown
        || !parsed.computed.is_empty()
        || parsed.settings.iter().any(|s| s.starts_with("PATH="))
    {
        complete = Err(UNSTABLE.into());
    }
    // A branch can skip a directory change. Retain both literal contexts
    // without treating either as proof of a reproducible invocation.
    for path in paths {
        let mut current = Search {
            cwd: search.cwd.clone(),
            path,
        };
        for call in &parsed.calls {
            let words = &call.words;
            let inner = argv::program(words);
            let Some(cmd) = inner.first() else { continue };
            if matches!(
                cmd.as_str(),
                "cd" | "pushd" | "popd" | "eval" | "." | "source" | "alias" | "hash" | "builtin"
            ) || super::shell_source(inner).is_some()
                || words.iter().any(|s| s.starts_with("PATH="))
            {
                complete = Err(UNSTABLE.into());
            }
            if matches!(cmd.as_str(), "cd" | "pushd")
                && let Some(dir) = inner.last()
            {
                current.cwd.push(dir);
                continue;
            }
            complete = complete.and(call_tools(root, &current, words, names, depth));
            if current.cwd != search.cwd {
                let initial = Search {
                    cwd: search.cwd.clone(),
                    path: current.path.clone(),
                };
                let _ = call_tools(root, &initial, words, names, depth);
            }
        }
    }
    complete
}

fn call_tools(
    root: &Path,
    search: &Search,
    words: &[String],
    names: &mut Names,
    depth: u8,
) -> Result<(), String> {
    if let Some(tool) = words.first()
        && (!shell_builtin(tool)
            || fastgate_base::executable::which(
                &root.join(&search.cwd),
                search.path.as_ref(),
                tool,
            )
            .is_some())
    {
        search.record(tool, names)?;
    }
    inspect(root, search.clone(), words, names, depth)
}
