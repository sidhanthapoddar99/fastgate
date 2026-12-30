# Recipes that copy everything

**The trap:** a recipe reads the whole project, so it runs after every edit. That is quick, and nobody sees it. But every file that it makes counts for each group behind it, so those tests run after every edit too, whatever was edited.

## How to see it

`fastgate improve` names it as FG6926 once it came back, with the `reads` line to try. By hand:

- Tests of one part run after an edit in a part that they have nothing to do with.
- `fastgate why` names the recipe whose output changed, such as `recipe stage`.
- `git grep -n '"\*\*"' .fastgate/` finds a recipe with `reads: ["**"]`, and `recipes:` in the boundaries shows who stands behind it.

## Slow

```yaml
# .fastgate/recipes/sources.yaml
language: typescript
run: [bun, scripts/copy-sources.ts, out/sources]   # a clean copy, without build output
reads: ["**"]
writes: [out/sources/**]
```

```yaml
# slow .fastgate/boundaries/orders.yaml
paths: [services/orders/**]
language: rust
test:
  unit: {}
  database:
    ignored: only
    recipes: [sources]        # one test in here loads out/sources/packages/catalog
```

An edit in `web/` changes `out/sources/web/`. That is a file of the recipe, so `orders.database` runs.

## Fast

Take the first of these that fits:

1. **No copy.** When the test can read the checkout itself, take the recipe out and name the files: `reads: [packages/catalog/**]`.
2. **A smaller copy.** When the script needs only a part, copy only that, and name it in the recipe: `reads: [packages/catalog/**, packages/contracts/**]`. Then the recipe rests too.
3. **Name the part in the group.** When others need the whole copy, say in the group which part it opens. When `reads` names files below the recipe's `writes`, only those count:

```yaml
# .fastgate/boundaries/orders.yaml
paths: [services/orders/**]
language: rust
test:
  unit: {}
  database:
    ignored: only
    recipes: [sources]
    reads: [out/sources/packages/catalog/**]     # of the copy only this counts
```

Now an edit in `web/` makes the copy again, the files of `packages/catalog` are the same as before, and `orders.database` answers from its pass.

**Look at everyone behind the recipe,** also at those that name another block with `depends-on: [sources]`: they wait for the copy, so its files count for them too. Each of them needs its own `reads`.

## Find the part that is opened

- Read the test: which path does it join to the folder of the copy? Follow imports and links in there, because a link leads to files outside the part.
- On Linux, `fastgate check --reads orders.database` runs the group once and lists what it opened.
- Take the folder, not single files, when the test lists it. A new file in it must start the test.

## Output that is new each time

A block after a recipe rests when the recipe wrote the same content again. It never rests when the output holds something that is new each time:

| In the output | Do |
|---|---|
| the hash of the commit, the branch, a version from Git | give the build a fixed value in the recipe's `env`. Tests don't need the real one |
| a date or a time | the same, often `SOURCE_DATE_EPOCH: "0"` |
| the path of the checkout | build with relative paths. Another worktree then gets the same files |
| a random name or a new order of keys | sort it, or name the file by its content |

```yaml
# .fastgate/recipes/engine.yaml
language: rust
packages: [engine]
run: [sh, scripts/build-engine.sh, web/src/engine]
writes: [web/src/engine/**]
env: { GIT_COMMIT: "0000000" }                    # else each commit makes another engine
```

## Prove it

1. Edit a file outside the part, and `fastgate run --changed HEAD`: the group is reused.
2. Edit a file inside the part: the group runs. Without this step you may have made it blind.
