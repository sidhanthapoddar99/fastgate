//! Projects a proved directory anchor without dropping any questions asked through it.

use super::{Walker, changes};
use crate::Refusal;
use crate::live::{Ending, Trail};
use fastgate_answer::Kind;
use fastgate_observe::{Question, QuestionLog};
use fastgate_tree::Ask;
use std::path::Path;

pub(crate) fn paths(log: &QuestionLog) -> impl Iterator<Item = &Path> {
    log.questions()
        .iter()
        .filter(|question| log.is_directory_anchor(question.order))
        .filter_map(|question| question.kernel.as_ref()?.path())
}

impl Walker<'_, '_> {
    pub(super) fn directory_anchor(
        &self,
        question: &Question,
        trail: &Trail,
    ) -> Result<Option<Ask>, Refusal> {
        if !self
            .log
            .is_some_and(|log| log.is_directory_anchor(question.order))
        {
            return Ok(None);
        }
        let path = trail.end.path();
        if matches!(trail.end, Ending::Found { stamp, .. } if stamp.kind() == Kind::Directory)
            && question
                .kernel
                .as_ref()
                .and_then(|kernel| kernel.path())
                .is_some_and(|name| changes::normal(name) == path)
        {
            Ok(Some(Ask::DIRECTORY_ANCHOR))
        } else {
            Err(Refusal::Unanswered {
                order: question.order,
                call: question.call,
                path: path.to_owned(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Certified, Roots, live::Live, walked::Collect};
    use fastgate_answer::Moment;
    use fastgate_observe::{Act, Base, Follow, Outcome};
    use fastgate_tree::{Label, Root};
    use std::{fs, path::PathBuf};

    #[test]
    fn directory_anchor_child_creation_requires_the_namespace() {
        let runtime = PathBuf::from(std::env::var_os("FG_TEST_RUNTIME").unwrap());
        fs::create_dir_all(&runtime).unwrap();
        let fixture = tempfile::tempdir_in(runtime).unwrap();
        let anchor = fixture.path().join("anchor");
        fs::create_dir(&anchor).unwrap();
        let roots = Roots::new(fixture.path()).unwrap();
        let mut collect = Collect::new(&roots);
        collect.directory_anchor(&anchor);
        let mut live = Live::new().unwrap();
        let mut walker = Walker {
            live: &mut live,
            collect: &mut collect,
            changes: Default::default(),
            certified: Certified::default(),
            go_cpu: Default::default(),
            cargo: false,
            generated: &[],
            private_scratch: None,
            payload: None,
            log: None,
        };
        walker
            .folder_of(&Question {
                order: 1,
                pid: 1,
                call: "mkdir",
                act: Act::Change,
                base: Base::Root,
                path: anchor.join("generated"),
                follow: Follow::NoFollow,
                flags: String::new(),
                outcome: Outcome::Ok,
                kernel: None,
            })
            .unwrap();
        let walked = collect
            .finish(&live, Certified::default(), Moment::now().unwrap())
            .unwrap();
        let label = Label::new(Root::Checkout, b"anchor").unwrap();
        let id = walked.shape().find(&label).unwrap();
        assert_eq!(walked.shape().ask(id), Ask::ENTER | Ask::EXISTS);
    }
}
