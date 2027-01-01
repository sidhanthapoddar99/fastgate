//! What a report leaves out before anyone reads it: secret values, the checkout's and the home's
//! absolute paths, every other absolute path outside the system's own folders, and the project's,
//! the host's and the account's names. A report also loses the project's own files and the names of
//! its checks. Each rule counts what it replaced, so the person sees every
//! redaction. A name that is also a common word is still replaced, because a confusing word costs
//! less than a leaked one.

mod credentials;
pub(crate) mod general;
mod paths;

use fastgate_workspace::config::secret::Secrets;
use paths::{Inside, folders};
use serde::Serialize;
use std::path::Path;

/// What stands for an absolute path that nothing else names.
pub(crate) const PATH: &str = "<path>";

/// One rule and how many times it replaced something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Redaction {
    pub rule: &'static str,
    pub count: usize,
}

/// What to leave out, gathered once; [`Redactor::apply`] runs the rules in this order, so a
/// longer and more specific match goes first: the checkout before the home that may hold it, a
/// host name before the account name inside it.
#[derive(Debug, Default)]
pub(crate) struct Redactor {
    /// Values of variables whose names say they hold a secret.
    pub secrets: Secrets,
    /// The checkout's absolute path in each spelling, such as as given and with links resolved.
    pub checkouts: Vec<String>,
    /// The home folder's absolute path in each spelling.
    pub homes: Vec<String>,
    pub projects: Vec<String>,
    pub hosts: Vec<String>,
    pub users: Vec<String>,
    /// The names that the project gave its parts, for a text that strangers read. With them, its
    /// own files go too.
    pub general: Option<general::Names>,
}

impl Redactor {
    /// The same, for a text that says nothing about the project.
    pub(crate) fn general(mut self, names: general::Names) -> Self {
        self.general = Some(names);
        self
    }

    /// `text` with every rule applied, and the rules that replaced something.
    pub(crate) fn apply(&self, text: &str) -> (String, Vec<Redaction>) {
        let mut done = Vec::new();
        let mut text = self.masked(text, &mut done);
        let mut note = |rule, (out, count): (String, usize)| {
            if count > 0 {
                done.push(Redaction { rule, count });
            }
            out
        };
        text = note("credential", credentials::masked(&text));
        let home = Inside::Whole("~/<path>");
        text = note(
            "checkout",
            folders(&text, &self.checkouts, Inside::Relative, "."),
        );
        text = note("home", folders(&text, &self.homes, home, "~"));
        text = note("path", paths::paths(&text));
        if let Some(names) = &self.general {
            text = note("file", general::files(&text));
            text = note("name", names.apply(&text));
        }
        // A project's name is matched in any case: a folder that stores it lowercases it.
        text = note("project", words(&text, &self.projects, "<project>", true));
        text = note("host", words(&text, &self.hosts, "<host>", true));
        text = note("user", words(&text, &self.users, "<user>", false));
        (text, done)
    }

    /// Secret values and URL passwords masked as the config view masks them; where two secrets
    /// start at one place, the longest is masked, so a short one never leaves a long one's rest.
    fn masked(&self, text: &str, done: &mut Vec<Redaction>) -> String {
        let out = self.secrets.mask(text);
        let mask = fastgate_base::secret::MASK;
        let count = out
            .matches(mask)
            .count()
            .saturating_sub(text.matches(mask).count());
        if count > 0 {
            done.push(Redaction {
                rule: "secret",
                count,
            });
        }
        out
    }
}

/// Each name, longest first, where it stands as a whole word, becomes `with`.
fn words(text: &str, names: &[String], with: &str, fold: bool) -> (String, usize) {
    let mut sorted: Vec<&String> = names.iter().filter(|n| n.chars().count() > 1).collect();
    sorted.sort_by_key(|n| std::cmp::Reverse(n.len()));
    sorted.dedup();
    let (mut text, mut count) = (text.to_owned(), 0);
    for name in sorted {
        let (out, n) = replace_bounded(&text, name, with, fold, boundary);
        (text, count) = (out, count + n);
    }
    (text, count)
}

/// A name ends at any character but a letter or a digit, so it is found inside a compound name
/// such as `acme-api` or `acme_core` too; longer names go first, so a name that holds a dash is
/// still found whole.
fn boundary(c: char) -> bool {
    !c.is_alphanumeric()
}

/// `from` where the characters before and after it pass `edge`, or the text starts or ends there.
/// `fold` finds it in any ASCII case.
pub(super) fn replace_bounded(
    text: &str,
    from: &str,
    with: &str,
    fold: bool,
    edge: impl Fn(char) -> bool,
) -> (String, usize) {
    if from.is_empty() {
        return (text.to_owned(), 0);
    }
    // ASCII lower case keeps every byte in its place, so a match found there is cut from `text`.
    let cased = |text: &str| match fold {
        true => text.to_ascii_lowercase(),
        false => text.to_owned(),
    };
    let (searched, from) = (cased(text), cased(from));
    let (mut out, mut count, mut at) = (String::with_capacity(text.len()), 0, 0);
    while let Some(found) = searched[at..].find(&from) {
        let start = at + found;
        let end = start + from.len();
        let before = text[..start].chars().next_back().is_none_or(&edge)
            || paths::escaped_space(&text[..start]);
        let after = text[end..].chars().next().is_none_or(&edge);
        out.push_str(&text[at..start]);
        if before && after {
            out.push_str(with);
            count += 1;
        } else {
            out.push_str(&text[start..end]);
        }
        at = end;
    }
    out.push_str(&text[at..]);
    (out, count)
}

/// The names and values on this machine that a report must not hold.
pub(crate) fn of_machine(checkout: Option<&Path>, projects: Vec<String>) -> Redactor {
    let homes = homes();
    let mut checkouts = Vec::new();
    if let Some(path) = checkout {
        checkouts.push(path.display().to_string());
        checkouts.extend(canonical(path));
    }
    Redactor {
        secrets: Secrets::default().with(secret_values()),
        checkouts,
        users: users(&homes),
        homes,
        projects,
        hosts: hosts(),
        general: None,
    }
}

/// Every spelling of a project's name: its folder's, and its ID with and without the hex part
/// fastgate adds. fastgate's own name is left out, because it is public and every log holds it.
pub(crate) fn project_names(folder: Option<&Path>, id: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = folder
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .into_iter()
        .collect();
    if let Some(id) = id {
        names.extend(id.rsplit_once('-').map(|(name, _)| name.to_owned()));
        names.push(id.to_owned());
    }
    names.retain(|name| !name.eq_ignore_ascii_case("fastgate"));
    names
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// The account's home in each spelling: as set, and with links resolved.
fn homes() -> Vec<String> {
    let mut homes: Vec<String> = ["HOME", "USERPROFILE"]
        .into_iter()
        .filter_map(var)
        .collect();
    homes.extend(homes.clone().iter().filter_map(|h| canonical(Path::new(h))));
    homes
}

/// The account's names: from the environment and the home folder's own name.
fn users(homes: &[String]) -> Vec<String> {
    let mut users: Vec<String> = ["USER", "LOGNAME", "USERNAME"]
        .into_iter()
        .filter_map(var)
        .collect();
    users.extend(homes.iter().filter_map(|h| {
        Path::new(h)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }));
    users
}

/// The machine's names, each also without its domain: from the environment, the kernel's
/// files on Linux, and `uname -n`, which macOS and the BSDs answer too.
fn hosts() -> Vec<String> {
    let mut hosts: Vec<String> = ["HOSTNAME", "COMPUTERNAME"]
        .into_iter()
        .filter_map(var)
        .collect();
    for file in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
        if let Ok(name) = std::fs::read_to_string(file) {
            hosts.push(name.trim().to_owned());
        }
    }
    hosts.extend(super::uname("-n"));
    let labels: Vec<String> = hosts
        .iter()
        .filter_map(|h| h.split('.').next())
        .map(str::to_owned)
        .collect();
    hosts.extend(labels);
    hosts.retain(|h| !h.is_empty());
    hosts
}

fn canonical(path: &Path) -> Option<String> {
    path.canonicalize().ok().map(|p| p.display().to_string())
}

/// The values of every variable whose name says it holds a secret. A value of three characters or
/// fewer would match ordinary text, and says too little to leak.
fn secret_values() -> Vec<String> {
    std::env::vars_os()
        .filter(|(name, _)| fastgate_base::secret::is_secret_name(name.as_encoded_bytes()))
        .filter_map(|(_, value)| value.into_string().ok())
        .filter(|value| value.chars().count() > 3)
        .collect()
}

#[cfg(test)]
mod tests;
