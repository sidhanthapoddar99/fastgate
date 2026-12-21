//! One database as a run uses it: the server, the template's recipe, and what each copy hands a test.
//! The config crate resolves a `[database.<name>]` table into this, so the broker never reads TOML.

use fastgate_base::sync::lock;
use globset::GlobMatcher;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// A resolved `[database.<name>]`.
#[derive(Clone)]
pub struct Database {
    /// The queue's project identity, shared by its worktrees.
    pub project_id: String,
    pub name: String,
    pub project_root: PathBuf,
    pub server: crate::server::Spec,
    /// The schema names the template holds. Each copy renames each to a fresh `test_<32 hex>`.
    pub schemas: Vec<String>,
    /// Globs of files, relative to the project root, hashed into the template's name.
    pub inputs: Vec<String>,
    /// The command that builds the template, run once per schema from the project root.
    pub build: Vec<String>,
    /// Variables for `build`, with placeholders.
    pub build_env: BTreeMap<String, String>,
    /// The file `build` starts: the one its search path finds from the project root, or the one a
    /// version manager there starts in its place. `None` when none is found.
    pub build_program: Option<PathBuf>,
    /// Variables for each test, with placeholders.
    pub env: BTreeMap<String, String>,
    /// The connections each case of a run's target may hold at once: its role's limit. Admission
    /// runs fewer cases at once when the server has too few, never gives a case less.
    pub connections_per_case: u32,
    pub before_rename: Option<Hook>,
    pub after_copy: Option<Hook>,
    pub before_drop: Option<Hook>,
    /// How long a server may sit with no run holding it before it stops itself, and another server
    /// of this home before this run's start stops it: the global `[db] idle-stop-minutes`.
    pub idle_stop: std::time::Duration,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("project_id", &self.project_id)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// Literal commands preserve the original argument bytes, including braces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Expansion {
    #[default]
    Literal,
    Copy,
    Schema,
}

/// A command run around a copy, for the cases its filter matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hook {
    #[serde(default)]
    pub expand: Expansion,
    pub command: Vec<String>,
    /// Globs over the case name, such as `canvas_http_ws::*`. Empty means every case.
    pub cases: Vec<String>,
}

impl Hook {
    /// Whether the hook runs for `case`. A case with no known name matches only an unfiltered hook.
    /// A glob that does not compile matches nothing, and the others still match.
    pub fn matches(&self, case: Option<&str>) -> bool {
        if self.cases.is_empty() {
            return true;
        }
        let Some(case) = case else { return false };
        compiled(&self.cases).iter().any(|g| g.is_match(case))
    }
}

/// The most filters [`compiled`] keeps. A process sees one or two per database, so a full memo is
/// only ever a sign of something unusual, and it starts again rather than grow.
const COMPILED_MAX: usize = 64;

/// The globs of `cases` that compile, compiled once per process. The memo is keyed by the filter's
/// own text, so a hook whose `cases` change is compiled again, never matched with old globs.
fn compiled(cases: &[String]) -> Arc<[GlobMatcher]> {
    static MEMO: Mutex<BTreeMap<Vec<String>, Arc<[GlobMatcher]>>> = Mutex::new(BTreeMap::new());
    let mut memo = lock(&MEMO);
    if let Some(found) = memo.get(cases) {
        return Arc::clone(found);
    }
    #[cfg(test)]
    tests::COMPILES.with(|c| c.set(c.get() + 1));
    let globs: Arc<[GlobMatcher]> = cases
        .iter()
        .filter_map(|g| globset::Glob::new(g).ok())
        .map(|g| g.compile_matcher())
        .collect();
    if memo.len() >= COMPILED_MAX {
        memo.clear();
    }
    memo.insert(cases.to_vec(), Arc::clone(&globs));
    globs
}

/// What the placeholders of one database (a copy, or a template build) expand to.
#[derive(Clone)]
pub struct Urls {
    /// `postgresql://user:password@host:port`, with no database.
    pub server: String,
    pub database: String,
    pub schemas: Vec<String>,
    /// The checkout whose tests or template this database serves.
    pub root: PathBuf,
    /// The Docker id of the server container that holds this database, so a tool in a container
    /// of its own can join its network. `None` where no container is recorded.
    pub container: Option<String>,
}

impl std::fmt::Debug for Urls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Urls")
            .field("database", &self.database)
            .field("schemas", &self.schemas)
            .finish_non_exhaustive()
    }
}

impl Urls {
    pub fn base(&self) -> String {
        format!("{}/{}", self.server, self.database)
    }

    /// The URL a case connects with when it names no schema: the first schema's, or the database's
    /// when the template holds none. A copy's `DATABASE_URL` and every worker URL take this one, so
    /// a plain query finds the copy's renamed tables on each.
    pub fn url(&self) -> String {
        self.schema_url(0).unwrap_or_else(|| self.base())
    }

    /// The URL whose connections use schema `i`: one simple `search_path` in `options`. The space
    /// is `%20`, because libpq decodes percent escapes only, and reads a `+` as itself.
    pub fn schema_url(&self, i: usize) -> Option<String> {
        self.schemas
            .get(i)
            .map(|s| format!("{}?options=-c%20search_path%3D{s}", self.base()))
    }

    /// `text` with each placeholder replaced: `{url}`, `{url:N}`, `{urls}`, `{schema}`, `{schema:N}`,
    /// `{base-url}`, `{database}`, `{root}`, `{container}`; `{{` is a literal brace. An unknown
    /// placeholder is an error, and so is `{container}` with no container, never an empty word.
    pub fn expand(&self, text: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            if rest[open..].starts_with("{{") {
                out.push('{');
                rest = &rest[open + 2..];
                continue;
            }
            let close = rest[open..]
                .find('}')
                .ok_or_else(|| format!("`{text}` has a `{{` with no `}}`"))?;
            out.push_str(&self.placeholder(&rest[open + 1..open + close])?);
            rest = &rest[open + close + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }

    fn placeholder(&self, name: &str) -> Result<String, String> {
        let (kind, index) = match name.split_once(':') {
            Some((k, i)) => (
                k,
                i.parse::<usize>()
                    .map_err(|_| format!("`{{{name}}}` needs a number after `:`"))?,
            ),
            None => (name, 0),
        };
        let missing = || {
            format!(
                "`{{{name}}}` names schema {index}, and the template holds {}",
                self.schemas.len()
            )
        };
        match kind {
            "url" => self.schema_url(index).ok_or_else(missing),
            "schema" => self.schemas.get(index).cloned().ok_or_else(missing),
            "urls" if !name.contains(':') => Ok((0..self.schemas.len())
                .filter_map(|i| self.schema_url(i))
                .collect::<Vec<_>>()
                .join(" ")),
            "base-url" if !name.contains(':') => Ok(self.base()),
            "database" if !name.contains(':') => Ok(self.database.clone()),
            "root" if !name.contains(':') => Ok(self
                .root
                .to_str()
                .ok_or("`{root}` is a path that is not valid text")?
                .to_owned()),
            "container" if !name.contains(':') => self.container.clone().ok_or_else(|| {
                "`{container}` names the database server's container, and this database has no container recorded".to_owned()
            }),
            _ => Err(format!(
                "`{{{name}}}` is not a placeholder; use url, url:N, urls, schema, schema:N, base-url, database, root or container"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// How many filters this thread compiled.
        pub(super) static COMPILES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn compiles() -> usize {
        COMPILES.with(std::cell::Cell::get)
    }

    fn urls() -> Urls {
        Urls {
            server: "postgresql://u:p@127.0.0.1:5".into(),
            database: "d".into(),
            schemas: vec!["test_a".into(), "test_b".into()],
            root: "/work/tree".into(),
            container: None,
        }
    }

    #[test]
    fn placeholders_expand() {
        let u = urls();
        assert_eq!(
            u.expand("{url}").unwrap(),
            "postgresql://u:p@127.0.0.1:5/d?options=-c%20search_path%3Dtest_a"
        );
        assert_eq!(
            u.expand("{url:1}").unwrap(),
            "postgresql://u:p@127.0.0.1:5/d?options=-c%20search_path%3Dtest_b"
        );
        assert_eq!(u.expand("{urls}").unwrap().split(' ').count(), 2);
        assert_eq!(u.expand("x{schema:1}y{{z").unwrap(), "xtest_by{z");
        assert_eq!(
            u.expand("{base-url} {database}").unwrap(),
            "postgresql://u:p@127.0.0.1:5/d d"
        );
        assert_eq!(u.expand("{root}/seed").unwrap(), "/work/tree/seed");
        for bad in ["{url:2}", "{nope}", "{url", "{url:x}", "{urls:1}"] {
            assert!(u.expand(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_container_placeholder_names_the_server_and_never_expands_to_nothing() {
        let mut u = urls();
        u.container = Some("4f2a".into());
        assert_eq!(
            u.expand("--network=container:{container}").unwrap(),
            "--network=container:4f2a"
        );
        assert!(u.expand("{container:1}").is_err());
        u.container = None;
        let e = u.expand("container:{container}").unwrap_err();
        assert!(e.contains("no container"), "{e}");
    }

    #[test]
    fn a_hook_filter_matches_case_names() {
        let h = Hook {
            expand: Default::default(),
            command: vec!["x".into()],
            cases: vec!["canvas_http_ws::*".into()],
        };
        assert!(h.matches(Some("canvas_http_ws::presence::a")));
        assert!(!h.matches(Some("canvas_runtime::a")));
        assert!(!h.matches(None));
        let all = Hook {
            expand: Default::default(),
            command: vec!["x".into()],
            cases: vec![],
        };
        assert!(all.matches(None));
    }

    #[test]
    fn a_filter_is_compiled_once_however_often_it_is_matched() {
        let h = Hook {
            expand: Default::default(),
            command: vec!["x".into()],
            cases: vec!["once_only_filter::*".into(), "[".into()],
        };
        let before = compiles();
        for _ in 0..5 {
            assert!(h.matches(Some("once_only_filter::a")));
            assert!(!h.matches(Some("other::a")));
        }
        assert_eq!(compiles() - before, 1);
        let copy = h.clone();
        assert!(copy.matches(Some("once_only_filter::b")));
        assert_eq!(
            compiles() - before,
            1,
            "a copy of the hook shares its globs"
        );
    }

    #[test]
    fn a_changed_filter_is_compiled_again_and_a_bad_glob_matches_nothing() {
        let mut h = Hook {
            expand: Default::default(),
            command: vec!["x".into()],
            cases: vec!["changed_filter_a::*".into()],
        };
        assert!(h.matches(Some("changed_filter_a::x")));
        h.cases = vec!["changed_filter_b::*".into(), "[unclosed".into()];
        assert!(
            !h.matches(Some("changed_filter_a::x")),
            "the old glob is gone"
        );
        assert!(h.matches(Some("changed_filter_b::x")));
        assert!(
            !h.matches(Some("[unclosed")),
            "a glob that does not compile"
        );
        h.cases = vec!["[unclosed".into()];
        assert!(!h.matches(Some("anything")));
    }
}
