//! Where a command builds with CMake or Ninja, and where CTest may still load a library.
//! Cargo and Go lock their folders, and two commands of `make` in one folder are normal.

use super::{argv, base, expand, shell};
use fastgate_base::path::{canonical, lexical};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The folders that `words` build in, adding those CTest reads to `tested`. A folder that
/// only the run knows is left out, and scripts are not read.
pub fn built_in(
    words: &[String],
    from: &Path,
    env: &BTreeMap<String, String>,
    tested: &mut BTreeSet<PathBuf>,
) -> BTreeSet<PathBuf> {
    let words = argv::program(words);
    if let argv::Action::Shell(body) = argv::action(words) {
        let calls = shell::parse(body).calls;
        let built = calls.iter().filter_map(|call| {
            let mut cds = call.cds.iter();
            let at = cds.try_fold(from.to_owned(), |at, dir| place(&at, dir, env))?;
            Some(built_in(&call.words, &at, env, tested))
        });
        return built.flatten().collect();
    }
    let folder = match words {
        [tool, build, args @ ..] if base(tool) == "cmake" && build == "--build" => match args {
            [preset, name, ..] if preset == "--preset" => Some(from.join(preset).join(name)),
            [folder, ..] => match folder.split_once('=') {
                Some(("--preset", name)) => Some(from.join("--preset").join(name)),
                _ => place(from, folder, env),
            },
            [] => None,
        },
        [tool, args @ ..] if base(tool) == "ctest" => {
            let mut options = args.iter().skip_while(|word| word.as_str() != "--test-dir");
            let dir = match options.next() {
                Some(_) => options.next().map(String::as_str),
                None if args.iter().any(|word| word.starts_with("--preset")) => None,
                None => Some("."),
            };
            tested.extend(dir.and_then(|path| place(from, path, env)));
            None
        }
        [tool, args @ ..] if base(tool) == "ninja" => {
            let mut args = args.iter().skip_while(|arg| !arg.starts_with("-C"));
            match args.next().map(|arg| &arg[2..]) {
                Some("") => args.next().and_then(|folder| place(from, folder, env)),
                Some(folder) => place(from, folder, env),
                None => place(from, ".", env),
            }
        }
        _ => None,
    };
    folder.into_iter().collect()
}

/// The folder that `word` names from `from`, or `None` when it is no fixed path.
fn place(from: &Path, word: &str, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let here = || Some(("PWD".to_owned(), from.to_str()?.to_owned()));
    let env: BTreeMap<_, _> = env.clone().into_iter().chain(here()).collect();
    let fixed = |part: &str| {
        let name = part.trim_start_matches('{');
        let end = name.find(|c: char| !c.is_alphanumeric() && c != '_');
        let (name, rest) = name.split_at(end.unwrap_or(name.len()));
        env.contains_key(name) && part.starts_with('{') == rest.starts_with('}')
    };
    let known = !word.is_empty() && !word.starts_with('-') && word.split('$').skip(1).all(fixed);
    let path = known.then(|| lexical(&from.join(expand(word, &env))))?;
    Some(canonical(&path).unwrap_or(path))
}

/// Whether `words` start `tool`, also in `sh -c` or after the `--` of a wrapper such as `mise exec`.
pub(in crate::verdict_cache) fn starts(words: &[String], tool: &str) -> bool {
    let words = argv::program(words);
    if let argv::Action::Shell(body) = argv::action(words) {
        let calls = shell::parse(body).calls;
        return calls.iter().any(|call| starts(&call.words, tool));
    }
    let wrapped = words.split(|word| word == "--").nth(1);
    words.first().is_some_and(|first| base(first) == tool)
        || wrapped.is_some_and(|inner| starts(inner, tool))
}
