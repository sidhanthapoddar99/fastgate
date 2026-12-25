//! The words in braces of an old database table, in the names that its service exports.

use crate::config::migrate::form::braces::renamed;

/// The address of one schema of a copy.
fn address(schema: &String) -> String {
    format!("{{DATABASE_URL}}?options=-c%20search_path%3D{schema}")
}

/// `text` with the old placeholders in the words of the service. `own` is the schema that a bare
/// `{url}` or `{schema}` means.
pub(super) fn service(text: &str, schemas: &[String], own: usize) -> String {
    renamed(text, |name| {
        let (word, number) = name.split_once(':').unwrap_or((name, ""));
        let schema = schemas.get(number.parse().unwrap_or(own));
        match word {
            "url" => schema.map(address),
            "schema" => schema.cloned(),
            "urls" => Some(schemas.iter().map(address).collect::<Vec<_>>().join(" ")),
            "base-url" => Some("{DATABASE_URL}".to_owned()),
            "root" => Some("{project}".to_owned()),
            "database" | "container" => Some("{DB_NAME}".to_owned()),
            "owner-pid" | "owner-birth" => Some("{DB_NAME}".to_owned()),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::service;

    #[test]
    fn an_old_placeholder_names_an_export() {
        let schemas = ["a".to_owned(), "b".to_owned()];
        let one = "{DATABASE_URL}?options=-c%20search_path%3D";
        assert_eq!(service("{url}", &schemas, 0), format!("{one}a"));
        assert_eq!(
            service("{url:1} {schema}", &schemas, 0),
            format!("{one}b a")
        );
        assert_eq!(service("{urls}", &schemas, 0), format!("{one}a {one}b"));
        assert_eq!(service("{base-url}{x}", &schemas, 0), "{DATABASE_URL}{{x}}");
    }
}
