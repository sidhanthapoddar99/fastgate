//! The published product version is independent of Cargo's package identities.

#[cfg(not(fastgate_embedded_version))]
const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../VERSION");

#[cfg(fastgate_embedded_version)]
pub fn read() -> Option<&'static str> {
    parse(include_str!("../../../../VERSION"))
}

#[cfg(not(fastgate_embedded_version))]
pub(crate) fn read() -> Option<&'static str> {
    static VERSION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| {
            let text = std::fs::read_to_string(FILE).ok()?;
            parse(&text).map(str::to_owned)
        })
        .as_deref()
}

pub(crate) fn shown() -> &'static str {
    read().unwrap_or("unknown")
}

fn parse(text: &str) -> Option<&str> {
    let version = text.strip_suffix('\n')?;
    let mut fields = version.split('.');
    let component = |field: &str| {
        !field.is_empty()
            && (field.len() == 1 || !field.starts_with('0'))
            && field.bytes().all(|byte| byte.is_ascii_digit())
    };
    (fields
        .by_ref()
        .take(3)
        .filter(|field| component(field))
        .count()
        == 3
        && fields.next().is_none())
    .then_some(version)
}
