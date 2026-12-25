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
    explain: "Git's assume-unchanged and skip-worktree flags, which a sparse checkout sets outside its \
cone, can hide a working-tree edit from the diff. A changed-only run then cannot narrow by Git's list, \
so it warns and selects every automatic target, and each one still answers from its stored pass when \
its files are unchanged. Clear the reported flag to narrow changed-only runs again.",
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
    title: "the `--git` or `--worktree` name means more than one thing",
    explain: "`--git` takes a worktree, a branch or a commit. A worktree is gated with its files as they are \
now, and a branch or a commit with its committed tree only, so a guess between them could gate other code \
than the one meant. The name matches more than one of them: a worktree and a branch, a worktree and a tag \
or commit, two worktrees whose paths end the same way, a branch and a tag at different commits, or a short \
commit ID that several objects share. Write `worktree:<name>`, `branch:<name>` or `commit:<id>`, give a \
worktree by its path, or give more of the ID.\n\n`--worktree` takes a branch that a worktree has checked out, \
or the last parts of a worktree's path. When it fits two worktrees, name one by its folder with `--dir`.",
    next: Some("git worktree list"),
};

pub const UNKNOWN_TARGET: Code = Code {
    id: "FG3010",
    exit: ExitClass::Usage,
    title: "the `--git` or `--worktree` name names nothing in this repository",
    explain: "`--git` takes one of this repository's worktrees, by its path or by the last parts of its \
path as `git worktree list` shows it, a local branch, or a commit. The name matches none of them here, a \
prefix asked for a kind the name is not, or the worktree is still listed but its folder is gone. Check the \
spelling, list the worktrees, fetch the branch first, or remove a gone worktree with `git worktree prune`.\n\n\
`--worktree` takes only a worktree: the branch it has checked out, or the last parts of its path. With \
`--dir` it looks in that folder's repository.",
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
    title: "the `--git` branch or commit has no checked-out files",
    explain: "A gate needs files in a worktree. Name an existing worktree with `--git` \
or run the gate from inside it. The default `--changed` selection compares that worktree with HEAD.",
    next: Some("git worktree list"),
};

pub const MERGE_CONFLICT: Code = Code {
    id: "FG3020",
    exit: ExitClass::Failed,
    title: "the branch conflicts with the branch it would land on",
    explain: "`fastgate merge` finds the merged tree with `git merge-tree`, which touches no checkout. \
The branch and the receiving branch changed the same lines, or one removed a file the other changed, so \
there is no merged tree to gate. Nothing was written. Merge the receiving branch into the branch in its \
own checkout, settle the conflicting paths the message lists, commit, and run `fastgate merge` again.",
    next: Some("git status"),
};

pub const MERGE_CHECKOUT_DIRTY: Code = Code {
    id: "FG3021",
    exit: ExitClass::Failed,
    title: "a checkout the merge writes to has uncommitted files",
    explain: "`fastgate merge` moves the branch's checkout to the merged commit and gates that commit \
alone, so the branch's checkout must hold no uncommitted or untracked file. It also fast-forwards a \
checkout that holds the receiving branch, which must hold no uncommitted change, because the branch would \
then move under it. The message lists the files. Commit them, move them out, or remove them, then run \
`fastgate merge` again.",
    next: Some("git status"),
};

pub const MERGE_NO_CHECKOUT: Code = Code {
    id: "FG3022",
    exit: ExitClass::Usage,
    title: "no worktree holds the branch to land",
    explain: "`fastgate merge` builds and gates the merged tree in the checkout that already holds the \
branch, because its builds are warm there, and a new checkout would build from nothing for minutes. No \
worktree of this repository has the branch checked out. Check it out in a worktree, such as with \
`git worktree add <folder> <branch>`, and run `fastgate merge` again.",
    next: Some("git worktree list"),
};

pub const MERGE_TARGET_MOVED: Code = Code {
    id: "FG3023",
    exit: ExitClass::Failed,
    title: "the receiving branch moved while the merge ran",
    explain: "`fastgate merge` lands only the commit its gate passed, and moves the receiving branch only \
while it still points where it did when the merge began, so no commit on it is ever lost. Another commit \
reached the receiving branch in the meantime, so the gated tree is not the tree that would land. The \
receiving branch kept that commit. Run `fastgate merge` again: it merges the new tip, and the gate \
reuses every pass the other commit did not touch.",
    next: Some("fastgate merge --help"),
};

pub const MERGE_OLD_GIT: Code = Code {
    id: "FG3024",
    exit: ExitClass::CouldNotRun,
    title: "git is too old for `fastgate merge`",
    explain: "`fastgate merge` finds the merged tree and its conflicts with `git merge-tree --write-tree`, \
which touches no checkout and came in git 2.38. The installed git is older, so the merge cannot run. \
Install git 2.38 or newer.",
    next: Some("git --version"),
};

pub const MERGE_NO_TARGET: Code = Code {
    id: "FG3025",
    exit: ExitClass::Usage,
    title: "the branch to land on is not known",
    explain: "`fastgate merge` lands on the branch `--into` names, else `merge.into` in \
`.fastgate/fastgate.yaml`, else the branch `origin/HEAD` names. None of these is set, or the named \
branch is not a local branch, or it is the branch being landed. A guess could land on the wrong \
branch, so the merge stops. Name the branch with `--into <branch>`, or write `merge: { into: \
<branch> }` in `.fastgate/fastgate.yaml`.",
    next: Some("fastgate merge --help"),
};

pub const MERGE_GATE_RED: Code = Code {
    id: "FG3026",
    exit: ExitClass::Failed,
    title: "the gate of the merged tree did not pass",
    explain: "`fastgate merge` lands a branch only after `fastgate gate --all` passes on the exact commit \
that would land. It failed or could not run, so the receiving branch did not move. The branch keeps the \
merge commit and any version commit, as its checkout shows. Fix the branch there, commit, and run \
`fastgate merge` again: the merge is already in, and every target that passed is reused.",
    next: Some("fastgate last --failed"),
};

pub const MERGE_GATE_UNRUN: Code = Code {
    id: "FG3028",
    exit: ExitClass::CouldNotRun,
    title: "the gate of the merged tree could not run in full",
    explain: "`fastgate merge` lands a branch only after `fastgate gate --all` passes on the exact commit \
that would land. A check of that gate could not run, so nothing is known about it and the receiving \
branch did not move. The gate's own output above names what it needs. Give it that, then run \
`fastgate merge` again: every target that passed is reused.",
    next: Some("fastgate last"),
};

pub const MERGE_COMMAND_FAILED: Code = Code {
    id: "FG3027",
    exit: ExitClass::Failed,
    title: "the project's version or after-merge command failed",
    explain: "`merge.version` runs in the merged checkout before the gate, and `merge.after` runs \
in the receiving branch's checkout once the branch has landed. The message names which one failed \
and its exit. A failed version command lands nothing, and the checkout keeps what it wrote. A \
failed after-merge command leaves the landing in place, because it is done; run that command by \
hand.",
    next: Some("fastgate config show"),
};

pub const MERGE_CHECKOUT_PENDING: Code = Code {
    id: "FG3029",
    exit: ExitClass::Failed,
    title: "the branch moved, but a checkout's files did not follow",
    explain: "`fastgate merge` moves a branch first, by one ref transaction, and only then moves the files \
of the checkout that holds it, from the old commit to the new. The branch moved, and is never moved back, \
but the files could not follow: the message says why. Until they do, that checkout shows the reverse of \
the move as staged, so commit nothing there. The message gives the one command that finishes the move \
only when, as it is written, the checkout still holds the branch at the new commit, its index and tracked \
files are exactly the old commit, and no untracked or ignored file stands where the move writes. \
Otherwise look at `git status` there and put the files right by hand.",
    next: Some("git status"),
};

pub const MERGE_UNKNOWN: Code = Code {
    id: "FG3030",
    exit: ExitClass::CouldNotRun,
    title: "it is not known whether the branch moved",
    explain: "`fastgate merge` moves a branch by one ref transaction. Git ended without an answer, and the \
branch then held neither the old commit nor the new, or could not be read, so the merge cannot tell \
whether its own move happened. Nothing more was written. Look at the branch's log before you run the \
merge again, so no version is raised twice.",
    next: Some("git reflog"),
};

pub const MERGE_REPLACED_HISTORY: Code = Code {
    id: "FG3031",
    exit: ExitClass::Usage,
    title: "the repository reads its history through replacements",
    explain: "`fastgate merge` checks that the commit it lands contains the receiving branch and the \
branch it lands. Replacement refs (`git replace`) and a graft file make git show other parents or other \
files than the commits hold, so that check would not hold for the commit the branch gets. Remove the \
replacements, or land by hand.",
    next: Some("git replace --list"),
};

pub const MERGE_NO_LOCK_PASSING: Code = Code {
    id: "FG3032",
    exit: ExitClass::CouldNotRun,
    title: "`fastgate merge` cannot land on this system yet",
    explain: "`fastgate merge` keeps its merge lease and the checkout's lock held by every git writer and the \
version command until they end, also when fastgate itself dies first, so a second merge never writes beside \
them. On Windows a lock cannot pass to another process, so a landing refuses before it writes anything. \
`fastgate merge <branch> --dry-run` works there. Land from Linux or macOS, or with git.",
    next: Some("fastgate merge --help"),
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
    &MERGE_CONFLICT,
    &MERGE_CHECKOUT_DIRTY,
    &MERGE_NO_CHECKOUT,
    &MERGE_TARGET_MOVED,
    &MERGE_OLD_GIT,
    &MERGE_NO_TARGET,
    &MERGE_GATE_RED,
    &MERGE_GATE_UNRUN,
    &MERGE_COMMAND_FAILED,
    &MERGE_CHECKOUT_PENDING,
    &MERGE_UNKNOWN,
    &MERGE_REPLACED_HISTORY,
    &MERGE_NO_LOCK_PASSING,
];
