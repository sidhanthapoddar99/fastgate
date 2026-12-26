# After a config was rewritten

After a config was rewritten, or its groups were cut anew, green is not enough. Two things go wrong without any red line: it checks less than before, or it runs more after each edit.

## Before you change it

Write down, with the config as it stands or with the project's own commands:

1. the number of tests in each suite, from the tools' own counts;
2. the number of files that each linter and formatter looked at: `ruff check --show-files | wc -l`, the last line of `oxlint` or `oxfmt --check`;
3. every command of the CI, with its features, flags and variables;
4. the seconds of two edits: nothing changed, and one line in a leaf.

## It checks less than before

| What went missing | How it happens | How to see it |
|---|---|---|
| some tests | a filter such as `only` or `ignored` misses them; a feature was on before | compare the counts, group by group |
| files of a linter | the project's own command names globs such as `**/*.mts`, and the check takes the folder | compare the number of files |
| a second workspace | a folder with its own `Cargo.toml` or `package.json` is in no boundary | `git ls-files '**/Cargo.toml' '**/package.json'`, and find each in `paths` |
| a type check of the scripts | they had a `tsconfig.json` of their own | `git ls-files '**/tsconfig*.json'`, and find each in `typecheck.project` |
| a command of the CI | it had no test tool, so nobody took it for a check | go through the list |

Then put a fault into each part, one after another, and see the check red that must see it.

## It runs more than before

Before, a list of files made by hand, or a check left out of the daily path, may have kept the runs short. A config that now says `"**"` is right and slow.

1. Take the two edits from above, and compare the seconds.
2. For a check that ran and should not have: `01_find-what-costs.md`.
3. `git grep -n '"\*\*"' .fastgate/`: each hit needs a reason in a comment beside it.
4. Each `custom` has `reads`. One without runs every time.

## An example

A project rewrote its config, and all 3,374 tests were green. Then one line in one app was changed:

| Config | One line in one app | Why |
|---|---|---|
| as first rewritten | 107 s | a recipe copies the whole project for a type check. Two groups of another service named it, so its files counted for them |
| the same with four lines more | 10 s | those groups say in `reads` which part of the copy they open, and the one test that opens more has a group of its own (`02_recipes-that-copy-everything.md`, `03_split-by-what-tests-need.md`) |

Nothing was red, and no warning pointed there. Only the edit showed it.

## Prove it

Write into your reply: the tests before and after, the files of each linter before and after, both edits in seconds, and each command that stays in the CI.
