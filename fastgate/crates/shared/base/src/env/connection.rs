//! Which variables lead to a database, by one rule for the broker and the launches it binds.

/// Whether a name is that of a database URL.
pub fn database_url_name(name: &str) -> bool {
    name == "DATABASE_URL" || name.ends_with("_DATABASE_URL")
}

/// Whether a variable leads to a database: a libpq setting, a database URL or list of them, the
/// broker's run file, or a value that holds a PostgreSQL URL or a keyword DSN. A launch bound to a
/// copy of a test database sees none but the copy's own.
pub fn leads_to_database(name: &str, value: &str) -> bool {
    name.starts_with("PG")
        || database_url_name(name)
        || name.ends_with("_DATABASE_URLS")
        || name == super::DB_RUN_FILE_ENV
        || has_postgres_url(value)
        || keyword_dsn(value)
}

/// Whether a value holds a PostgreSQL URL.
pub fn has_postgres_url(value: &str) -> bool {
    value.contains("postgres://") || value.contains("postgresql://")
}

/// Whether a value is a libpq keyword DSN.
pub fn keyword_dsn(value: &str) -> bool {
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
