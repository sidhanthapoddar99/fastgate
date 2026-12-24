//! How many threads this process may keep busy.

use std::io;
use std::num::NonZero;
use std::sync::OnceLock;

/// The threads this process may run on, by its CPU affinity and the CPU limits of its cgroups.
///
/// The system is asked once, and this process keeps the answer. On Linux one question reads
/// `cpu.max` in each cgroup from this process up to the root, and every folder on the way takes a
/// lock that all cgroups of the machine share. A limit that changes meanwhile therefore counts from
/// the next command on. The kernel holds this one to the new limit all the same. A question that
/// failed is asked again.
pub fn own() -> io::Result<NonZero<usize>> {
    static OWN: OnceLock<NonZero<usize>> = OnceLock::new();
    #[expect(clippy::disallowed_methods, reason = "the one place that asks")]
    kept(&OWN, std::thread::available_parallelism)
}

/// As [`own`], and one thread when the system does not say.
pub fn own_or_one() -> usize {
    own().map_or(1, NonZero::get)
}

fn kept(
    known: &OnceLock<NonZero<usize>>,
    ask: impl FnOnce() -> io::Result<NonZero<usize>>,
) -> io::Result<NonZero<usize>> {
    if let Some(known) = known.get() {
        return Ok(*known);
    }
    let asked = ask()?;
    Ok(*known.get_or_init(|| asked))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_answer_stays_and_a_failed_question_is_asked_again() {
        let known = OnceLock::new();
        let three = NonZero::new(3).expect("not zero");
        assert!(kept(&known, || Err(io::ErrorKind::NotFound.into())).is_err());
        assert_eq!(kept(&known, || Ok(three)).expect("answered"), three);
        let again = kept(&known, || panic!("the system was asked a second time"));
        assert_eq!(again.expect("known"), three);
    }
}
