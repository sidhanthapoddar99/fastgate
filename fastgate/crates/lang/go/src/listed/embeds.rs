//! Where a file that no list names can still change what `go list` prints: the places that a
//! package's `//go:embed` patterns look in. Go matches each pattern below the package's own folder.

use super::package::Package;
use std::path::PathBuf;

impl Package {
    /// The file or folder that each embed pattern of the package begins in, those of its tests
    /// among them. None for a release that lies in its own module's folder, because a release never
    /// changes. A vendored package has no such folder, so its patterns count.
    pub(super) fn embeds(&self) -> Vec<PathBuf> {
        let released = |module: &super::package::Module| {
            let folder = module.folder();
            !folder.as_os_str().is_empty() && self.dir.starts_with(folder)
        };
        if self.standard || !self.own() && self.module.as_ref().is_some_and(released) {
            return Vec::new();
        }
        let patterns = [
            &self.embed_patterns,
            &self.test_embed_patterns,
            &self.x_test_embed_patterns,
        ];
        let patterns: Vec<_> = patterns.into_iter().flatten().collect();
        if patterns.is_empty() && self.has("EmbedFiles") {
            return vec![self.dir.clone()];
        }
        let begins = |pattern: &String| self.dir.join(plain_part(pattern));
        patterns.into_iter().map(begins).collect()
    }
}

/// The leading parts of `pattern` that name one place, up to the first that may match several.
fn plain_part(pattern: &str) -> PathBuf {
    let pattern = pattern.strip_prefix("all:").unwrap_or(pattern);
    let plain = |part: &&str| !part.contains(['*', '?', '[', '\\']);
    pattern.split('/').take_while(plain).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn embeds(module: &str, patterns: &str) -> Vec<PathBuf> {
        let printed = format!(r#"{{"Dir":"/w/a","Module":{module},{patterns}}}"#);
        let packages = Package::read(&printed).expect("a package");
        packages[0].embeds()
    }

    #[test]
    fn a_pattern_begins_in_the_place_its_plain_parts_name() {
        let own = r#"{"Main":true,"Dir":"/w"}"#;
        let patterns = r#""EmbedPatterns":["all:site","web/*.html","*.css"],"TestEmbedPatterns":["testdata/in?/x"],"XTestEmbedPatterns":["one.txt"]"#;
        let found =
            ["site", "web", "", "testdata", "one.txt"].map(|it| PathBuf::from("/w/a").join(it));
        assert_eq!(embeds(own, patterns), found);
        assert_eq!(
            embeds(own, r#""EmbedFiles":["x"]"#),
            [PathBuf::from("/w/a")]
        );
        assert!(embeds(own, r#""GoFiles":["a.go"]"#).is_empty());
    }

    #[test]
    fn a_release_counts_only_where_it_is_vendored() {
        let patterns = r#""EmbedPatterns":["data"]"#;
        let released = r#"{"Path":"m","Version":"v1.0.0","Dir":"/w/a"}"#;
        assert!(embeds(released, patterns).is_empty());
        let vendored = r#"{"Path":"m","Version":"v1.0.0"}"#;
        assert_eq!(embeds(vendored, patterns), [PathBuf::from("/w/a/data")]);
    }
}
