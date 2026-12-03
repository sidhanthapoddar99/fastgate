//! Converts a credited observation into the fields its tree question asks for.

use super::{Present, tree_kind};
use fastgate_answer::Kind;
use fastgate_tree::{Answer, Ask, Digest, Meta, Object};

pub(crate) fn present(present: &Present, ask: Ask, digest: Option<Digest>) -> Answer {
    let stamp = present.stamp();
    let mut object = Object::new(tree_kind(stamp.kind()));
    if ask.intersects(Ask::STAT | Ask::READ | Ask::EXEC) {
        object.meta = Some(Meta {
            mode: stamp.mode() as u16,
            uid: stamp.uid(),
            gid: stamp.gid(),
        });
        if stamp.kind() == Kind::File {
            object.content = digest;
        }
    }
    if ask.contains(Ask::EXEC) && stamp.kind() == Kind::File {
        object.exec = Some((stamp.mode() & 0o111) as u16);
    }
    object.link = present.link().map(<[u8]>::to_vec);
    object.listing = present.listing().cloned();
    object.access.clone_from(present.access());
    object.filesystem_kind = present.filesystem_kind();
    Answer::present(object)
}
