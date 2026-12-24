//! Names: a server's identity, its container, templates and copies.
//!
//! Every name the broker makes starts with `fg`, so garbage collection never touches a database or a
//! container it did not make, and carries enough to find its owner: a copy holds its run's prefix.

use sha2::{Digest, Sha256};

/// The identity format. A change to what the identity hashes raises it, so an old server is never
/// taken for a new one.
const IDENTITY_FORMAT: &str = "fast-gate-db identity 3";

/// Hex digits of an identity: short enough for a 107-byte socket path under the home, and 48 bits,
/// so two settings sets on one machine do not meet.
const IDENTITY_LEN: usize = 12;

/// A server's identity: the image it runs, every setting that changes what a query does, and its
/// container layout (shards and caps).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Identity(String);

impl Identity {
    /// From the image's content ID (`sha256:…`, not a tag, which can move), the initdb arguments and
    /// the server settings in the order they are passed, because a later `-c` wins, and the layout.
    pub fn new(
        image_id: &str,
        initdb_args: &[String],
        settings: &[String],
        layout: &[String],
    ) -> Self {
        let mut h = Sha256::new();
        h.update(IDENTITY_FORMAT);
        h.update([0]);
        h.update(image_id);
        for part in initdb_args {
            h.update([1]);
            h.update(part);
        }
        for part in settings {
            h.update([2]);
            h.update(part);
        }
        for part in layout {
            h.update([3]);
            h.update(part);
        }
        Self(fastgate_base::hex::encode(h.finalize())[..IDENTITY_LEN].to_owned())
    }

    /// An identity read back from a name, checked for its form.
    pub fn parse(text: &str) -> Option<Self> {
        (text.len() == IDENTITY_LEN && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The start of every container name the broker makes.
pub const CONTAINER_PREFIX: &str = "fastgate-pg-";

/// The database on every server that holds the broker's own records: runs and template builds.
pub const MANAGEMENT_DB: &str = "fastgate";

/// The start of every template name.
pub const TEMPLATE_PREFIX: &str = "fgt_";

/// The start of a template while it is built.
pub const BUILD_PREFIX: &str = "fgb_";

/// The start of every copy name.
pub const COPY_PREFIX: &str = "fgc_";

/// A run's prefix: every copy the run makes is named `fgc_<run>_<random>`. The run part is 16 hex
/// digits, random, so two runs never share one.
pub fn run_prefix(run: &str) -> String {
    format!("{COPY_PREFIX}{run}_")
}

/// A copy's name: its run's prefix and 32 random hex digits, 128 bits, so no two cases draw one
/// name by chance.
pub fn copy_name(run: &str, suffix: &str) -> String {
    format!("{}{suffix}", run_prefix(run))
}

/// The run a copy's name belongs to, or `None` for a name the broker did not make.
pub fn run_of_copy(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(COPY_PREFIX)?;
    let (run, suffix) = rest.split_once('_')?;
    (is_hex(run, RUN_LEN) && is_hex(suffix, SUFFIX_LEN)).then_some(run)
}

/// Hex digits of a run ID and of a copy's suffix.
pub const RUN_LEN: usize = 16;
pub const SUFFIX_LEN: usize = 32;

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `text` is a run ID.
pub fn is_run(text: &str) -> bool {
    is_hex(text, RUN_LEN)
}

/// A template's name from its key; see the template module for what the key hashes.
pub fn template_name(key: &str) -> String {
    format!("{TEMPLATE_PREFIX}{key}")
}

/// The part of a `CREATE DATABASE` that copies `template`: its files as they are, which PostgreSQL 15
/// and later can. Their default passes each page through the server's log. That takes up to three
/// times the processor time, more the larger the template is, and the log fills the server's folder.
pub(crate) fn copy_of(template: &str) -> String {
    let template = crate::wire::ident(template);
    format!("TEMPLATE {template} STRATEGY FILE_COPY")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_changes_with_image_args_settings_their_order_and_the_layout() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let id = |image: &str, args: &[&str], settings: &[&str], layout: &[&str]| {
            Identity::new(image, &s(args), &s(settings), &s(layout))
        };
        let layout = ["shards=1", "memory=3g", "tmpfs=2g"];
        let base = id(
            "sha256:aa",
            &["--no-data-checksums"],
            &["a=1", "b=2"],
            &layout,
        );
        assert_eq!(base.as_str().len(), IDENTITY_LEN);
        assert_eq!(
            base,
            id(
                "sha256:aa",
                &["--no-data-checksums"],
                &["a=1", "b=2"],
                &layout
            )
        );
        for other in [
            id(
                "sha256:ab",
                &["--no-data-checksums"],
                &["a=1", "b=2"],
                &layout,
            ),
            id("sha256:aa", &[], &["a=1", "b=2"], &layout),
            id(
                "sha256:aa",
                &["--no-data-checksums"],
                &["b=2", "a=1"],
                &layout,
            ),
            id(
                "sha256:aa",
                &[],
                &["--no-data-checksums", "a=1", "b=2"],
                &layout,
            ),
            id(
                "sha256:aa",
                &["--no-data-checksums"],
                &["a=1", "b=2"],
                &["shards=2", "memory=3g", "tmpfs=2g"],
            ),
            id(
                "sha256:aa",
                &["--no-data-checksums"],
                &["a=1", "b=2"],
                &["shards=1", "memory=4g", "tmpfs=2g"],
            ),
            id(
                "sha256:aa",
                &["--no-data-checksums"],
                &["a=1", "b=2"],
                &["shards=1", "memory=3g", "tmpfs=1g"],
            ),
        ] {
            assert_ne!(base, other);
        }
        assert_eq!(Identity::parse(base.as_str()), Some(base.clone()));
        assert_eq!(Identity::parse("XYZ"), None);
    }

    #[test]
    fn a_copy_name_names_its_run_and_nothing_else_matches() {
        let run = "0123456789abcdef";
        let suffix = "deadbeef".repeat(4);
        let name = copy_name(run, &suffix);
        assert_eq!(name, format!("fgc_0123456789abcdef_{suffix}"));
        assert!(name.len() <= 63, "PostgreSQL keeps 63 bytes of a name");
        assert_eq!(run_of_copy(&name), Some(run));
        for other in [
            "fgc_0123456789abcdef".to_owned(),
            "fgc_0123456789abcdef_deadbeef".to_owned(),
            format!("fgc_0123456789abcdef_{}", &suffix[1..]),
            format!("fgc_0123456789ABCDEF_{suffix}"),
            "harbor_test".to_owned(),
            format!("fgt_0123456789abcdef_{suffix}"),
            format!("fgc_0123456789abcdef_{suffix}_x"),
        ] {
            assert_eq!(run_of_copy(&other), None, "{other}");
        }
    }
}
