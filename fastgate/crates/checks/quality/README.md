# fastgate-quality

`read(&repo, period)` returns the numbers for `fastgate analyze code` and the live view. The interval includes `since_ms` and ends just before `until_ms`. Sizes come from tracked files on disk today. Git supplies the commits and line counts, including removals from deleted files. A rename carries earlier changes to the current path. A move with no edits adds no change.

`Code::part_of` finds the nearest package. `Code::held` gives the share of code lines and changes in the first few places. Pairs use only commits that touch at most 30 code files. Both the common count and each file's count leave out larger commits.

`unread` names files the reader could not open or count. A readable file with a binary diff still has a size and change count, but its weeks are empty and `Place::grew` returns `None`. Overall growth includes only known line counts.

The workspace supplies the Git checkout and file rules. The base crate opens files beneath the project and lets the file scan run while Git walks history. Git failures use the shared diagnostics. The unit tests use small, isolated Git repositories.
