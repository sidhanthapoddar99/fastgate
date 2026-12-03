//! A launcher-assigned report is evidence of the verdict, not an input to its producer.

use super::{Act, Kernel, Question, QuestionLog, plain, target};
use std::path::Path;

impl QuestionLog {
    /// The caller proved `path` was absent in its private directory before launch, and read
    /// the single-link regular report from the same directory after retirement.
    pub(crate) fn omit_report(&mut self, path: &Path) -> bool {
        if !path.is_absolute() || !plain(path) {
            return false;
        }
        let observed = self
            .questions
            .iter()
            .chain(&self.outputs)
            .chain(&self.projected_openings);
        let mut found = false;
        for question in observed {
            let spelled = target(question);
            if spelled.as_path() != path && kernel_path(question) != Some(path) {
                continue;
            }
            if spelled.as_path() != path || !report_open(question, path) {
                return false;
            }
            found = true;
        }
        if found {
            self.questions
                .retain(|question| !report_open(question, path));
            self.outputs.retain(|question| !report_open(question, path));
        }
        found
    }
}

fn kernel_path(question: &Question) -> Option<&Path> {
    match &question.kernel {
        Some(Kernel::Path(path) | Kernel::Deleted(path)) => Some(path),
        Some(Kernel::Object(_) | Kernel::FileSystem { .. }) | None => None,
    }
}

fn report_open(question: &Question, path: &Path) -> bool {
    matches!(&question.kernel, Some(Kernel::Path(actual)) if actual == path)
        && question.act == Act::Open
        && question.outcome.is_ok()
        && ["O_WRONLY", "O_CREAT", "O_TRUNC"]
            .into_iter()
            .all(|flag| question.flag(flag))
        && !question.flag("O_PATH")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Base, Follow, Outcome};

    const REPORT: &str = "/scratch/one/junit.xml";

    fn open(spelled: &str, actual: &str, flags: &str) -> Question {
        Question {
            order: 0,
            pid: 1,
            call: "openat",
            act: Act::Open,
            base: Base::Root,
            path: spelled.into(),
            follow: Follow::Follow,
            flags: flags.into(),
            outcome: Outcome::Ok,
            kernel: Some(Kernel::Path(actual.into())),
        }
    }

    fn record(questions: Vec<Question>) -> QuestionLog {
        QuestionLog::from_parts(
            "/project".into(),
            "/project".into(),
            questions,
            Vec::new(),
            0,
        )
    }

    #[test]
    fn a_report_write_keeps_other_inputs_and_a_read_or_alias_refuses_omission() {
        const WRITE: &str = "O_WRONLY|O_CREAT|O_TRUNC";
        let input = open("/project/test.xml", "/project/test.xml", "O_RDONLY");
        let output = open(REPORT, REPORT, WRITE);
        let mut exact = record(vec![input.clone(), output.clone()]);
        assert!(exact.omit_report(Path::new(REPORT)));
        assert_eq!(exact.questions(), &[input]);

        for unusual in [
            open(REPORT, REPORT, "O_RDONLY"),
            open(REPORT, "/private/other", WRITE),
            open("/scratch/alias.xml", REPORT, WRITE),
        ] {
            let mut mixed = record(vec![output.clone(), unusual]);
            assert!(!mixed.omit_report(Path::new(REPORT)));
            assert_eq!(mixed.questions().len(), 2);
        }
    }
}
