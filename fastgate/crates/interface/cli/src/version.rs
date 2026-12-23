//! The published product version is independent of Cargo's package identities.

#[cfg(not(fastgate_embedded_version))]
const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../VERSION");

#[cfg(fastgate_embedded_version)]
pub(crate) fn read() -> Option<&'static str> {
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

/// Tells the crates below this one which version this process is, so a run in the queue can say it.
pub(crate) fn register() {
    if let Some(version) = read() {
        fastgate_base::version::set_running(version);
    }
}

pub(crate) fn shown() -> &'static str {
    read().unwrap_or("unknown")
}

fn parse(text: &str) -> Option<&str> {
    let version = text.strip_suffix('\n')?;
    fastgate_base::version::parse_semver(version).map(|_| version)
}

/// Whether this binary is a release, which embeds its version.
pub(crate) const EMBEDDED: bool = cfg!(fastgate_embedded_version);

/// The same in words.
pub(crate) const BUILD: &str = if EMBEDDED {
    "release build"
} else {
    "development build"
};
