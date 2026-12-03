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
    explain: "fastgate runs git as a child process and reads its output. git was not found, or a git \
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
it. fastgate honours them when they name the checkout that holds the project, because a commit hook's \
own index holds what is being committed. This one names another checkout, or a place fastgate cannot \
tie to this one, so the changes would come from another tree, and a missed target is the one failure a \
gate must never have. Run fastgate from the checkout the variables name, or unset them.",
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

pub const AMBIGUOUS_TARGET: Code = Code {
    id: "FG3009",
    exit: ExitClass::Usage,
    title: "the `--git` name means more than one thing",
    explain: "`--git` takes a worktree, a branch or a commit. A worktree is gated with its files as they are \
now, and a branch or a commit with its committed tree only, so a guess between them could gate other code \
than the one meant. The name matches more than one of them: a worktree and a branch, a worktree and a tag \
or commit, two worktrees whose paths end the same way, a branch and a tag at different commits, or a short \
commit ID that several objects share. Write `worktree:<name>`, `branch:<name>` or `commit:<id>`, give a \
worktree by its path, or give more of the ID.",
    next: Some("git worktree list"),
};

pub const UNKNOWN_TARGET: Code = Code {
    id: "FG3010",
    exit: ExitClass::Usage,
    title: "the `--git` name names no worktree, branch or commit here",
    explain: "`--git` takes one of this repository's worktrees, by its path or by the last parts of its \
path as `git worktree list` shows it, a local branch, or a commit. The name matches none of them here, a \
prefix asked for a kind the name is not, or the worktree is still listed but its folder is gone. Check the \
spelling, list the worktrees, fetch the branch first, or remove a gone worktree with `git worktree prune`.",
    next: Some("git worktree list"),
};

pub const FOREIGN_WORKTREE: Code = Code {
    id: "FG3011",
    exit: ExitClass::Usage,
    title: "the `--git` path is not a worktree of this repository",
    explain: "A `--git` path must be the top folder of one of this repository's worktrees, as `git worktree \
list` shows them, because gating it must be the same as running fastgate from inside it. A Git work tree \
of another repository would gate another project, and a folder inside a worktree or outside Git is not a \
worktree's top. Run fastgate from inside that checkout, or name one of this repository's worktrees.",
    next: Some("git worktree list"),
};

pub const SHALLOW_HISTORY: Code = Code {
    id: "FG3012",
    exit: ExitClass::CouldNotRun,
    title: "the shallow clone stops before the merge base",
    explain: "Changed paths are counted from the merge base of the ref and HEAD, the newest commit both \
histories share. This clone is shallow: its history was cut at a depth, and the commits it holds for the \
ref and HEAD meet in none. Their merge base, if they have one, was never fetched, so the changes cannot be \
known, and a guess could leave a changed target out. Fetch more history and retry: `git fetch --unshallow` \
fetches all of it, and `git fetch --deepen=<n>` fetches n more commits behind each shallow end.",
    next: Some("git fetch --unshallow"),
};

pub const NEEDS_A_WORKTREE: Code = Code {
    id: "FG3013",
    exit: ExitClass::Usage,
    title: "the `--git` branch or commit has no files for this selection",
    explain: "`--git` with a branch or a commit is answered from stored passes alone: fastgate creates no \
checkout for it and reads none, so nothing runs. `--changed`, the gate's default, compares a working tree \
with HEAD, and `--no-cache` and `--delta-git` run every selected unit on real files, so each needs a \
worktree. Give `--all` or `--delta <base>` with the branch or commit, or name a worktree that has the code \
checked out.",
    next: Some("git worktree list"),
};

pub const NO_STORED_ANSWER: Code = Code {
    id: "FG3014",
    exit: ExitClass::CouldNotRun,
    title: "the `--git` branch or commit has no stored answer",
    explain: "A branch or a commit named by `--git` is answered from stored passes alone, and only when \
every selected unit has a pass under its key. This version keeps no pass that can be read without a \
checkout, so no unit has an answer and the gate could not run. Exit 1 is never given from the store \
alone, because no check ran. Gate a worktree that has the code checked out; its units then run there or \
reuse their passes.",
    next: Some("git worktree list"),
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
    &AMBIGUOUS_TARGET,
    &UNKNOWN_TARGET,
    &FOREIGN_WORKTREE,
    &SHALLOW_HISTORY,
    &NEEDS_A_WORKTREE,
    &NO_STORED_ANSWER,
];
