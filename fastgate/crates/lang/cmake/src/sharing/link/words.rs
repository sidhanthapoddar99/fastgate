//! A link call, read word by word: what it makes, where it looks for libraries, which libraries
//! it names, and the words that decide the program. A call with a word whose effect is not known
//! here is not one the store takes. The words that a compile also takes mean the same here, and
//! the same words are refused.

use crate::sharing::compile::words::{PLAIN, keyed, refused};
use std::ffi::OsString;
use std::path::PathBuf;

/// Words that only a link takes, each deciding the program the same way in every worktree.
const LINKING: [&str; 11] = [
    "-shared",
    "-static",
    "-static-pie",
    "-rdynamic",
    "-s",
    "-static-libgcc",
    "-static-libstdc++",
    "-shared-libgcc",
    "-nostdlib",
    "-nodefaultlibs",
    "-nostartfiles",
];
/// Linker options that decide the program the same way in every worktree and read or write no
/// file of their own. Any other is refused, because it may.
const LINKER_FLAGS: [&str; 34] = [
    "--as-needed",
    "--no-as-needed",
    "--gc-sections",
    "--no-gc-sections",
    "--no-undefined",
    "--whole-archive",
    "--no-whole-archive",
    "--start-group",
    "--end-group",
    "-Bstatic",
    "-Bdynamic",
    "-Bsymbolic",
    "-Bsymbolic-functions",
    "--export-dynamic",
    "-E",
    "--enable-new-dtags",
    "--disable-new-dtags",
    "--allow-shlib-undefined",
    "--no-allow-shlib-undefined",
    "--fatal-warnings",
    "--warn-common",
    "--sort-common",
    "--strip-all",
    "--strip-debug",
    "-s",
    "-S",
    "--color-diagnostics",
    "--copy-dt-needed-entries",
    "--no-copy-dt-needed-entries",
    "--allow-multiple-definition",
    "--eh-frame-hdr",
    "--relax",
    "--no-relax",
    "--build-id",
];
/// Linker options whose value follows as the next option. None names a file the linker reads.
const LINKER_VALUED: [&str; 9] = [
    "-rpath",
    "-rpath-link",
    "-soname",
    "-h",
    "-z",
    "--exclude-libs",
    "--wrap",
    "--defsym",
    "--entry",
];
/// Linker options whose value is joined to them.
const LINKER_JOINED: [&str; 16] = [
    "-O",
    "-z",
    "-rpath=",
    "--rpath=",
    "-rpath-link=",
    "--rpath-link=",
    "-soname=",
    "--soname=",
    "--exclude-libs=",
    "--wrap=",
    "--defsym=",
    "--entry=",
    "--hash-style=",
    "--build-id=",
    "--icf=",
    "--compress-debug-sections=",
];

/// What one link call does.
#[derive(Debug, Default)]
pub(crate) struct Call {
    /// Every word, as the linker gets it.
    pub words: Vec<OsString>,
    pub output: PathBuf,
    /// The folders `-L` names, in their order.
    pub folders: Vec<String>,
    /// The file names each `-l` looks for.
    pub names: Vec<String>,
    /// The folders where the linker looks for a library that another one needs, from its rpath
    /// words, in their order.
    pub loader: Vec<String>,
    /// The words that change where the driver itself looks for libraries.
    pub probe: Vec<String>,
}

/// The call that `words` make, or why the store does not take it.
pub(crate) fn read(words: &[OsString]) -> Result<Call, String> {
    let words = words
        .iter()
        .map(|word| word.to_str().map(str::to_owned))
        .collect::<Option<Vec<String>>>()
        .ok_or("a word that is no text")?;
    let mut call = Call {
        words: words.iter().map(OsString::from).collect(),
        ..Call::default()
    };
    let mut inputs = 0;
    let mut at = 0;
    while at < words.len() {
        inputs += usize::from(take(&mut call, &words, &mut at)?);
        at += 1;
    }
    match (call.output.as_os_str().is_empty(), inputs) {
        (false, 1..) => Ok(call),
        _ => Err("not a link of files to one program".to_owned()),
    }
}

/// Takes the word at `at` and any value after it into `call`. Says whether it was an input.
fn take(call: &mut Call, words: &[String], at: &mut usize) -> Result<bool, String> {
    let word = &words[*at];
    let mut next = || {
        *at += 1;
        words
            .get(*at)
            .cloned()
            .ok_or(format!("`{word}` ends the call"))
    };
    let rest = |flag: &str, next: &mut dyn FnMut() -> Result<String, String>| {
        let rest = &word[flag.len()..];
        if rest.is_empty() {
            next()
        } else {
            Ok(rest.to_owned())
        }
    };
    // A word that picks another linker than the one the build named, by its name or its target.
    let picks = ["-fuse-ld", "--ld-path", "--target=", "-target"];
    if ["-c", "-x", "-Xlinker"].contains(&word.as_str())
        || picks.iter().any(|start| word.starts_with(start))
    {
        return Err(format!("`{word}` is not taken in a link"));
    } else if let Some(refused) = refused(word) {
        return Err(format!("`{refused}` is not taken"));
    } else if word == "-o" {
        call.output = next()?.into();
    } else if word.starts_with("-L") {
        call.folders.push(rest("-L", &mut next)?);
    } else if word.starts_with("-l") {
        call.names.extend(library(&rest("-l", &mut next)?));
    } else if let Some(options) = word.strip_prefix("-Wl,") {
        linker_options(call, options)?;
    } else if !word.starts_with('-') {
        // A file of another kind may be a linker script, which may name folders of its own.
        let kinds = [".o", ".obj", ".a", ".so"];
        let known = kinds.iter().any(|kind| word.ends_with(kind)) || word.contains(".so.");
        let taken = format!("`{word}` is not a file the store takes in a link");
        return known.then_some(true).ok_or(taken);
    } else if PLAIN.contains(&word.as_str()) || LINKING.contains(&word.as_str()) || keyed(word) {
        let probe = ["-m", "-stdlib=", "-nostdlib"];
        if probe.iter().any(|start| word.starts_with(start)) {
            call.probe.push(word.clone());
        }
    } else {
        return Err(format!("`{word}` is not known"));
    }
    Ok(false)
}

/// Checks the options of one `-Wl,` word against the ones the store takes, and notes the folders
/// its rpath options name.
fn linker_options(call: &mut Call, options: &str) -> Result<(), String> {
    let mut options = options.split(',');
    while let Some(option) = options.next() {
        let joined = LINKER_JOINED.iter().any(|start| option.starts_with(start));
        let rpath = ["-rpath=", "--rpath=", "-rpath-link=", "--rpath-link="];
        if LINKER_VALUED.contains(&option) {
            let value = options
                .next()
                .ok_or(format!("`-Wl,{option}` has no value"))?;
            if option.starts_with("-rpath") {
                call.loader.extend(loader(value)?);
            }
        } else if let Some(value) = rpath.iter().find_map(|start| option.strip_prefix(start)) {
            call.loader.extend(loader(value)?);
        } else if option == "--build-id=uuid" || !(LINKER_FLAGS.contains(&option) || joined) {
            return Err(format!("`-Wl,{option}` is not taken"));
        }
    }
    Ok(())
}

/// The folders of an rpath value. An empty part is the folder the linker runs in. A part with a
/// sign the linker fills in, such as `$ORIGIN`, names a folder the store cannot follow.
fn loader(value: &str) -> Result<Vec<String>, String> {
    let part = |part: &str| match part {
        "" => Ok(".".to_owned()),
        part if part.contains('$') => Err(format!(
            "the rpath `{value}` names a folder the linker fills in"
        )),
        part => Ok(part.to_owned()),
    };
    value.split(':').map(part).collect()
}

/// The file names `-l<name>` looks for: `-l:<file>` names one file whole.
pub(crate) fn library(name: &str) -> Vec<String> {
    match name.strip_prefix(':') {
        Some(file) => vec![file.to_owned()],
        None => vec![format!("lib{name}.so"), format!("lib{name}.a")],
    }
}

#[cfg(test)]
mod tests;
