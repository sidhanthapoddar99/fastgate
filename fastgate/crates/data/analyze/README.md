# fastgate-analyze

Says what the kept runs of fastgate tell: where their time went, what each target cost, and everything about one run. Every answer is a pure function over the commands that `fastgate-analytics` keeps, with no file, no store and no clock inside, so this machine's store and another one's export give the same answer. The CLI reads the runs and prints the answers as `fastgate analyze`.

A number that nobody measured is unknown and never zero, and a sum says how many of its parts are unknown.

## Public API

| Type or function | What it gives |
|---|---|
| `Filter` | which runs an answer is about. Every view takes the same filter |
| `Time`, `Bytes`, `Cost`, `Threads`, `Stage`, `stages`, `share`, `middle`, `ENOUGH` | the shared numbers: a sum that knows what it lacks and whether half of it is known (`mostly`), the three numbers of some runs (core time, time to the verdict, and how much of the granted threads was used), the busy and the allowed threads of one run on average, and the stages of the time to the verdict. A new view is made of these. The threads of a run can change while it goes, so its share is its processor time against `Command::thread_time` of `fastgate-analytics`, and never against the threads at its start |
| `Read` | the first lines of every answer: how many runs, of which projects, and how many of them lack a number |
| `summary`, `Summary` | many runs: their cost, stages, waits and results, and the targets and runs that took the most |
| `story`, `Story` | one run: what it was, where its time went, what set its end, its targets, its usual time, its failures and whether earlier runs had them, and what came next |
| `compare`, `Comparison` | two sets of runs, such as two weeks or two versions: like against like, with what has no partner counted and named |
| `two_runs`, `TwoRuns` | one run against another, part by part and target by target, with the usual spread of the last runs like them |
| `hours`, `Hours`, `By`, `Clock` | where the time went, in rows by one thing: project, target, command, worktree, starter, session, day or hour. By target the rows are those of `summary` |
| `machine`, `Machine` | what the runs waited for in line, how many were at work at once, and the memory they were granted against what their targets held |
| `failures`, `Failures` | each red cause once with its runs, and the targets that were red and green in one state |
| `reuse`, `Reuse` | how often an earlier pass answered for a test target, why the others ran, and what the runs of chosen cases repeated |
| `trend`, `Trend` | one target per day and per version of fastgate, and the days from which it was another one |
| `findings`, `Finding`, `Rule`, `Sure` | what is worth doing about the time of some runs: at most five findings, the most hours first, each with its evidence, how sure it is, how much of its time an earlier finding counts too, and what shows more. Each file of `src/findings/` says what its rules count |
| `TargetCosts` | what the suggestions about one target can win, by the same rules, for `fastgate improve` |
| `advice`, `Advice`, `Suggested`, `left_out`, `to_do` | the findings and the followed suggestions as one list, for `fastgate improve` and the live view's page Improve: one entry for each target and cause, its ways to change it, and which entries the list only counts |
| `OfOneProject` | what the tests themselves cost as entries of the project's list, each with a key that stays the same, for `fastgate improve` and the live view |
| `Side`, `Change`, `Verdict`, `FEW` | one number on both sides of a comparison, and the only rule that says when a difference is one (`src/compare/judge.rs`) |

Every answer serializes to the JSON that `fastgate/schemas/commands/analyze*.json` describes.

## Depends on

- `fastgate-analytics`, for the kept command and the key that is equal for equal causes.
- `fastgate-base`, for who started a command.
- `serde`, because every answer is written as JSON.
- `fastgate-store`, for which project a name means, and in tests for the guard that keeps them out of the account's own home.

## Tests

`src/tests/` has a test for each rule, over commands made by hand (`cargo test -p fastgate-analyze`). The CLI's `commands::analyze` tests prove that a store and its export give the same answer.
