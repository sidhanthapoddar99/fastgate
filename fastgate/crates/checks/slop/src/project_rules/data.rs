//! Ask once per matching file, or once per value in its data.

use super::Check;
use super::files::{Data, under};
use super::template::{Bindings, Pattern};
use fastgate_diag::Location;
use serde_json::Value;

pub(super) struct ForEach<'a> {
    pub(super) file: Pattern<'a>,
    pub(super) key: &'a [String],
    pub(super) reads: Option<Pattern<'a>>,
    pub(super) needs: Vec<Pattern<'a>>,
}

impl ForEach<'_> {
    pub(super) fn check(&self, data: &mut Data, check: &mut Check<'_>) {
        let paths = check.paths;
        let source = self.file.fill(&Bindings::new());
        let name = source
            .rsplit('/')
            .next()
            .filter(|s| !s.contains(['<', '*', '?', '[', '{']));
        check.counts.filename = name.map(str::to_owned);
        let prefix = if name.is_some() { "" } else { self.file.prefix };
        check.hidden(&self.file);
        for path in under(&paths.names, prefix) {
            if paths.blocked.contains_key(path) {
                continue;
            }
            let Some(values) = self.source(check, path, name) else {
                continue;
            };
            let Some(reads) = &self.reads else {
                check.counts.places += 1;
                self.require(check, path, &values, None);
                continue;
            };
            let Some(data) = data.get(path, check) else {
                continue;
            };
            check.counts.places += 1;
            for text in texts(data, self.key, path, check) {
                let Some(bound) = reads.bind(text, &values) else {
                    let key = self.key.join(".");
                    let why = format!("value `{text}` does not fit `reads` at `{key}`");
                    check.problem(Location::file(path), why);
                    continue;
                };
                if !check.exempt(path, &bound) {
                    self.require(check, path, &bound, Some(text));
                }
            }
        }
    }

    fn source(&self, check: &mut Check<'_>, path: &str, name: Option<&str>) -> Option<Bindings> {
        let (dir, leaf) = path.rsplit_once('/').unwrap_or((".", path));
        if name.is_some_and(|n| n != leaf) {
            return None;
        }
        let empty = Bindings::new();
        let values = self.file.bind(path, &empty);
        if values.is_none() && name.is_none() {
            return None;
        }
        if check.exempt(path, values.as_ref().unwrap_or(&empty)) {
            check.counts.excepted += 1;
            return None;
        }
        if values.is_none() {
            check.counts.missed += 1;
            if check.counts.folders.len() < 3 {
                check.counts.folders.push(dir.to_owned());
            }
        }
        values
    }

    fn require(&self, check: &mut Check<'_>, file: &str, values: &Bindings, value: Option<&str>) {
        let mut missing = Vec::new();
        for need in &self.needs {
            let mut path = need.fill(values);
            let mut base = "";
            if need.prefix.starts_with("./") {
                base = file.rfind('/').map_or("", |i| &file[..=i]);
                path.replace_range(..2, base);
            }
            if !check.exempt(&path, values) && missing_path(need, &path, base, values, check) {
                missing.push(path);
            }
        }
        if !missing.is_empty() {
            let what = value.map_or_else(|| "file".into(), |v| format!("value `{v}`"));
            let why = format!("{what} is missing {}", missing.join(", "));
            check.problem(Location::file(file), why);
        }
    }
}

/// Report a malformed list once and still check every text it contains.
fn texts<'a>(data: &'a Value, key: &[String], path: &str, check: &mut Check<'_>) -> Vec<&'a str> {
    let items = match key.iter().try_fold(data, |v, key| v.get(key.as_str())) {
        Some(Value::Array(list)) => list.as_slice(),
        Some(item) => std::slice::from_ref(item),
        None => &[],
    };
    let texts: Vec<_> = items.iter().filter_map(Value::as_str).collect();
    if texts.is_empty() || texts.len() < items.len() {
        let why = format!("expected text or a list of texts at `{}`", key.join("."));
        check.problem(Location::file(path), why);
    }
    texts
}

/// A blocked path can leave a requirement undecided. One known match settles a glob.
fn missing_path(
    need: &Pattern<'_>,
    path: &str,
    base: &str,
    values: &Bindings,
    check: &mut Check<'_>,
) -> bool {
    let paths = check.paths;
    let prefix = need.prefix.strip_prefix("./").unwrap_or(need.prefix);
    let start = need.glob.then(|| format!("{base}{prefix}"));
    let found = under(&paths.names, start.as_deref().unwrap_or(path)).any(|name| {
        !paths.blocked.contains_key(name)
            && need
                .targets(&name[base.len()..])
                .any(|p| need.matches(p, values))
    });
    let mut absent = !found;
    for (name, reason) in &paths.blocked {
        if let Some(local) = name.strip_prefix(base)
            && need.gap(local, values).is_some()
        {
            check.unread(name, reason, !found);
            absent = false;
        }
    }
    absent
}
