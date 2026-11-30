//! Codes for the git area: `FG3000` to `FG3999`. Add each new code to `ALL`.

use crate::{Code, ExitClass};

pub const NOT_A_REPO: Code = Code {
    id: "FG3001",
    exit: ExitClass::Usage,
    title: "the project is not inside a git work tree",
    explain: "Changed paths and tracked files come from git, so the project root must sit inside a git \
work tree. Run the command from a checkout, or leave out the flag that needs git, such as `--changed`.",
    next: Some("git rev-parse --show-toplevel"),
};

pub const UNKNOWN_REF: Code = Code {
    id: "FG3002",
    exit: ExitClass::Usage,
    title: "the ref names no commit",
    explain: "`--changed <ref>` compares HEAD with a branch, a tag or a commit. git could not resolve the \
name to a commit here. Check the spelling, or fetch the branch first.",
    next: Some("git branch --all"),
};

pub const NO_MERGE_BASE: Code = Code {
    id: "FG3003",
    exit: ExitClass::Usage,
    title: "the ref has no merge base with HEAD",
    explain: "Changed paths are counted from the merge base of the ref and HEAD, the newest commit both \
histories share. These two share none, such as two unrelated histories or a shallow clone that stops \
before the fork, so the changes cannot be known. Deepen a shallow clone with `git fetch --deepen`, or \
compare with a ref that shares history with HEAD.",
    next: Some("git log --oneline --graph --all"),
};

pub const GIT_FAILED: Code = Code {
    id: "FG3004",
    exit: ExitClass::CouldNotRun,
    title: "git could not run or failed",
    explain: "fast-gate runs git as a child process and reads its output. git was not found, or a git \
command exited with an error, so the changed paths are unknown and nothing is selected from them. The \
message names the command and git's own error.",
    next: Some("git --version"),
};

pub const PATH_NOT_UTF8: Code = Code {
    id: "FG3005",
    exit: ExitClass::CouldNotRun,
    title: "git reported a path that is not UTF-8",
    explain: "Selection rules are UTF-8 text, so a path with bytes that are not UTF-8 cannot be matched \
against them, and guessing its owner could skip a check. Rename the file to a UTF-8 name.",
    next: Some("git -c core.quotePath=true status --short"),
};

pub const FOREIGN_CHECKOUT: Code = Code {
    id: "FG3006",
    exit: ExitClass::CouldNotRun,
    title: "a git variable points at another checkout",
    explain: "A git hook sets `GIT_DIR`, `GIT_WORK_TREE` or `GIT_INDEX_FILE` for the repository that runs \
it. fast-gate honours them when they name the checkout that holds the project, because a commit hook's \
own index holds what is being committed. This one names another checkout, or a place fast-gate cannot \
tie to this one, so the changes would come from another tree, and a missed target is the one failure a \
gate must never have. Run fast-gate from the checkout the variables name, or unset them.",
    next: Some("printenv GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE"),
};

pub const HIDDEN_PATH: Code = Code {
    id: "FG3007",
    exit: ExitClass::CouldNotRun,
    title: "the git index can hide changes to a tracked path",
    explain: "A changed-only run needs every tracked change. Git's assume-unchanged and skip-worktree \
flags can hide a working-tree edit from the diff. Clear the reported flag before retrying.",
    next: Some("git ls-files -v"),
};

pub const UNMERGED_PATHS: Code = Code {
    id: "FG3008",
    exit: ExitClass::CouldNotRun,
    title: "the git index has unresolved conflicts",
    explain: "A changed-only run requires a resolved index. The listed paths still have unmerged \
entries. Stage their resolutions before retrying.",
    next: Some("git ls-files --unmerged"),
};

pub const ALL: &[&Code] = &[
    &NOT_A_REPO,
    &UNKNOWN_REF,
    &NO_MERGE_BASE,
    &GIT_FAILED,
    &PATH_NOT_UTF8,
    &FOREIGN_CHECKOUT,
    &HIDDEN_PATH,
    &UNMERGED_PATHS,
];
