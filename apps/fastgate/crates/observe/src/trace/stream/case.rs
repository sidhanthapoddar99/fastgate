//! The placed helper carries the case's output pipes before it execs.

use super::super::fields;
use std::path::{Path, PathBuf};

pub(super) struct Bootstrap {
    helper: PathBuf,
    program: PathBuf,
    pid: Option<u32>,
}

impl Bootstrap {
    pub(super) fn new(helper: PathBuf, program: PathBuf) -> Self {
        Self {
            helper,
            program,
            pid: None,
        }
    }

    /// Returns true on the first event of the case itself.
    pub(super) fn observe(&mut self, line: &str) -> Option<bool> {
        let (pid, text) = line.split_once(' ')?;
        let pid = pid.parse().ok()?;
        let text = text.trim_start();
        if let Some(helper_pid) = self.pid {
            (pid == helper_pid).then_some(())?;
            return in_helper(text, &self.program);
        }
        // The controller launches this image with its own fixed helper arguments. Keep
        // strace's exec abbreviation so the trace cannot contain the case's environment.
        if Path::new(&exec_path(text)?) != self.helper {
            return None;
        }
        self.pid = Some(pid);
        Some(false)
    }
}

fn in_helper(text: &str, program: &Path) -> Option<bool> {
    let name = text.split_once('(')?.0;
    match name {
        "execve" => (Path::new(&exec_path(text)?) == program).then_some(true),
        "execveat" | "clone" | "clone3" | "fork" | "vfork" | "chdir" | "fchdir" => None,
        _ => Some(false),
    }
}

fn exec_path(text: &str) -> Option<String> {
    let (call, result) = text.strip_prefix("execve(")?.rsplit_once(" = ")?;
    if result.trim() != "0" {
        return None;
    }
    let args = fields::split(call.trim_end().strip_suffix(')')?)?;
    fields::quoted(args.first()?)
}

#[cfg(test)]
mod tests {
    use super::super::decode_case;
    use crate::Unkeyable;
    use std::path::{Path, PathBuf};

    const HELPER: &str = "1 execve(\"/fastgate\", [...], 0x123 /* 2 vars */) = 0\n";
    const PAYLOAD: &str = "1 execve(\"/repo/case\", [...], 0x123 /* 2 vars */) = 0\n";
    const NEXT_EXEC: &str = "1 execve(\"/repo/other\", [...], 0x123 /* 2 vars */) = 0\n";
    const EXIT: &str = "1 +++ exited with 0 +++\n";
    const PIPES: &str = concat!(
        "1 recvmsg(5<UNIX-STREAM:[2->1]>, {msg_name=NULL, msg_namelen=0, msg_iov=[...], ",
        "msg_iovlen=1, msg_control=[{cmsg_len=20, cmsg_level=SOL_SOCKET, cmsg_type=SCM_RIGHTS, ",
        "cmsg_data=[...]}], msg_controllen=24, msg_flags=0}, MSG_CMSG_CLOEXEC) = 1\n"
    );

    fn decode(parts: &[&str]) -> Result<crate::QuestionLog, Unkeyable> {
        decode_case(
            parts.concat().as_bytes(),
            Path::new("/repo"),
            PathBuf::from("/repo"),
            PathBuf::from("/fastgate"),
            PathBuf::from("/repo/case"),
        )
        .into_questions(Some(0))
    }

    #[test]
    fn only_the_trusted_setup_can_receive_case_output_pipes() {
        assert!(decode(&[HELPER, PIPES, PAYLOAD, EXIT]).is_ok());
        assert_eq!(
            decode(&[HELPER, PIPES, PAYLOAD, PIPES, EXIT]).unwrap_err(),
            Unkeyable::UnsupportedOperation("descriptor passing".into())
        );
        let foreign = "2 openat(AT_FDCWD, \"/unexpected\", O_RDONLY) = -1 ENOENT\n";
        assert_eq!(
            decode(&[HELPER, foreign, PAYLOAD, EXIT]).unwrap_err(),
            Unkeyable::IncompleteTrace
        );
    }

    #[test]
    fn case_payload_exec_survives_question_log_transport() {
        let log = decode(&[HELPER, PIPES, PAYLOAD, NEXT_EXEC, EXIT]).unwrap();
        let exec = log.recorded_payload_exec().expect("verified case exec");
        assert_eq!(exec.path, Path::new("/repo/case"));
        assert_eq!(log.questions().len(), 2);
        assert_eq!(log.questions()[1].path, Path::new("/repo/other"));
        let bytes = serde_json::to_vec(&log).unwrap();
        let decoded: crate::QuestionLog = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded.recorded_payload_exec(), Some(exec));
    }
}
