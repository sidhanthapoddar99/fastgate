//! Fixed database names on a shared server: `CREATE`, `DROP` or `ALTER DATABASE` on a literal
//! name in SQL a test sends, and a connection whose literal URL or conninfo names a database on
//! this machine. A URL on another host, or on a port below 1024, is a fixture the code parses,
//! not a server the test reaches.

use super::{Act, Hit, call_parts, last_name, under};
use crate::find::{literal, text};
use crate::lang::Lang;
use crate::policy::Rule;
use tree_sitter::Node;

const STRINGS: [&str; 4] = [
    "string_literal",
    "raw_string_literal",
    "string",
    "template_string",
];
const CONNECTS: [&str; 13] = [
    "connect",
    "connect_lazy",
    "connect_with",
    "create_engine",
    "create_async_engine",
    "create_pool",
    "ConnectionPool",
    "AsyncConnectionPool",
    "Pool",
    "Client",
    "postgres",
    "SQL",
    "createPool",
];

pub(super) fn detect<'t>(node: Node<'t>, _lang: Lang, src: &[u8]) -> Option<Hit<'t>> {
    if STRINGS.contains(&node.kind()) {
        let (verb, name) = ddl(text(node, src))?;
        return Some(hit(node, Act::Takes, name, format!("{verb} DATABASE")));
    }
    let (callee, list) = call_parts(node, src)?;
    if !CONNECTS.contains(&last_name(callee)) {
        return None;
    }
    let name = under(list)
        .into_iter()
        .filter(|n| STRINGS.contains(&n.kind()))
        .find_map(|n| literal(n, src).and_then(|s| database(&s)))?;
    Some(hit(
        node,
        Act::Reaches,
        name,
        super::callee_shape(node, src),
    ))
}

fn hit(node: Node<'_>, act: Act, name: String, call: String) -> Hit<'_> {
    Hit {
        rule: Rule::TestSharedDatabase,
        act,
        what: format!("database `{name}`"),
        place: None,
        call,
        node,
    }
}

/// The first `CREATE`, `DROP` or `ALTER DATABASE` on a literal name in some SQL.
pub(super) fn ddl(sql: &str) -> Option<(&'static str, String)> {
    let lower = sql.to_ascii_lowercase();
    for verb in ["CREATE", "DROP", "ALTER"] {
        let marker = format!("{} database ", verb.to_ascii_lowercase());
        let Some(at) = lower.find(&marker) else {
            continue;
        };
        let mut rest = sql[at + marker.len()..].trim_start();
        for skip in ["IF NOT EXISTS ", "IF EXISTS "] {
            if rest.to_ascii_uppercase().starts_with(skip) {
                rest = rest[skip.len()..].trim_start();
            }
        }
        let name: String = rest
            .trim_start_matches('"')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let after = rest.trim_start_matches('"').chars().nth(name.len());
        let built = matches!(after, Some('{' | '$' | '%' | ':' | '`'));
        if !name.is_empty() && !built && !name.chars().all(|c| c.is_ascii_digit()) {
            return Some((verb, name));
        }
    }
    None
}

/// The database a literal URL or conninfo names on this machine.
pub(super) fn database(s: &str) -> Option<String> {
    let (host, port, name) = url_parts(s).or_else(|| conninfo_parts(s))?;
    let local = host.is_empty()
        || host == "localhost"
        || host.starts_with("127.")
        || host == "[::1]"
        || host.starts_with('/');
    let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n >= 1024));
    let literal_name = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    (local && port_ok && literal_name).then_some(name)
}

/// A connection's host, port and database name.
type Parts = (String, Option<String>, String);

/// The parts of a `postgres://`, `postgresql://` or `mysql://` URL.
fn url_parts(s: &str) -> Option<Parts> {
    let lower = s.to_ascii_lowercase();
    let rest = ["postgres://", "postgresql://", "mysql://"]
        .iter()
        .find_map(|p| lower.starts_with(p).then(|| &s[p.len()..]))?;
    let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
    let (authority, path) = rest.split_once('/')?;
    let (host, port) = authority
        .rsplit_once(':')
        .map_or((authority, None), |(h, p)| (h, Some(p)));
    Some((
        host.to_owned(),
        port.map(str::to_owned),
        path.split(['?', '#']).next()?.to_owned(),
    ))
}

/// The parts of a `key=value` conninfo string that names a database.
fn conninfo_parts(s: &str) -> Option<Parts> {
    if !s.contains("dbname=") {
        return None;
    }
    let field = |k: &str| {
        s.split_whitespace()
            .find_map(|f| f.strip_prefix(k))
            .map(|v| v.trim_matches('\'').to_owned())
    };
    Some((
        field("host=").unwrap_or_default(),
        field("port="),
        field("dbname=")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::{database, ddl};

    #[test]
    fn a_fixed_name_is_one_spelled_whole() {
        assert_eq!(
            ddl("ALTER DATABASE studio_test SET x TO y"),
            Some(("ALTER", "studio_test".to_owned()))
        );
        assert_eq!(
            ddl("drop database if exists \"copy_1\""),
            Some(("DROP", "copy_1".to_owned()))
        );
        assert_eq!(ddl("CREATE DATABASE {name}"), None);
        assert_eq!(ddl("CREATE DATABASE app_$1"), None);
        assert_eq!(
            database("postgres://u:p@127.0.0.1:5439/disposable"),
            Some("disposable".to_owned())
        );
        assert_eq!(
            database("postgresql://localhost/fixture?sslmode=disable"),
            Some("fixture".to_owned())
        );
        assert_eq!(
            database("host=localhost port=5432 dbname=application"),
            Some("application".to_owned())
        );
        assert_eq!(database("postgres://u@127.0.0.1:9/offline"), None);
        assert_eq!(database("postgresql://fixture.invalid/disposable"), None);
        assert_eq!(database("postgres://u@127.0.0.1:5432/"), None);
    }
}
