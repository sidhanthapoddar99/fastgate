//! What the servers of an image said of themselves, kept beside the server folders. The image's
//! name does not tell what is in it, and a run that reuses its passes starts no server to ask.

use fastgate_base::fs::atomic;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn file(db_dir: &Path, image: &str) -> PathBuf {
    let name = fastgate_base::hex::encode(Sha256::digest(image));
    db_dir.join("images").join(name)
}

/// Keeps what a server of `image` answered to `SELECT version()`. It is only advice, so a disk that
/// refuses it stops no server.
pub fn keep_version(db_dir: &Path, image: &str, version: &str) {
    if std::fs::create_dir_all(db_dir.join("images")).is_ok() {
        let _ = atomic::write_unflushed(&file(db_dir, image), version.as_bytes());
    }
}

/// What the newest server of `image` in this home said of itself, such as `PostgreSQL 18.7 on
/// x86_64-pc-linux-musl, compiled by gcc ...`. `None` when none has started yet.
pub fn version(db_dir: &Path, image: &str) -> Option<String> {
    std::fs::read_to_string(file(db_dir, image)).ok()
}
