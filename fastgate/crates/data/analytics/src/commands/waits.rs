//! What held a run in the queue, in words.

use fastgate_base::wait_for::WaitFor;

/// What a run waited for, to say after a time: `18s for memory`. `kind` is the queue's own word.
/// `None`: the word says nothing to a person, or a newer queue made it.
pub fn for_what(kind: &str) -> Option<&'static str> {
    WaitFor::of(kind).map(WaitFor::text)
}
