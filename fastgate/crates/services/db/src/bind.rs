//! The variables a case and its copy's hooks run with. Every connection variable they could read
//! names their own copy:
//! - inherited libpq variables, database URLs, keyword DSNs and the run file are removed;
//! - `DATABASE_URL` and libpq's variables are set to the copy;
//! - the project's variables are expanded for it.
//!
//! A configured variable whose URL or libpq value names anything else is an error, and the case
//! does not run, because a test that reaches another database can pass while testing nothing.

use crate::copy::Copy;
use crate::spec::Urls;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

/// What to take away from the caller's environment, and what to set.
#[derive(Clone, PartialEq, Eq)]
pub struct Bound {
    pub remove: Vec<OsString>,
    pub set: BTreeMap<String, String>,
}

impl std::fmt::Debug for Bound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bound")
            .field("remove", &self.remove)
            .field("names", &self.set.keys())
            .finish_non_exhaustive()
    }
}

impl Bound {
    /// Apply to a command that starts from the caller's environment.
    pub fn apply(&self, cmd: &mut std::process::Command) {
        for name in &self.remove {
            cmd.env_remove(name);
        }
        cmd.envs(&self.set);
    }
}

/// Bind `configured`, expanded for `urls`, to the copy `copy` on the server at `port`, over the
/// caller's variables `caller`.
pub fn bind(
    caller: impl IntoIterator<Item = (OsString, OsString)>,
    configured: &BTreeMap<String, String>,
    urls: &Urls,
    copy: &Copy,
    port: u16,
) -> Result<Bound, String> {
    let remove = inherited_names(caller).collect();
    let first = urls.schema_url(0).unwrap_or_else(|| urls.base());
    let mut set = BTreeMap::from([
        ("DATABASE_URL".to_owned(), first),
        ("PGHOST".to_owned(), "127.0.0.1".to_owned()),
        ("PGPORT".to_owned(), port.to_string()),
        ("PGDATABASE".to_owned(), copy.name.clone()),
        ("PGUSER".to_owned(), copy.name.clone()),
        ("PGPASSWORD".to_owned(), copy.password.clone()),
    ]);
    if let Some(schema) = urls.schemas.first() {
        set.insert("PGOPTIONS".into(), format!("-c search_path={schema}"));
    }
    let allowed = std::iter::once(urls.base())
        .chain((0..urls.schemas.len()).filter_map(|i| urls.schema_url(i)))
        .collect::<Vec<_>>();
    for (k, v) in configured {
        let value = urls
            .expand(v)
            .map_err(|_| format!("variable {k} has an invalid database placeholder"))?;
        let verified = if k.starts_with("PG") {
            set.get(k) == Some(&value)
        } else {
            allowed_value(k, &value, &allowed)
        };
        if !verified {
            return Err(format!(
                "variable {k} must use the broker's connection settings"
            ));
        }
        set.insert(k.clone(), value);
    }
    Ok(Bound { remove, set })
}

fn allowed_value(name: &str, value: &str, allowed: &[String]) -> bool {
    let is_copy_url = |url: &str| allowed.iter().any(|generated| generated == url);
    if database_url_name(name) {
        return is_copy_url(value);
    }
    if has_postgres_url(value) {
        return value.split_whitespace().all(is_copy_url);
    }
    !keyword_dsn(value)
}

fn database_url_name(name: &str) -> bool {
    name == "DATABASE_URL" || name.ends_with("_DATABASE_URL")
}

/// Remove ambient connections from the session command before passing the broker's own inputs.
pub fn clear_inherited(command: &mut std::process::Command) {
    for name in inherited_names(std::env::vars_os()) {
        command.env_remove(name);
    }
}

fn inherited_names(
    caller: impl IntoIterator<Item = (OsString, OsString)>,
) -> impl Iterator<Item = OsString> {
    caller
        .into_iter()
        .filter(|(name, value)| inherited_connection(name, value))
        .map(|(name, _)| name)
}

fn inherited_connection(name: &OsStr, value: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let value = value.to_string_lossy();
    name.starts_with("PG")
        || database_url_name(&name)
        || name.ends_with("_DATABASE_URLS")
        || name == fastgate_base::env::DB_RUN_FILE_ENV
        || has_postgres_url(&value)
        || keyword_dsn(&value)
}

fn has_postgres_url(value: &str) -> bool {
    value.contains("postgres://") || value.contains("postgresql://")
}

fn keyword_dsn(value: &str) -> bool {
    let Some((key, _)) = value.split_once('=') else {
        return false;
    };
    let key = key.trim();
    matches!(
        key,
        "host"
            | "hostaddr"
            | "port"
            | "dbname"
            | "user"
            | "password"
            | "passfile"
            | "service"
            | "servicefile"
            | "options"
            | "application_name"
            | "fallback_application_name"
            | "connect_timeout"
            | "tcp_user_timeout"
            | "client_encoding"
            | "replication"
            | "target_session_attrs"
            | "load_balance_hosts"
            | "channel_binding"
            | "require_auth"
            | "requirepeer"
    ) || key.starts_with("ssl")
        || key.starts_with("keepalives")
        || key.starts_with("gss")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy() -> (Copy, Urls) {
        let c = Copy {
            name: "fgc_x".into(),
            schemas: vec!["test_a".into(), "test_b".into()],
            password: "pw".into(),
        };
        let urls = Urls {
            server: c.server_url(5555),
            database: c.name.clone(),
            schemas: c.schemas.clone(),
            root: "/work/tree".into(),
        };
        (c, urls)
    }

    fn os(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs.iter().map(|(k, v)| (k.into(), v.into())).collect()
    }

    #[test]
    fn worker_bindings_do_not_print_controller_or_worker_credentials() {
        let (copy, urls) = copy();
        let mut bound = bind([], &BTreeMap::new(), &urls, &copy, 5555).unwrap();
        bound.set.insert("WORKER_URLS".into(), urls.base());
        let shown = format!("{bound:?}");
        assert!(!shown.contains("postgresql://"));
        assert!(!shown.contains(&copy.password));
    }

    #[test]
    fn inherited_connections_go_and_every_variable_names_the_copy() {
        let (c, urls) = copy();
        let caller = os(&[
            ("DATABASE_URL", "postgresql://dev@db/harbor"),
            ("PGHOST", "db.internal"),
            ("PGSERVICE", "dev"),
            ("HARBOR_DB", "postgres://dev:secret@db/harbor"),
            (
                "OTHER_DSN",
                "application_name=fixture host=dummy dbname=other",
            ),
            ("FASTGATE_DB_RUN_FILE", "/home/x/run.json"),
            ("HOME", "/home/x"),
        ]);
        let configured = BTreeMap::from([("APP_URLS".to_owned(), "{urls}".to_owned())]);
        let b = bind(caller, &configured, &urls, &c, 5555).expect("bound");
        let removed: Vec<_> = b.remove.iter().map(|k| k.to_string_lossy()).collect();
        assert_eq!(
            removed,
            [
                "DATABASE_URL",
                "PGHOST",
                "PGSERVICE",
                "HARBOR_DB",
                "OTHER_DSN",
                "FASTGATE_DB_RUN_FILE"
            ]
        );
        let base = "postgresql://fgc_x:pw@127.0.0.1:5555/fgc_x";
        assert_eq!(
            b.set["DATABASE_URL"],
            format!("{base}?options=-c%20search_path%3Dtest_a")
        );
        assert_eq!(b.set["PGDATABASE"], "fgc_x");
        assert_eq!(b.set["PGUSER"], "fgc_x");
        assert_eq!(b.set["PGPASSWORD"], "pw");
        assert_eq!(b.set["PGOPTIONS"], "-c search_path=test_a");
        assert!(b.set["APP_URLS"].contains("search_path%3Dtest_b"));
    }

    #[test]
    fn a_configured_variable_that_names_another_database_stops_the_case() {
        let (c, urls) = copy();
        for (k, v) in [
            ("X_URL", "postgresql://dev:secret@db:5432/harbor"),
            ("X_URL", "postgresql://fgc_x:pw@127.0.0.1:5555/fgc_xy"),
            ("PGDATABASE", "harbor"),
            ("DATABASE_URL", "{base-url} postgres://other/db"),
        ] {
            let configured = BTreeMap::from([(k.to_owned(), v.to_owned())]);
            let e = bind(vec![], &configured, &urls, &c, 5555).expect_err(v);
            assert!(!e.contains("secret"), "{e}");
        }
        let fine = BTreeMap::from([("DATABASE_URL".to_owned(), "{base-url}".to_owned())]);
        bind(vec![], &fine, &urls, &c, 5555).expect("the copy without options");
    }

    #[test]
    fn connection_overrides_are_refused_without_echoing_their_values() {
        let (copy, urls) = copy();
        for (name, value) in [
            (
                "DATABASE_URL",
                "dbname=other host=dummy password=dummy-secret",
            ),
            ("APP_DSN", "application_name=test hostaddr=dummy"),
            ("APP_DSN", "tcp_user_timeout=1000 host=dummy dbname=dummy"),
            ("PGSERVICE", "dummy-service"),
            ("PGSERVICEFILE", "/tmp/dummy-service"),
            ("PGHOSTADDR", "127.0.0.2"),
            ("PGPASSWORD", "dummy-secret"),
            ("PGOPTIONS", "-c search_path=dummy"),
            ("DATABASE_URL", "{base-url}?host=dummy"),
            ("TEST_DATABASE_URL", "{url}&dbname=dummy"),
            ("APP_URL", "{url} -c search_path=dummy"),
        ] {
            let configured = BTreeMap::from([(name.to_owned(), value.to_owned())]);
            let error = bind(vec![], &configured, &urls, &copy, 5555).unwrap_err();
            assert!(error.contains(name));
            assert!(!error.contains("dummy"));
        }
    }
}
