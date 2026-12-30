# fastgate-secrets

Checks the lines and commit messages a change adds for leaked keys. Betterleaks reads a patch
through a pipe with validation and analysis off. The report keeps the place and the rule, and a
fingerprint when the tool supplies one. It never keeps the matched text or the lines around it.

When a match looks like a placeholder, a certificate or part of a checksum, fastgate counts
it as less certain and still names its place. It uses only the nearby changes Betterleaks
supplies to check for another entry that holds a key.

## Public API

| Item | What it gives |
|---|---|
| `check(root, rules, base)` | One `Report` for both the files on disk and the branch's commits. A failed or incomplete check gives an `Unknown` with a reason and a way out. |
| `Base` | A named ref or the project's landing branch. Without a landing branch the report covers uncommitted changes and says the history is unknown. |
| `Place` | The files, a commit or a commit message. `location` and `words` give each view the same label and next action. |
| `kept` | The last summary for each checkout, for the status view. |

The Git reader asks for names first. Credential paths are excluded from both the patch and the
line counts. A changed credential file makes the result unknown unless the project excluded it.
The report also lists binary files and new files over 10 MB that were left out.

fastgate compares the added bytes per name with the total Betterleaks read. If the count
falls short, a fresh sample under each name must explain the gap exactly or the result is
unknown. A second look under plain names recovers findings at their original locations.
If that count still falls short, `left_out` lists every name in the second look. A matching
count shows that the bytes reached the tool's rules. Individual rules can still skip names.

The current files include the result of a merge. Historical patches cover non-merge commits
only, also those of a merged branch that left nothing behind. Messages cover all commits on the branch, including merges, empty commits and changes
outside the project folder.

## Depends on

- `fastgate-workspace` for the project's settings and Git checkout.
- `fastgate-diag` for the result of Git queries.
- `fastgate-base` for bounded launches, pipes, file access and plain text.
- `fastgate-store` for the home that holds checkout summaries.

## Tests

The tests use disposable Git repositories and a stand-in for Betterleaks. They need no network
and no Betterleaks installation.
