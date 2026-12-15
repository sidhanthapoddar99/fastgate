//! The folders a compiler searches of its own, as it says itself, kept in the store for each
//! compiler and each set of words that changes them.

use super::words::Call;
use crate::sharing::kept::{At, KEYED};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::process::Command;

/// Variables that add folders. The call's own are read apart, so the answer holds for every call.
pub(crate) const FOLDER_VARIABLES: [&str; 4] = [
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "OBJC_INCLUDE_PATH",
];

/// What a compiler said of its own folders.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Own {
    /// Every folder it searches, and every one it said it would but found missing.
    pub folders: Vec<String>,
    /// One of them is a folder of frameworks, where `<A/b.h>` is `A.framework/Headers/b.h`.
    pub frameworks: bool,
}

/// The folders `compiler` searches of its own for `call`. The answer is kept for the compiler's
/// identity, the words that change it and every variable that may.
pub(crate) fn own(at: &At<'_>, compiler: &OsStr, call: &Call) -> Result<Own, String> {
    let lang = call.lang.map_or("c", |lang| lang.name());
    let key = key(at, lang, call);
    let store = at.store;
    if let Some(own) = store.read("probes", &key) {
        return Ok(own);
    }
    let mut command = Command::new(compiler);
    command
        .args(["-x", lang, "-E", "-v"])
        .args(&call.probe)
        .arg("/dev/null");
    command.env("LC_ALL", "C");
    for name in FOLDER_VARIABLES {
        command.env_remove(name);
    }
    let said = fastgate_base::launch::output(&mut command)
        .map_err(|why| format!("the compiler could not say its folders: {why}"))?;
    let own = read(&String::from_utf8_lossy(&said.stderr))
        .ok_or("the compiler did not say its folders")?;
    store.write("probes", &key, &own);
    Ok(own)
}

/// What a probe's answer is kept by.
fn key(at: &At<'_>, lang: &str, call: &Call) -> [u8; 32] {
    let mut asked = format!("{}\0{lang}\0{}", at.identity, call.probe.join("\0"));
    for name in KEYED {
        asked.push_str(&format!("\0{name}={:?}", (at.env)(name)));
    }
    Sha256::digest(asked).into()
}

/// The folders in what `-E -v` printed.
pub(crate) fn read(said: &str) -> Option<Own> {
    let mut own = Own::default();
    let mut listing = false;
    let mut listed = false;
    for line in said.lines() {
        if let Some(rest) = line.strip_prefix("ignoring nonexistent directory \"") {
            own.folders
                .extend(rest.strip_suffix('"').map(str::to_owned));
        } else if line.starts_with("#include <...> search starts here") {
            (listing, listed) = (true, true);
        } else if line.starts_with("End of search list") {
            listing = false;
        } else if listing {
            let folder = line.trim();
            let plain = folder.strip_suffix(" (framework directory)");
            own.frameworks |= plain.is_some();
            own.folders.push(plain.unwrap_or(folder).to_owned());
        }
    }
    listed.then_some(own)
}

#[cfg(test)]
mod tests;
