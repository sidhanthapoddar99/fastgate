//! The errors a lookup ends with, by the name strace prints for each, so a logged outcome compares
//! with a walked one.

use rustix::io::Errno;

/// Every error the walk's own lookups can reproduce. Any other error is not the tree's to decide.
const LOOKUP: [(&str, Errno); 5] = [
    ("ENOENT", Errno::NOENT),
    ("ENOTDIR", Errno::NOTDIR),
    ("EACCES", Errno::ACCESS),
    ("ELOOP", Errno::LOOP),
    ("ENAMETOOLONG", Errno::NAMETOOLONG),
];

/// The name strace gives a lookup error, or `None` for an error no lookup of the tree decides.
pub(crate) fn name(errno: Errno) -> Option<&'static str> {
    LOOKUP
        .iter()
        .find(|(_, known)| *known == errno)
        .map(|(name, _)| *name)
}

/// Whether a logged error name is one a lookup gives.
pub(crate) fn is_lookup(name: &str) -> bool {
    LOOKUP.iter().any(|(known, _)| *known == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_lookup_error_has_one_name() {
        for (name_of, errno) in LOOKUP {
            assert_eq!(name(errno), Some(name_of));
            assert!(is_lookup(name_of));
        }
        assert_eq!(name(Errno::IO), None);
        assert!(!is_lookup("EEXIST"));
    }
}
