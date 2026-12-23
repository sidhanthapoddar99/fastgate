//! One answer for all the targets of a moment that ask the same.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// The questions that were asked, each with its answer.
pub(super) struct Once<Q, A>(Mutex<Vec<Asked<Q, A>>>);

type Asked<Q, A> = (Arc<Q>, Arc<OnceLock<A>>);

impl<Q, A> Default for Once<Q, A> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<Q, A: Clone> Once<Q, A> {
    /// The answer to a question that is the `same` as `question`, or what `find` finds. Who asks
    /// while another one looks for the answer waits for it.
    pub(super) fn get(
        &self,
        question: Q,
        same: impl Fn(&Q, &Q) -> bool,
        find: impl FnOnce(&Q) -> A,
    ) -> A {
        let (question, answer) = {
            let mut asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let known = asked.iter().find(|(known, _)| same(known, &question));
            known.cloned().unwrap_or_else(|| {
                asked.push((Arc::new(question), Arc::default()));
                asked[asked.len() - 1].clone()
            })
        };
        answer.get_or_init(|| find(&question)).clone()
    }
}
