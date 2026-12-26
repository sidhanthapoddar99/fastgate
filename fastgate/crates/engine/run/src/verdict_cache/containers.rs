//! The images that a target's containers start from, as facts of its key. The target names them,
//! and with that promises that its containers keep nothing that changes a result. Only the
//! engine's client is asked, and only for the IDs of images that it already holds.

use super::self_selecting::base;
use crate::language::ToolQuery;
use fastgate_cache::Unkeyable;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long an engine may take to name the images of one target.
pub(super) const LIMIT: Duration = Duration::from_secs(5);

/// The programs that start containers, and the one that names the images of each.
const ENGINES: [(&str, &str); 5] = [
    ("docker", DOCKER),
    ("docker-compose", DOCKER),
    ("nerdctl", "nerdctl"),
    ("podman", "podman"),
    ("podman-compose", "podman"),
];
const DOCKER: &str = "docker";

/// A direct socket connection need never open an engine executable.
pub(super) fn check_fake(words: &BTreeSet<String>) -> Result<(), Unkeyable> {
    let sockets = ["docker.sock", "podman.sock", "containerd.sock"];
    if words.iter().any(|word| {
        sockets.iter().any(|socket| word.contains(socket))
            || (word.contains('/') && engine(word).is_some() && Path::new(word).is_absolute())
    }) {
        return Err(Unkeyable::new(
            "a container socket or an absolute engine path conflicts with `container-images: []`"
                .into(),
        ));
    }
    Ok(())
}

/// Watch only installed clients outside the checkout. A test may put its own fake first in PATH.
pub(super) fn clients(root: &Path, cwd: &Path, search: &std::ffi::OsStr) -> Vec<PathBuf> {
    ENGINES
        .iter()
        .flat_map(|(name, _)| fastgate_base::executable::candidates(cwd, search, name))
        .filter(|path| path.is_file())
        .filter_map(|path| path.canonicalize().ok())
        .filter(|path| !path.starts_with(root))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The options before a command's name, and the variables, that choose another engine than the one
/// that a plain call reaches.
const OPTIONS: [&str; 8] = [
    "--connection",
    "--context",
    "--host",
    "--identity",
    "--remote",
    "--url",
    "-H",
    "-c",
];
const VARIABLES: [&str; 4] = [
    "CONTAINER_CONNECTION",
    "CONTAINER_HOST",
    "DOCKER_CONTEXT",
    "DOCKER_HOST",
];

/// What the fact of an image begins with.
const IMAGE: &str = "image of ";

/// The program that names the images behind `word`, when `word` starts containers.
pub(super) fn engine(word: &str) -> Option<&'static str> {
    let word = base(word);
    let found = ENGINES.iter().find(|(program, _)| *program == word);
    found.map(|(_, engine)| *engine)
}

pub(super) fn engine_setting(word: &str) -> bool {
    word.contains('=') && VARIABLES.contains(&name(word))
}

/// The word that sends a container command of `words` to another engine than a plain call reaches.
/// The images of that one are not asked for.
pub(super) fn elsewhere<'a>(words: &[&'a str]) -> Option<&'a str> {
    if let Some(word) = words.iter().find(|word| engine_setting(word)) {
        return Some(word);
    }
    let starts = (0..words.len()).filter(|&at| engine(words[at]).is_some());
    starts
        .flat_map(|at| options(&words[at + 1..]))
        .find(|word| OPTIONS.contains(&name(word)))
}

/// The words at the start of `words` that are options or an option's value.
fn options<'a>(words: &[&'a str]) -> impl Iterator<Item = &'a str> {
    let mut value = false;
    let options = words.iter().copied().take_while(move |word| {
        let option = word.starts_with('-');
        let goes_on = option || value;
        value = option && !word.contains('=');
        goes_on
    });
    options.collect::<Vec<_>>().into_iter()
}

/// What stands before the `=` of `word`.
fn name(word: &str) -> &str {
    word.split('=').next().unwrap_or(word)
}

/// `engines`, or the plain engine when they are none.
pub(super) fn or_plain(engines: &BTreeSet<&'static str>) -> BTreeSet<&'static str> {
    if engines.is_empty() {
        BTreeSet::from([DOCKER])
    } else {
        engines.clone()
    }
}

/// One fact for each of the images `names` in each of `engines`, or in Docker when no word names an
/// engine, because then the tests start their containers themselves. An engine that does not answer
/// in time, or does not hold an image, proves no pass.
pub(super) fn images(
    names: &[&str],
    engines: &BTreeSet<&'static str>,
    cwd: &std::path::Path,
    ask: &dyn Fn(&ToolQuery) -> Result<String, String>,
) -> Result<Vec<(String, String)>, Unkeyable> {
    let mut facts = Vec::new();
    if names.is_empty() {
        return Ok(facts);
    }
    for engine in &or_plain(engines) {
        let words = ["image", "inspect", "--format", "{{.Id}}"];
        let query = ToolQuery::new(*engine, words.iter().chain(names).copied(), cwd);
        let refused = |why: &str| {
            Unkeyable::new(format!(
                "the target runs, because the images in `container-images` are not all known: {why}"
            ))
        };
        let answer = ask(&query).map_err(|why| refused(&why))?;
        let ids: Vec<&str> = answer.split_whitespace().collect();
        if ids.len() != names.len() {
            return Err(refused(&format!("`{engine}` gave no ID for each of them")));
        }
        let fact = |(name, id): (&&str, &str)| (format!("{IMAGE}{engine}: {name}"), id.to_owned());
        facts.extend(names.iter().zip(ids).map(fact));
    }
    // Earlier runners could stamp a new image with the previous image's test results.
    facts.push(("fresh runner results".into(), "1".into()));
    Ok(facts)
}

/// The image that `before` and `after` name differently.
pub(super) fn changed<'a>(
    before: &'a [(String, String)],
    after: &[(String, String)],
) -> Option<&'a str> {
    let mut images = before.iter().filter(|(key, _)| is_image(key));
    let (key, _) = images.find(|fact| !after.contains(fact))?;
    key.split_once(": ").map(|(_, name)| name)
}

/// Whether the fact `key` is the ID of an image.
pub(super) fn is_image(key: &str) -> bool {
    key.starts_with(IMAGE)
}

#[cfg(test)]
mod tests;
