# Boundaries and `uses`

**The trap:** one boundary holds the code that everybody shares, and everybody names it in `uses`. So each edit in it runs the checks of the whole project, also when it touches one small helper of one app.

## How to see it

`fastgate plan --explain packages/shared/src/format-price.ts` lists nearly every check. That is right when nearly everybody imports the file, and a trap when two do.

## Cut the shared code by who needs it

```yaml
# slow .fastgate/boundaries/shared.yaml
paths: [packages/**, schema/**, testdata/**]
language: typescript
```

```yaml
# .fastgate/boundaries/contracts.yaml
paths: [packages/contracts/**, schema/**]
language: typescript
```

```yaml
# .fastgate/boundaries/ui.yaml
paths: [packages/ui/**]
language: typescript
uses: [contracts]
```

```yaml
# .fastgate/boundaries/web.yaml
paths: [web/**]
language: typescript
uses: [ui]                  # and with it `contracts`, because `uses` reaches any distance
```

```yaml
# .fastgate/boundaries/worker.yaml
paths: [worker/**]
language: typescript
uses: [contracts]           # an edit in packages/ui runs nothing here
```

- Name in `uses` only what the code really needs. A line for "just in case" costs a run for each edit over there. `fastgate check` names one that is missing (FG2068), so you need not guess.
- `uses` is for whole boundaries. When one group needs one file of another part, write `reads` in that group.
- Test data that one group reads belongs to that group's `reads`, and not in a shared boundary.

## Don't cut Rust or Go to save time

fastgate knows which packages use which, and runs only those that an edit reaches. So one boundary for the whole Cargo workspace is fast, and needs no `uses`:

```yaml
# .fastgate/boundaries/crates.yaml
paths: [crates/**, Cargo.toml, Cargo.lock]
language: rust
```

Python, TypeScript and JavaScript have no such map. There the cut into boundaries decides how much an edit runs, so make one for each package or app.

## Ignored folders in `paths`

`paths: [apps/**]` also reaches folders that Git ignores. When a server or a build writes there while tests run, they lose their pass. Name the source, or take the folder out:

```yaml
# .fastgate/boundaries/apps.yaml
paths: [apps/**, "!apps/*/data/**", "!apps/*/.cache/**"]
language: python
```

## Files that count for every check

A lockfile, a tool pin such as `.mise.toml`, and every `.gitignore` count for all checks, so an edit there runs everything. That is right for a new tool, and a surprise for a comment. Change them together and not one by one, and keep things out of them that change often.

## Prove it

For one file in each shared part: `fastgate plan --explain <file>`, and compare the list with who imports the file.
