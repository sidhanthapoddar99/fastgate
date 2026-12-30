# fastgate-merge

`merge(&request, &mut driver)` lands one branch for `fastgate merge`, or stops with the receiving branch where it was. The caller's `Driver` gates the merged commit, because this crate runs no check itself.

The merged tree comes from `git merge-tree`, which touches no checkout, so a conflict leaves nothing behind. `Stage` is the order of the steps: no step can be skipped or run twice. The receiving branch moves only after a green gate, by one compare and swap. That step is the landing, and it is never undone.

`Lease` lets one landing run at a time in a repository. It is a file lock that all worktrees of the repository share.

The workspace crate runs Git, the store supplies the home, and failures use the shared diagnostics. Unit tests sit beside the code and whole landings in `tests/landing/` (`cargo test -p fastgate-merge`). They use small Git repositories of their own.
