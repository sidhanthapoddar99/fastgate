# `reads`: too wide, too narrow

`reads` names files that a check opens and that its boundary does not hold. Too wide, and the check runs after edits that can't change it. Too narrow, and an edit that breaks it stays green. The second one is worse, so when in doubt start wide, and make it narrower with a proof.

## Too wide

```yaml
# slow .fastgate/boundaries/repo.yaml
paths: [scripts/**]
custom:
  licences:
    type: check
    run: [sh, scripts/licences.sh]      # opens each Cargo.toml and package.json
    reads: ["**"]
  links:
    type: check
    run: [sh, scripts/links.sh]         # follows the links in the docs
    reads: ["**"]
```

Both run after every edit of every file.

```yaml
# .fastgate/boundaries/repo.yaml
paths: [scripts/**]
custom:
  licences:
    type: check
    run: [sh, scripts/licences.sh]
    reads: ["**/Cargo.toml", "**/package.json", deny.toml]
  links:
    type: check
    run: [sh, scripts/links.sh]         # checks links inside the docs
    reads: ["**/*.md"]
```

Only Markdown files count for `links`, so editing source code leaves it alone. Where a check only tests whether a file or folder exists (not its content), use `looks` instead of `reads`: `looks` takes plain paths, ignores content edits, runs on add/remove/rename, and gives no `FG4014` for a folder (`looks: ["**"]` is refused because `looks` takes plain paths, not globs).

`reads: ["**"]` is right for a check that looks at every file, such as a search for secrets. Keep that one quick.

## `reads` at the wrong place

At the top of a boundary `reads` holds for every group of tests and every `custom` in it. Write it in the one group that opens the files:

```yaml
# slow .fastgate/boundaries/web.yaml
paths: [web/**]
language: typescript
reads: [docs/**]                        # for all tests, because of one
```

```yaml
# .fastgate/boundaries/web.yaml
paths: [web/**]
language: typescript
test:
  unit:
    files: [web/src]
  manual:                               # opens the pages of the manual
    files: [web/tests/manual.test.ts]
    reads: [docs/manual/**]
```

## A folder where one file changes all the time

A folder of data often holds a log, a lock, a cache or a report beside the files that matter. Name the kind of file: `reads: [testdata/**/*.json]`, leave out the busy part with a `!` line (`reads: [testdata/**, "!testdata/tmp/**"]`; `!` lines never warn with `FG4014`), or move busy run output outside `testdata` (or into `.fastignore`).

## Too narrow: a green that is wrong

These are missed most often:

- **a doc**, also one in the check's own boundary: Markdown never counts through `paths`, only through `reads`;
- **a file that Git ignores**: write its full name;
- **a settings file that a tool finds by itself,** above the folder where it starts;
- **a file whose name the code builds at run time**;
- **a new file in a folder that the test lists**: name the folder with `/**`, not today's files.

On Linux ask fastgate instead of guessing. It runs the group once, watches, and prints the lines to add:

```sh
fastgate check --reads web.manual
```

## Prove it, both ways

1. An edit in a file that the check does not open: it is reused.
2. An edit in each file or folder that `reads` names: it runs. For a list that you made shorter, also break the check through one of these files, and see it red.
