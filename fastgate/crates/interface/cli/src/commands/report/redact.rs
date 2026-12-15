//! What a report leaves out before anyone reads it: secret values, the checkout's and the home's
//! absolute paths, every other absolute path outside the system's own folders, and the project's,
//! the host's and the account's names. Each rule counts what it replaced, so the person sees every
//! redaction. A name that is also a common word is still replaced, because a confusing word costs
//! less than a leaked one.

use fastgate_workspace::config::secret;
use serde::Serialize;
use std::path::Path;

/// One rule and how many times it replaced something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Redaction {
    pub rule: &'static str,
    pub count: usize,
}

/// What to leave out, gathered once; [`Redactor::apply`] runs the rules in this order, so a
/// longer and more specific match goes first: the checkout before the home that may hold it, a
/// host name before the account name inside it.
#[derive(Debug, Default)]
pub(super) struct Redactor {
    /// Values of variables whose names say they hold a secret.
    pub secrets: Vec<String>,
    /// The checkout's absolute path in each spelling, such as as given and with links resolved.
    pub checkouts: Vec<String>,
    /// The home folder's absolute path in each spelling.
    pub homes: Vec<String>,
    pub projects: Vec<String>,
    pub hosts: Vec<String>,
    pub users: Vec<String>,
}

/// Absolute paths under these first folders are the system's own and say nothing about a person.
const SYSTEM: [&str; 12] = [
    "usr", "bin", "sbin", "lib", "lib32", "lib64", "etc", "proc", "sys", "dev", "opt", "nix",
];

impl Redactor {
    /// `text` with every rule applied, and the rules that replaced something.
    pub(super) fn apply(&self, text: &str) -> (String, Vec<Redaction>) {
        let mut done = Vec::new();
        let mut text = self.masked(text, &mut done);
        let mut note = |rule, (out, count): (String, usize)| {
            if count > 0 {
                done.push(Redaction { rule, count });
            }
            out
        };
        text = note("checkout", folders(&text, &self.checkouts, "", "."));
        text = note("home", folders(&text, &self.homes, "~/", "~"));
        text = note("path", paths(&text));
        text = note("project", words(&text, &self.projects, "<project>", false));
        text = note("host", words(&text, &self.hosts, "<host>", true));
        text = note("user", words(&text, &self.users, "<user>", false));
        (text, done)
    }

    /// Secret values and URL passwords masked as the config view masks them.
    fn masked(&self, text: &str, done: &mut Vec<Redaction>) -> String {
        let count = self
            .secrets
            .iter()
            .map(|value| text.matches(value.as_str()).count())
            .sum::<usize>()
            + secret::url_passwords(text).count();
        if count > 0 {
            done.push(Redaction {
                rule: "secret",
                count,
            });
        }
        secret::mask_values(text, &self.secrets)
    }
}

/// Each spelling of a folder, longest first: `<folder>/` becomes `inside`, and the folder alone
/// becomes `itself`.
fn folders(text: &str, spellings: &[String], inside: &str, itself: &str) -> (String, usize) {
    let mut sorted: Vec<&String> = spellings.iter().filter(|s| s.len() > 1).collect();
    sorted.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let (mut text, mut count) = (text.to_owned(), 0);
    for folder in sorted {
        let bare = folder.trim_end_matches('/');
        let (out, n) = replace_bounded(&text, &format!("{bare}/"), inside, path_edge, |_| true);
        let (out, m) = replace_bounded(&out, bare, itself, path_edge, path_edge);
        (text, count) = (out, count + n + m);
    }
    (text, count)
}

/// Every absolute path outside [`SYSTEM`], and every Windows drive path, becomes `<path>`.
fn paths(text: &str) -> (String, usize) {
    let (mut out, mut count, mut rest) = (String::with_capacity(text.len()), 0, text);
    let mut before = None;
    while let Some(c) = rest.chars().next() {
        let starts = before.is_none_or(|b: char| b.is_whitespace() || "\"'(=:,[<`".contains(b));
        let end = rest
            .find(|c: char| c.is_whitespace() || "\"'),;]>`".contains(c))
            .unwrap_or(rest.len());
        let token = &rest[..end];
        if starts && end > 0 && private_path(token) {
            out.push_str("<path>");
            count += 1;
            before = Some('>');
            rest = &rest[end..];
            continue;
        }
        out.push(c);
        before = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    (out, count)
}

fn private_path(token: &str) -> bool {
    let drive = token.as_bytes();
    if drive.len() > 3 && drive[0].is_ascii_alphabetic() && drive[1] == b':' && drive[2] == b'\\' {
        return true;
    }
    let Some(inner) = token.strip_prefix('/') else {
        return false;
    };
    // `//host/…` follows a URL's scheme; a bare `/` is not a path.
    if inner.is_empty() || inner.starts_with('/') {
        return false;
    }
    let first = inner.split('/').next().unwrap_or_default();
    !SYSTEM.contains(&first) || inner.starts_with("dev/shm")
}

/// Each name, longest first, where it stands as a whole word, becomes `with`.
fn words(text: &str, names: &[String], with: &str, fold: bool) -> (String, usize) {
    let mut sorted: Vec<&String> = names.iter().filter(|n| n.chars().count() > 1).collect();
    sorted.sort_by_key(|n| std::cmp::Reverse(n.len()));
    sorted.dedup();
    let (mut text, mut count) = (text.to_owned(), 0);
    for name in sorted {
        let (out, n) = if fold {
            replace_folded(&text, name, with)
        } else {
            replace_bounded(&text, name, with, boundary, boundary)
        };
        (text, count) = (out, count + n);
    }
    (text, count)
}

/// A path ends where a character that cannot be part of one stands.
fn path_edge(c: char) -> bool {
    !(c.is_alphanumeric() || "-_./~".contains(c))
}

/// A name ends where a character that cannot be part of one stands.
fn boundary(c: char) -> bool {
    !(c.is_alphanumeric() || c == '_' || c == '-')
}

/// `from` where the character before it passes `left` and the one after passes `right`, or the
/// text starts or ends there.
fn replace_bounded(
    text: &str,
    from: &str,
    with: &str,
    left: impl Fn(char) -> bool,
    right: impl Fn(char) -> bool,
) -> (String, usize) {
    if from.is_empty() {
        return (text.to_owned(), 0);
    }
    let (mut out, mut count, mut at) = (String::with_capacity(text.len()), 0, 0);
    while let Some(found) = text[at..].find(from) {
        let start = at + found;
        let end = start + from.len();
        let before = text[..start].chars().next_back().is_none_or(&left);
        let after = text[end..].chars().next().is_none_or(&right);
        out.push_str(&text[at..start]);
        if before && after {
            out.push_str(with);
            count += 1;
        } else {
            out.push_str(from);
        }
        at = end;
    }
    out.push_str(&text[at..]);
    (out, count)
}

/// [`replace_bounded`] ignoring ASCII case, because host names are not case-sensitive.
fn replace_folded(text: &str, from: &str, with: &str) -> (String, usize) {
    let lower = text.to_ascii_lowercase();
    let needle = from.to_ascii_lowercase();
    let (mut out, mut count, mut at) = (String::with_capacity(text.len()), 0, 0);
    while let Some(found) = lower[at..].find(&needle) {
        let start = at + found;
        let end = start + needle.len();
        let left = text[..start].chars().next_back().is_none_or(boundary);
        let right = text[end..].chars().next().is_none_or(boundary);
        out.push_str(&text[at..start]);
        if left && right {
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
pub(super) fn of_machine(checkout: Option<&Path>, projects: Vec<String>) -> Redactor {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let mut homes: Vec<String> = ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(|n| var(n))
        .collect();
    homes.extend(homes.clone().iter().filter_map(|h| canonical(Path::new(h))));
    let mut users: Vec<String> = ["USER", "LOGNAME", "USERNAME"]
        .iter()
        .filter_map(|n| var(n))
        .collect();
    users.extend(homes.iter().filter_map(|h| {
        Path::new(h)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }));
    let mut hosts: Vec<String> = ["HOSTNAME", "COMPUTERNAME"]
        .iter()
        .filter_map(|n| var(n))
        .collect();
    for file in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
        if let Ok(name) = std::fs::read_to_string(file) {
            hosts.push(name.trim().to_owned());
        }
    }
    let labels: Vec<String> = hosts
        .iter()
        .filter_map(|h| h.split('.').next())
        .map(str::to_owned)
        .collect();
    hosts.extend(labels);
    let mut checkouts = Vec::new();
    if let Some(path) = checkout {
        checkouts.push(path.display().to_string());
        checkouts.extend(canonical(path));
    }
    Redactor {
        secrets: secret_values(),
        checkouts,
        homes,
        projects,
        hosts: hosts.into_iter().filter(|h| !h.is_empty()).collect(),
        users,
    }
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
