//! The images that a target's containers start from, as facts of its key. The target names them,
//! and with that promises that its containers keep nothing that changes a result. Only the
//! engine's client is asked, and only for the IDs of images that it already holds.

use super::self_selecting::base;
use super::tools::{LATE, NO_ANSWER};
use crate::language::ToolQuery;
use fastgate_cache::Unkeyable;
use fastgate_cache::ordinary::facts;
use std::collections::BTreeSet;
use std::path::Path;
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

/// A local command such as compose config can change its answer when the client changes.
/// Count the clients in search order without starting them or reading their contents.
pub(super) fn clients(
    cwd: &Path,
    search: &std::ffi::OsStr,
    paths: &fastgate_base::path::AskedPaths,
) -> Result<(String, String), Unkeyable> {
    use fastgate_base::fs::file;
    use fastgate_base::path::GuardedPath;
    use sha2::{Digest, Sha256};

    let mut hash = Sha256::new();
    for (name, _) in ENGINES {
        for path in fastgate_base::executable::candidates(cwd, search, name) {
            let resolved = match paths.inspect_guarded(&path) {
                GuardedPath::Safe(resolved) => resolved,
                GuardedPath::Unsearchable => continue,
                GuardedPath::Blocked if fastgate_base::executable::passed_by(&path) => continue,
                GuardedPath::Blocked => {
                    return Err(Unkeyable::new(format!("cannot resolve `{name}` on PATH")));
                }
            };
            let meta = match std::fs::metadata(resolved) {
                Ok(meta) if meta.is_file() => meta,
                Ok(_) => continue,
                Err(e) if fastgate_base::executable::passed_over(e.kind()) => continue,
                Err(_) => return Err(Unkeyable::new(format!("cannot inspect `{name}` on PATH"))),
            };
            let changed = file::changed(&meta).unwrap_or_else(|| file::modified(&meta));
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update([0]);
            hash.update(meta.len().to_le_bytes());
            hash.update(changed.0.to_le_bytes());
            hash.update(changed.1.to_le_bytes());
        }
    }
    Ok((
        "container clients".into(),
        fastgate_base::hex::encode(hash.finalize()),
    ))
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
const VARIABLES: [&str; 5] = [
    "CONTAINERD_ADDRESS",
    "CONTAINER_CONNECTION",
    "CONTAINER_HOST",
    "DOCKER_CONTEXT",
    "DOCKER_HOST",
];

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
    cwd: &Path,
    ask: &Ask<'_>,
) -> Result<Vec<(String, String)>, Unkeyable> {
    let mut facts = Vec::new();
    if names.is_empty() {
        return Ok(facts);
    }
    for engine in &or_plain(engines) {
        let answer = ask(&inspect(engine, names, cwd))
            .map_err(|why| unknown((engine, names), cwd, ask, &why))?;
        let ids: Vec<&str> = answer.split_whitespace().collect();
        if ids.len() != names.len() {
            return Err(Unkeyable::new(format!(
                "the target runs, because `{engine}` gave no ID for each image in `container-images`"
            )));
        }
        let fact = |(name, id): (&&str, &str)| (facts::image(engine, name), id.to_owned());
        facts.extend(names.iter().zip(ids).map(fact));
    }
    // Earlier runners could stamp a new image with the previous image's test results.
    facts.push(("fresh runner results".into(), "1".into()));
    Ok(facts)
}

/// Puts a question to an engine: what it printed, or why it gave no answer.
type Ask<'a> = dyn Fn(&ToolQuery) -> Result<String, String> + 'a;

/// The question for the IDs of `names`.
fn inspect(engine: &str, names: &[&str], cwd: &Path) -> ToolQuery {
    let words = ["image", "inspect", "--format", "{{.Id}}"];
    ToolQuery::new(engine, words.iter().chain(names).copied(), cwd)
}

/// Why the target has no pass once `engine` gave no IDs of `names`, for the reason `why`. An image
/// to pull and an engine to start are two different repairs.
fn unknown((engine, names): (&str, &[&str]), cwd: &Path, ask: &Ask<'_>, why: &str) -> Unkeyable {
    let missing = match why.ends_with(NO_ANSWER) {
        true => missing((engine, names), cwd, ask),
        false => Vec::new(),
    };
    let (images, it) = match &missing[..] {
        [] => {
            let in_time = if why.ends_with(LATE) { " in time" } else { "" };
            return Unkeyable::new(format!(
                "the target runs, because `{engine}` did not answer{in_time}: {why}"
            ));
        }
        [one] => (format!("the image `{one}` is"), "it"),
        all => (format!("the images `{}` are", all.join("`, `")), "them"),
    };
    Unkeyable::new(format!(
        "the target runs, because {images} not on this computer. Pull or build {it} with \
         `{engine}`, and a pass can count"
    ))
}

/// Those of `names` that `engine` does not hold, or none when it does not work at all, because then
/// its failure says nothing of an image.
fn missing<'n>((engine, names): (&str, &[&'n str]), cwd: &Path, ask: &Ask<'_>) -> Vec<&'n str> {
    // An engine that works answers this whatever it holds, and mostly with an empty list.
    let works = ["image", "ls", "--quiet", "--filter", "dangling=true"];
    if ask(&ToolQuery::new(engine, works, cwd)).is_err() {
        return Vec::new();
    }
    let mut missing = Vec::new();
    for &name in names {
        match ask(&inspect(engine, &[name], cwd)) {
            Ok(_) => {}
            Err(why) if why.ends_with(NO_ANSWER) => missing.push(name),
            Err(_) => return Vec::new(),
        }
    }
    missing
}

#[cfg(test)]
mod tests;
