//! The names fastgate never opens, because they hold credentials.

use std::path::Path;

/// Whether any component of `path` names a credential file: `.cswap`, `.env`, or `.env.` followed
/// by anything except `template`. `.env.template` holds only the settings' names, so it may be
/// read. The rule reads the spelling alone, so a path is forbidden whether or not it exists, and a
/// caller checks both the spelled path and the path it resolves to.
pub fn forbidden(path: &Path) -> bool {
    path.components().any(|c| {
        let name = c.as_os_str().as_encoded_bytes();
        name == b".cswap"
            || name == b".env"
            || (name.starts_with(b".env.") && name != b".env.template")
    })
}

#[cfg(test)]
mod tests {
    use super::forbidden;
    use std::path::Path;

    #[test]
    fn credential_names_are_refused_at_any_depth() {
        for path in [
            ".env",
            ".env.local",
            ".env.production",
            ".cswap",
            "app/.env",
            "/home/someone/project/.env.local",
            "/home/someone/.cswap/accounts/one/config",
            "relative/.cswap",
        ] {
            assert!(forbidden(Path::new(path)), "{path} must be refused");
        }
    }

    #[test]
    fn the_template_and_lookalike_names_are_allowed() {
        for path in [
            ".env.template",
            "app/.env.template",
            "/srv/.env.template/inside",
            ".envrc",
            "env",
            ".environment",
            "notes.env",
            "cswap",
            "/home/someone/project/src/main.rs",
            "",
        ] {
            assert!(!forbidden(Path::new(path)), "{path} must be allowed");
        }
    }
}
