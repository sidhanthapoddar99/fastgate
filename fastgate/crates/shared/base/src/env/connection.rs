//! Which variables lead to a database, by one rule for every launch that must reach only the
//! database that a service hands it.

/// Whether a name is that of a database URL.
fn database_url_name(name: &str) -> bool {
    name == "DATABASE_URL" || name.ends_with("_DATABASE_URL")
}

/// Whether a variable leads to a database: a libpq setting, a database URL or list of them, or a
/// value that holds a PostgreSQL URL or a keyword DSN. A launch that gets its database from a
/// service sees none but the service's own.
pub fn leads_to_database(name: &str, value: &str) -> bool {
    name.starts_with("PG")
        || database_url_name(name)
        || name.ends_with("_DATABASE_URLS")
        || has_postgres_url(value)
        || keyword_dsn(value)
}

/// Whether a value holds a PostgreSQL URL.
fn has_postgres_url(value: &str) -> bool {
    value.contains("postgres://") || value.contains("postgresql://")
}

/// Whether a value is a libpq keyword DSN.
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

    /// A test that reaches another database than its own can pass while it tests nothing, or spoil
    /// real data.
    #[test]
    fn every_way_to_a_database_is_known_by_its_name_or_its_value() {
        for (name, value) in [
            ("DATABASE_URL", "anything"),
            ("TEST_DATABASE_URL", "anything"),
            ("WORKER_DATABASE_URLS", "anything"),
            ("PGHOST", "db.internal"),
            ("PGSERVICE", "dev"),
            ("SHOP_DB", "postgres://dev:pw@db/shop"),
            ("SHOP_DBS", "first postgresql://dev@db/shop"),
            ("DSN", "application_name=test host=other dbname=other"),
            ("DSN", "hostaddr=192.0.2.1"),
            ("DSN", "tcp_user_timeout=1000 host=other"),
            ("DSN", "sslmode=require host=other"),
        ] {
            assert!(leads_to_database(name, value), "{name}={value}");
        }
        for (name, value) in [
            ("HOME", "/home/dev"),
            ("API_URL", "http://127.0.0.1:8080/?host=other"),
            ("DATABASE_NAME", "shop"),
            ("FLAGS", "color=always"),
        ] {
            assert!(!leads_to_database(name, value), "{name}={value}");
        }
    }
}
