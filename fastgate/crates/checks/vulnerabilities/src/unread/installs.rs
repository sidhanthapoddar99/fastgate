//! Finds the commands that install a package by its name.

/// A tool and the words after it that install what follows. Without words, the tool itself does.
const TOOLS: [(&str, &[&str]); 25] = [
    ("npm", &["install", "i", "add"]),
    ("pnpm", &["install", "i", "add", "dlx"]),
    ("yarn", &["add", "dlx"]),
    ("bun", &["install", "i", "add"]),
    ("pip", &["install"]),
    ("pip3", &["install"]),
    ("pipx", &["install", "run"]),
    ("uv", &["tool install", "tool run"]),
    ("uvx", &[]),
    ("poetry", &["add"]),
    ("conda", &["install"]),
    ("cargo", &["install", "binstall"]),
    ("go", &["install", "get"]),
    ("gem", &["install"]),
    ("dotnet", &["tool install"]),
    ("composer", &["require"]),
    ("apt", &["install"]),
    ("apt-get", &["install"]),
    ("apk", &["add"]),
    ("dnf", &["install"]),
    ("yum", &["install"]),
    ("zypper", &["install"]),
    ("brew", &["install"]),
    ("choco", &["install"]),
    ("winget", &["install"]),
];

/// Options whose next word is no package: a file, a folder or a setting.
const WITH_VALUE: [&str; 21] = [
    "-r",
    "--requirement",
    "-c",
    "--constraint",
    "-e",
    "--editable",
    "--path",
    "--prefix",
    "-C",
    "--dir",
    "--filter",
    "-w",
    "--workspace",
    "-t",
    "--target",
    "--root",
    "--features",
    "--profile",
    "-i",
    "--index-url",
    "--registry",
];

/// Programs that run what a download hands them.
const SHELLS: [&str; 5] = ["sh", "bash", "zsh", "python", "python3"];

/// How many commands of `line` install something by its name, or run what they download.
pub(super) fn count(line: &str) -> usize {
    let mut installs = 0;
    let mut fetched = false;
    for command in line.split([';', '|', '&', '(', ')', '`']) {
        let words: Vec<&str> = (command.split_whitespace())
            .map(|word| word.trim_matches(['"', '\'']))
            .take_while(|word| !word.starts_with('#'))
            .collect();
        let Some(first) = words.iter().find(|word| !matches!(**word, "sudo" | "-")) else {
            continue;
        };
        let runs = fetched && SHELLS.contains(first);
        fetched = words.iter().any(|word| matches!(*word, "curl" | "wget"));
        if !matches!(*first, "echo" | "printf") && (runs || installs_a_name(&words)) {
            installs += 1;
        }
    }
    installs
}

fn installs_a_name(words: &[&str]) -> bool {
    (0..words.len()).any(|at| {
        let tool = words[at].trim_start_matches('@');
        let Some((_, verbs)) = TOOLS.iter().find(|(name, _)| *name == tool) else {
            return false;
        };
        let rest = &words[at + 1..];
        let after = match verbs.is_empty() {
            true => Some(rest),
            false => verbs.iter().find_map(|verb| behind(rest, verb)),
        };
        after.is_some_and(names_one)
    })
}

/// The words behind `verb`, which can have options before it.
fn behind<'a, 'b>(words: &'a [&'b str], verb: &str) -> Option<&'a [&'b str]> {
    let mut at = words.iter().position(|word| !word.starts_with('-'))?;
    for part in verb.split(' ') {
        if words.get(at) != Some(&part) {
            return None;
        }
        at += 1;
    }
    Some(&words[at..])
}

/// Whether one of the words is a package, and not an option or a place in the project.
fn names_one(words: &[&str]) -> bool {
    let mut words = words.iter();
    while let Some(word) = words.next() {
        if WITH_VALUE.contains(word) {
            words.next();
        } else if !word.is_empty() && !word.starts_with(['-', '.', '/', '<', '>']) {
            return true;
        }
    }
    false
}
