# fastgate-slop

Holds the deterministic checks for the ways a coding agent degrades code, read from Git with no model in the loop.

## Public API

| Module | What it gives |
|---|---|
| `drift` | `inspect(root, base)`: the findings behind `fastgate drift`. It reports a test exclusion or a relaxed `max`/`min` bound added since the merge base with `base` (`WEAKENED_TEST`), and a folder that five or more fix or revert commits in the last 24 hours touched without shrinking it (`PATCH_CHURN`) |
| `health` | `HealthAnalyzer`, `HealthInput` and `HealthFile`: the trait an optional code-health analyzer implements, and the captured diff and files it reads |

## Depends on

- `fastgate-diag`, because every finding is a `Diagnostic` with a stable code and a location.
- `fastgate-workspace`, for `git::Repo`: it opens the checkout, finds the merge base and runs the read-only `git diff` and `git log` that the checks read.

## Tests

Unit tests sit beside the code in `src/drift.rs` (`cargo test -p fastgate-slop`); they feed the parsers a patch and a log as text, so none runs Git. The command's end-to-end tests are the CLI's, in `crates/interface/cli/tests/`.
