# Lint, format and type check

These are quick for each file, and slow when they run twice, look at generated code, or run through a slower way than the project's own.

## One call for each folder

Boundaries of one language with the same root, `flags` and `platform` share one call. One boundary that differs gets a call of its own over code that was already checked:

```yaml
# slow .fastgate/boundaries/api.yaml
paths: [crates/api/**]
language: rust
lint: { flags: [--all-features] }          # only here, so Clippy builds the workspace twice
```

Write what holds for all in the file of the language:

```yaml
# .fastgate/languages/rust.yaml
lint: { flags: [--all-features] }
```

Rules and levels don't belong in `flags` at all. They stand in the tool's own settings: `[workspace.lints]`, `ruff.toml`, `.oxlintrc.json`.

For Rust, lint and type check are one Clippy run. A `custom` with `cargo check` beside it only builds the code once more.

## Generated code

```yaml
# .fastgate/boundaries/web.yaml
paths: [web/**]
language: typescript
lint: { except: [web/src/generated/**] }
format: { except: [web/src/generated/**] }
```

An edit to such a file still runs the tests. Leave it in the type check, because the code that uses it needs its types.

## The type check of a large TypeScript project

- One project of 5,000 files is checked as a whole after each edit. When its parts have a `tsconfig.json` each, make them boundaries of their own, so an edit in one checks one.
- `fastgate check` says with FG9018 when a check stays on `tsc` although `bun check` would be several times faster, and why.
- A file in `include` that nothing imports, such as an old script, is checked each time. Take it out in the `tsconfig.json`.

## Your own linters

```yaml
# slow .fastgate/boundaries/scripts.yaml
paths: [scripts/**]
custom:
  shell:
    type: lint
    run: [sh, -c, "shellcheck scripts/*.sh"]    # and it runs each time, without `reads`
```

```yaml
# .fastgate/boundaries/scripts.yaml
paths: [scripts/**]
custom:
  shell:
    type: lint
    run: [shellcheck, "{file}"]
    each: ["scripts/*.sh"]                      # side by side, one run for each file
    reads: []
```

- `each` pays one start of the tool for each file. For a tool that starts slowly and has many files, one call for all is faster.
- A linter that opens the whole repository needs `reads` for what it opens, not `["**"]` (`04_reads-too-wide-too-narrow.md`).

## Prove it

- `fastgate run --only lint,types` lists every lint, format and type check, with the time of each kind, and `fastgate analyze run <ID>` gives each check's own time. No folder should stand there twice without a reason.
- Put a fault into one file of each part, and see it red. A fast lint that looks at no file is green too.
