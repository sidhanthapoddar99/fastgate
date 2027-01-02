# fastgate-slop

`fastgate inspect` checks file and folder conventions that the project declares.
Use a compiler or linter setting for requirements those tools can enforce.
`fastgate drift` checks tracked edits and recent Git history separately.

## Public API

- `project_rules::check(&Repo, &ProjectRules)` checks every rule against one
  inventory of the current checkout. The report includes findings, coverage
  and paths the check could not read.
- `project_rules::applicable(&ProjectRules, path)` lists rules for a proposed
  project-relative path without reading the checkout. It gives a reason
  when an exception covers every way the rule applies.
- `drift::inspect(root, base)` reports added test exclusions and relaxed
  integer bounds since the merge base. It also flags folders that five or
  more fix or revert commits touched in 24 hours without shrinking them.

## Project rules

The [crate limits example](../../../../README.md#project-rules) uses
`for-each` to find every matching `Cargo.toml`. Each `./clippy.toml` in
`needs` is relative to the matching manifest. Paths without `./` start
at the project root. Parent steps are invalid.

A file-only rule checks names without opening the matching files. With
`value` and `reads` together, the reader selects a string or list of strings
from a dotted key and binds captures for the required paths. It reads each
data file at most once. Inputs must be UTF-8 JSON, TOML or YAML up to 2 MiB.

A link to a regular file inside the project counts as a file name. The
reader never reads data through a link or from a protected path. It reports
relevant folder links and submodules without searching them. These notices
are informational unless a required path could be hidden there.

Folder rules check direct children against `holds-only` or `holds-never`.
A trailing slash denotes a folder. Git supplies file names, so a folder
needs at least one file below it to appear in the inventory.

Each rule counts places checked and exceptions separately. A completed
check with zero places fails even at `hint` level. Unreadable required data
or an unresolved required path makes the check incomplete. Unused exceptions
produce findings.

When a file pattern ends in a literal name, the report identifies other
folders containing that name outside the pattern. These are informational.

## Dependencies and tests

`fastgate-workspace` supplies Git, project rules and YAML. `fastgate-base`
bounds reads beneath the root. `fastgate-diag` supplies diagnostics.
`regex` matches captures, `serde` serializes reports, and `serde_json` and
`toml` read data. Tests live in `src/project_rules/` and `src/drift.rs`.
The CLI tests cover the commands and the output of a run.
