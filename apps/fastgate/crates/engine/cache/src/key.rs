use sha2::{Digest, Sha256};

pub(crate) fn feed(sink: &mut Sha256, tag: &[u8], value: &[u8]) {
    for bytes in [tag, value] {
        sink.update((bytes.len() as u64).to_le_bytes());
        sink.update(bytes);
    }
}
