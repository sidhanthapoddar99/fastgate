//! The shared pass store on disk, one per project at `cache/<project>/tree/` in fastgate's home.
//!
//! A pointer names the live generation. Inside it, each writer publishes its own immutable
//! segments, a pass is looked up by its strong key K, `refused/<K>` refuses a key and always wins
//! over a pass, `quarantine/<W>` stops a recipe that cannot be narrowed, and pending begin and end
//! marks bound every attempt. Each checkout keeps its own seal. A reset starts a new generation, so
//! a paused writer from the old one publishes where nobody reads. Every write is a new file
//! renamed into place, so readers and writers never wait for each other.

// Each dependency the crate declares but no code calls yet is held here, so Cargo's
// unused-dependency lint stays quiet. Remove a line once code uses the crate.
use fastgate_diag as _;
use fastgate_home as _;
use fastgate_segment as _;
use fastgate_tree as _;
use rustix as _;
use sha2 as _;
use tempfile as _;

#[cfg(test)]
mod tests {
    use fastgate_home::{Area, CacheShare, Home, Located, ProjectId, Source};
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    /// A published file is named by its time, zero-padded so names sort by it, then the SHA-256 of
    /// its bytes in hex, so files with different bytes never share a name.
    fn published_name(when: u64, bytes: &[u8]) -> String {
        let mut name = format!("{when:020}-");
        for byte in Sha256::digest(bytes) {
            write!(name, "{byte:02x}").expect("writing to a string");
        }
        name
    }

    #[test]
    fn a_published_name_is_its_time_then_the_sha256_of_its_bytes() {
        let name = published_name(7, b"abc");
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(name, format!("00000000000000000007-{abc}"));
        assert!(name.len() <= 255, "fits in one file name: {}", name.len());
        assert_ne!(published_name(7, b"abd"), name);
        assert!(published_name(7, b"abc") < published_name(10, b"abc"));
    }

    /// The store's folder comes from the home, and a fault there is the home's error, which this
    /// crate passes on as its own.
    fn store_dir(home: &Home, project: &ProjectId) -> fastgate_diag::Result<PathBuf> {
        let (dir, _) = home.cache_dir(CacheShare::Tree, project)?;
        Ok(dir)
    }

    fn home(place: &Path) -> Home {
        Home::open(&Located {
            path: place.join("home"),
            source: Source::Variable,
        })
        .expect("home")
    }

    #[test]
    fn the_store_is_the_projects_tree_share_and_a_link_there_is_refused() {
        let place = tempfile::tempdir().expect("place");
        let home = home(place.path());
        let project = ProjectId::explicit("demo").expect("project");
        let project_cache = Area::Cache.path(home.root()).join(project.folder_name());
        let dir = store_dir(&home, &project).expect("store folder");
        assert_eq!(dir, project_cache.join(CacheShare::Tree.name()));
        assert!(dir.is_dir());

        std::fs::remove_dir(&dir).expect("empty store folder");
        std::os::unix::fs::symlink(place.path(), &dir).expect("link");
        let refused = store_dir(&home, &project).expect_err("a link is never followed");
        assert!(refused.cause.contains("link"), "{refused}");
    }
}
