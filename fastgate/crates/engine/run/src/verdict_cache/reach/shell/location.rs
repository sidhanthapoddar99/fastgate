//! Known locations returned by a shell substitution. NUL cannot be part of a shell path.
use super::super::Line;
use brush_parser::ast::{Command, CommandPrefixOrSuffixItem, CompoundList, SimpleCommand};
use std::path::Path;

const SCRIPT: &str = "\0script";
const BESIDE: &str = "\0beside";
const ROOT: &str = "\0root";
const CWD: &str = "\0cwd";

/// A single program or a change of directory followed by pwd. Every other list still
/// gets the usual scan, but its output cannot establish a folder.
pub(super) fn simple(list: &CompoundList) -> Option<Vec<&SimpleCommand>> {
    let [item] = list.0.as_slice() else {
        return None;
    };
    let mut commands = Vec::new();
    for (op, pipe) in &item.0 {
        if !commands.is_empty() && !matches!(op, brush_parser::ast::PipelineOperator::And) {
            return None;
        }
        let [Command::Simple(cmd)] = pipe.seq.as_slice() else {
            return None;
        };
        let mut args = cmd.suffix.iter().flat_map(|s| &s.0);
        if cmd.prefix.is_some() || !args.all(|a| matches!(a, CommandPrefixOrSuffixItem::Word(_))) {
            return None;
        }
        commands.push(cmd);
    }
    match commands.as_slice() {
        [_] => Some(commands),
        [cd, pwd]
            if cd.word_or_name.as_ref()?.value == "cd"
                && pwd.word_or_name.as_ref()?.value == "pwd" =>
        {
            Some(commands)
        }
        _ => None,
    }
}

pub(super) fn output(argv: &[String], cwd: Option<String>) -> Option<String> {
    let (name, args) = argv.split_first()?;
    if name == "git" && args == ["rev-parse", "--show-toplevel"] {
        return Some(ROOT.into());
    }
    if name == "pwd" && (args.is_empty() || args == ["-P"] || args == ["-L"]) {
        return cwd.or_else(|| Some(CWD.into()));
    }
    let (path, options) = args.split_last()?;
    let takes = |opts: &[&str]| options.iter().all(|opt| opts.contains(&opt.as_str()));
    let path = match path.as_str() {
        "$0" | "${0}" | "$BASH_SOURCE" | "${BASH_SOURCE}" | "${BASH_SOURCE[0]}" => SCRIPT,
        path if path.starts_with('\0') && !path.contains([super::HOLE, '$']) => path,
        _ => return None,
    };
    match name.as_str() {
        "cd" if takes(&["--", "-P", "-L"]) => Some(path.into()),
        "dirname" if takes(&["--"]) => match path {
            SCRIPT => Some(BESIDE.into()),
            _ => Some(format!("{path}/..")),
        },
        "readlink" | "realpath" if takes(&["--", "-f", "-e", "--canonicalize"]) => {
            Some(path.into())
        }
        _ => None,
    }
}

pub(in super::super) fn anchor<'a>(
    line: &'a Line,
    folder: &'a Path,
    word: &'a str,
) -> (&'a Path, &'a str) {
    if !word.starts_with('\0') {
        return (folder, word);
    }
    let from = line.from.as_deref().and_then(|s| Path::new(s).parent());
    let (base, rest) = word.split_once('/').unwrap_or((word, ""));
    match base {
        ROOT => (Path::new(""), rest),
        BESIDE => (from.unwrap_or(folder), rest),
        CWD => (line.folders.first().map_or(folder, |f| f.as_path()), rest),
        _ => (folder, word),
    }
}
