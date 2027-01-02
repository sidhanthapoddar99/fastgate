# Review passes: the checks a second party runs on approval

A review pass is a check that needs judgement: a second party reads, runs or looks at a frozen state and decides. A second party is a person, or a model other than the one that wrote the change. A pass is not a check, because a check is automated (`13_static-checks.md`, `14_tests-and-suites.md`). An agent checking its own change, such as a screenshot after a UI edit, is a working rule, not a pass, because it has no second party.

This page is the catalogue: every pass, the moment to offer it and what runs it. The project's `AGENTS.md`, in a section such as `## Review passes`, holds the choice: which passes this project runs, and on what standing rule. The catalogue is the same for every project, and the choice differs per project.

## Who starts a pass

A pass runs on the user's approval, never on a trigger, because each pass spends a second party's time and the user owns that budget. When a pass's moment in the table comes, offer it in one line with its reason, then wait. A standing rule in `AGENTS.md` stands in for that yes: `every round` means run it at that cadence without asking, and `on request` means wait for a yes each time.

A stage is a unit of the plan that ends in a working state. The project's tracker defines it when there is one. Without one, it is a milestone the user names.

## The passes

| Pass | Industry name | We call it | Offer when | Runs through |
|---|---|---|---|---|
| A fresh agent reads one change | Code review | the change review | an agent has finished a change of more than about 150 lines | a new session that did not write the change (§ The change review) |
| A second model reads and runs the change | Independent code review | the adversarial review | a stage closes | a second model in its own shell. It runs the code, because reading alone misses what only a run shows |
| A peer reads the pull request | Peer review | the PR review | a second contributor exists | the pull request on the repository's host. The adversarial review does not replace it, because a colleague and a model catch different things |
| The repository is compared against its brief | Architecture review | the audit | a stage closes, or the user asks whether the repository still follows its rules | the project's own structure audit. Its repository contract check, such as a `custom` with `type: check`, is its first row |
| A person tries to break a frozen build | Exploratory testing, manual QA | the frozen-build pass | a stage closes | a build made once from one commit, such as a tagged image, started on throwaway data. A person, or an agent driving the app through Playwright. A frozen build cannot change under the tester |
| Threats are walked before going public | Threat modelling, security review | the security review | the first public deploy is near, or a new identity provider or external integration lands | the project's security checklist. Record each answer in `AGENTS.md` |
| Licences of dependencies are checked | Licence compliance | the licence review | a package is about to be published, or a customer asks | `bunx license-checker`, `uv pip list --format json` with its licence field, `cargo deny check licenses` |
| The agent brief is checked | no common name | the instruction review | `AGENTS.md` or `CLAUDE.md` changed | an instruction-writing rubric, run by a fresh agent |
| Hidden phases in flags, columns and call order are found | State machine audit | the state machine scan | stuck states or lost work keep coming back in fixes, or a stage closes on code that keeps state between calls | `17_state-machines.md` § Scanning a code base: one agent below about 30,000 source lines, a lead with scanners above. Read only: it proposes conversions and changes no code |

## The change review

Code that an agent wrote often looks finished and is wrong inside: it says "done" after a failed step, a failed read looks like an empty list, or two places decide the same thing differently. No linter knows what the code is meant to do, so few of these faults turn a check red. A fresh agent finds them by reading. In a trial on 12 changes of 150 to 600 lines, 42 of the 45 problems such agents reported were true and worth fixing, for about 50,000 tokens per change.

Give the agent this text and nothing about what you expect, because it looks for what you name:

```text
Review the change <commit> in <folder>, as a careful colleague of its author would.
- Read the change. Follow it into the code around it as far as you need.
- Report real problems that it brings in or touches and that a careful owner would repair.
  No taste, no style, no harm that can hardly happen.
- Report only what you have seen in the code yourself. At most 8, the most important first.
  Fewer is fine, and none is an honest answer.
- For each one: the file, the line, what goes wrong, and when it happens.
Only read. Change nothing.
```

Check each find in the code before you repair it, and add a test that is red without the repair.

## Rules

- Run a pass against a frozen state: a commit, a frozen build, a tagged image. A working tree that is still changing gives findings nobody can reproduce.
- Before a pass starts, check out the commit under review and run `fastgate run --delta <base>` there, where `<base>` is the commit the change started from. A frozen build or a tagged image counts through the commit it was built from. `fastgate run --delta HEAD` on that clean checkout checks only uncommitted changes, so its green says nothing about the change.
- A finding names the file and the line, the same as a failing check, because "the auth code looks off" cannot be fixed or closed.
- Write findings where they outlive the reply: the tracker when there is one, otherwise the wrap-up. A finding that lives only in chat is lost at the next session.
- When a pass finds a kind of bug a linter could catch, add the lint rule (`13_static-checks.md`), so the pass keeps its time for what needs judgement.
- Do no mutation testing. It costs hours and finds little that an adversarial review and a frozen-build pass do not.
