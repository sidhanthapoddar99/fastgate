//! A compiler call, read word by word: what it compiles, where its outputs go, where it looks for
//! headers, and the words that decide its object. A call with a word whose effect is not known
//! here is not one the cache takes.
//!
//! Every path below the build's folder becomes relative to the folder the compiler runs in, as the
//! build reaches its checkout through a link there. So two worktrees give the compiler the same
//! words, and a `__FILE__` the same text.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// The words a source with this name in it keeps whole, because a test may open a file beside its
/// source through them.
pub(crate) const OWN_PATH: [&str; 5] = [
    "__FILE__",
    "__BASE_FILE__",
    "__FILE_NAME__",
    "__builtin_FILE",
    "source_location",
];

/// Words that take the next word, or the rest of their own, as a path to a folder of headers.
const FOLDERS: [&str; 4] = ["-I", "-isystem", "-iquote", "-idirafter"];
/// Words the cache does not take: they write other files, read files no list names, or change
/// what a later word means.
const REFUSED: [&str; 31] = [
    "-E",
    "-S",
    "-M",
    "-MM",
    "-MMD",
    "-MG",
    "-H",
    "-P",
    "-C",
    "-CC",
    "-v",
    "-###",
    "-Q",
    "-include",
    "-imacros",
    "-include-pch",
    "-isysroot",
    "-iprefix",
    "-iwithprefix",
    "-iwithprefixbefore",
    "-imultilib",
    "-isystem-after",
    "-Xclang",
    "-Xpreprocessor",
    "-Xassembler",
    "-wrapper",
    "--coverage",
    "-aux-info",
    "-fsyntax-only",
    "-I-",
    "-mllvm",
];
/// The same, by their start.
const REFUSED_START: [&str; 45] = [
    "@",
    "-B",
    "-specs",
    "--sysroot",
    "-save-temps",
    "-d",
    "-Wp,",
    "-fplugin",
    "-fmodule",
    "-fpch",
    "-fprofile",
    "-fdump",
    "-fauto-profile",
    "-fbranch-probabilities",
    "-ftest-coverage",
    "-fcoverage",
    "-flto",
    "-fstack-usage",
    "-fcallgraph-info",
    "-fdebug-prefix-map",
    "-ffile-prefix-map",
    "-fmacro-prefix-map",
    "-fworking-directory",
    "-fdirectives-only",
    "-ftime-report",
    "-ftime-trace",
    "-fopt-info",
    "-fsave-optimization-record",
    "-foptimization-record",
    "-fcompare-debug",
    "-fsanitize-",
    "-fxray-attr-list",
    "-fdiagnostics-format=sarif",
    "-gsplit-dwarf",
    "-gmodules",
    "-fpass-plugin",
    "-fembed-dir",
    "-fprebuilt-module",
    "-fcs-profile",
    "-fsample-profile",
    "-fmemory-profile",
    "-fxray",
    "-fbasic-block-sections",
    "-fdeps-",
    "-fproc-stat-report",
];
/// The `-f` words with a value that the cache takes: each decides the object by its value alone.
/// Any other `-f` word with a value may name a file, so it is refused.
const VALUED: [&str; 31] = [
    "-fvisibility=",
    "-fsanitize=",
    "-fno-sanitize=",
    "-fsanitize-recover=",
    "-fno-sanitize-recover=",
    "-fsanitize-trap=",
    "-fno-sanitize-trap=",
    "-fdiagnostics-color=",
    "-fdiagnostics-format=",
    "-fmessage-length=",
    "-ffp-contract=",
    "-ffp-model=",
    "-fcf-protection=",
    "-ftemplate-depth=",
    "-ftemplate-backtrace-limit=",
    "-fmacro-backtrace-limit=",
    "-fconstexpr-depth=",
    "-fconstexpr-steps=",
    "-fconstexpr-ops-limit=",
    "-fconstexpr-loop-limit=",
    "-fmax-errors=",
    "-ferror-limit=",
    "-fexcess-precision=",
    "-ftls-model=",
    "-fzero-call-used-regs=",
    "-ftrivial-auto-var-init=",
    "-fstrict-flex-arrays=",
    "-falign-functions=",
    "-falign-loops=",
    "-fabi-version=",
    "-finline-limit=",
];
/// Words that never change an object, or change it the same way in every worktree.
pub(crate) const PLAIN: [&str; 12] = [
    "-c",
    "-MD",
    "-MP",
    "-w",
    "-pthread",
    "-pipe",
    "-ansi",
    "-pg",
    "-nostdinc",
    "-nostdinc++",
    "-no-pie",
    "-pie",
];
/// Words, by their start, that decide the object the same way in every worktree.
const KEYED: [&str; 9] = [
    "-O",
    "-std=",
    "-m",
    "-W",
    "-f",
    "-g",
    "-D",
    "-U",
    "-pedantic",
];

/// The language of a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lang {
    C,
    Cxx,
}

impl Lang {
    /// The name `-x` takes.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::C => "c",
            Self::Cxx => "c++",
        }
    }
}

/// One compile of one source to one object, with a list of what it read.
#[derive(Debug, Default)]
pub(crate) struct Call {
    /// What the compiler gets, every path below the build's folder made relative.
    pub words: Vec<OsString>,
    /// What decides the object: every word but the place of the list of what it read.
    pub keyed: Vec<String>,
    pub source: PathBuf,
    pub object: PathBuf,
    pub list: PathBuf,
    pub lang: Option<Lang>,
    /// Every folder the compiler searches for a header, as the words give them.
    pub folders: Vec<String>,
    /// The words that change which folders the compiler searches of its own.
    pub probe: Vec<String>,
    /// The object names the folder it was made in.
    pub debug: bool,
}

/// The call CMake made with `words`, in `cwd`, a folder of the build's `folder`. A source that
/// names its own path keeps every path whole: a test may open a file beside its source through
/// `__FILE__`, so its object serves its own worktree alone.
pub(crate) fn call(words: &[OsString], folder: &Path, cwd: &Path) -> Result<Call, String> {
    let call = read(words, folder, cwd, false)?;
    // CMake named the source whole, so it can be read before the words are made relative.
    let text = std::fs::read(cwd.join(&call.source)).map_err(|why| format!("the source: {why}"))?;
    let text = String::from_utf8_lossy(&text);
    match OWN_PATH.iter().any(|name| text.contains(name)) {
        true => read(words, folder, cwd, true),
        false => Ok(call),
    }
}

/// The words of a call that compiles `source`, read in `cwd`, a folder of the build's `folder`.
/// `whole` keeps every path as CMake gave it. The reason, for a call the cache does not take.
pub(crate) fn read(
    words: &[OsString],
    folder: &Path,
    cwd: &Path,
    whole: bool,
) -> Result<Call, String> {
    let mut call = Call::default();
    let words = words
        .iter()
        .map(|word| word.to_str().map(str::to_owned))
        .collect::<Option<Vec<String>>>()
        .ok_or("a word that is no text")?;
    let near = |path: &str| match whole {
        true => path.to_owned(),
        false => relative(path, folder, cwd),
    };
    let mut at = 0;
    let mut sources = 0;
    while at < words.len() {
        sources += usize::from(take(&mut call, &words, &mut at, &near)?);
        at += 1;
    }
    finish(call, &words, sources)
}

/// Takes the word at `at` and any value after it into `call`. Says whether it was a source.
fn take(
    call: &mut Call,
    words: &[String],
    at: &mut usize,
    near: &dyn Fn(&str) -> String,
) -> Result<bool, String> {
    let word = &words[*at];
    let mut next = || {
        *at += 1;
        words
            .get(*at)
            .cloned()
            .ok_or(format!("`{word}` ends the call"))
    };
    {
        if let Some(refused) = refused(word) {
            return Err(format!("`{refused}` is not taken"));
        } else if let Some(flag) = FOLDERS.iter().find(|flag| word.starts_with(**flag)) {
            let rest = &word[flag.len()..];
            let folder = near(&if rest.is_empty() {
                next()?
            } else {
                rest.to_owned()
            });
            give(call, &[flag.to_string(), folder.clone()], true);
            call.folders.push(folder);
        } else if word == "-o" || word == "-MF" {
            let path = near(&next()?);
            give(call, &[word.clone(), path.clone()], word == "-o");
            match word.as_str() {
                "-o" => call.object = path.into(),
                _ => call.list = path.into(),
            }
        } else if word == "-MT" || word == "-MQ" || word == "-x" || word == "--param" {
            let value = next()?;
            if word == "-x" {
                call.lang = Some(lang_named(&value)?);
                call.probe.extend([word.clone(), value.clone()]);
            }
            give(call, &[word.clone(), value], true);
        } else if !word.starts_with('-') {
            let source = near(word);
            give(call, std::slice::from_ref(&source), true);
            call.source = source.into();
            return Ok(true);
        } else if PLAIN.contains(&word.as_str()) || keyed(word) {
            note(call, word);
            give(call, std::slice::from_ref(word), true);
        } else {
            return Err(format!("`{word}` is not known"));
        }
    }
    Ok(false)
}

/// Gives `words` to the compiler, and to the key when `keyed`.
fn give(call: &mut Call, words: &[String], keyed: bool) {
    call.words.extend(words.iter().map(OsString::from));
    if keyed {
        call.keyed.extend(words.iter().cloned());
    }
}

/// What a word adds to the call beside itself.
fn note(call: &mut Call, word: &str) {
    let probe = [
        "-m",
        "-std=",
        "-stdlib=",
        "-nostdinc",
        "--target=",
        "-target",
    ];
    if probe.iter().any(|start| word.starts_with(start)) {
        call.probe.push(word.to_owned());
    }
    if word.starts_with("-g") && !matches!(word, "-g0" | "-ggdb0") {
        call.debug = true;
    }
}

fn finish(mut call: Call, words: &[String], sources: usize) -> Result<Call, String> {
    let has = |word: &str| words.iter().any(|given| given == word);
    if sources != 1 || !has("-c") || call.object.as_os_str().is_empty() {
        return Err("not a compile of one source to one object".to_owned());
    }
    if !has("-MD") || call.list.as_os_str().is_empty() {
        return Err("no list of what the compile reads (`-MD -MF`)".to_owned());
    }
    if call.lang.is_none() {
        let end = call
            .source
            .extension()
            .unwrap_or_default()
            .to_string_lossy();
        call.lang = Some(match &*end {
            "c" => Lang::C,
            "cc" | "cp" | "cpp" | "cxx" | "c++" | "C" | "CPP" => Lang::Cxx,
            _ => return Err(format!("a source ending in `.{end}` is not taken")),
        });
    }
    Ok(call)
}

pub(crate) fn refused(word: &str) -> Option<&str> {
    let sanitizer_file = word.starts_with("-fsanitize-")
        && ["list", "blacklist"].iter().any(|end| word.contains(end));
    let long =
        word.starts_with("--") && !word.starts_with("--param") && !word.starts_with("--target=");
    let assembler = word.starts_with("-Wa,") && word != "-Wa,--noexecstack";
    let plain_sanitizer = word.starts_with("-fsanitize-") && !sanitizer_file;
    let valued = word.starts_with("-f")
        && word.contains('=')
        && !VALUED.iter().any(|start| word.starts_with(start));
    if REFUSED.contains(&word) || long || assembler || valued || word == "-" {
        return Some(word);
    }
    match REFUSED_START.iter().find(|start| word.starts_with(**start)) {
        Some(_) if plain_sanitizer => None,
        found => found.map(|_| word),
    }
}

pub(crate) fn keyed(word: &str) -> bool {
    word.starts_with("-stdlib=")
        || word.starts_with("--target=")
        || word.starts_with("--param=")
        || KEYED.iter().any(|start| word.starts_with(start))
}

fn lang_named(name: &str) -> Result<Lang, String> {
    match name {
        "c" => Ok(Lang::C),
        "c++" => Ok(Lang::Cxx),
        _ => Err(format!("`-x {name}` is not taken")),
    }
}

/// `path` relative to `cwd` when both lie below `folder`, else as given.
pub(crate) fn relative(path: &str, folder: &Path, cwd: &Path) -> String {
    let target = Path::new(path);
    if !target.is_absolute() || !target.starts_with(folder) || !cwd.starts_with(folder) {
        return path.to_owned();
    }
    let plain = |path: &Path| {
        path.components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
    };
    if !plain(target) || !plain(cwd) {
        return path.to_owned();
    }
    let common = target
        .components()
        .zip(cwd.components())
        .take_while(|(a, b)| a == b)
        .count();
    let mut near = PathBuf::new();
    for _ in common..cwd.components().count() {
        near.push("..");
    }
    near.extend(target.components().skip(common));
    match near.as_os_str().is_empty() {
        true => ".".to_owned(),
        false => near.display().to_string(),
    }
}

#[cfg(test)]
mod tests;
