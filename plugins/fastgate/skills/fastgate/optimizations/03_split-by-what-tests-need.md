# Split a group by what its tests need

**The trap:** a group runs as a whole, with everything that its most demanding test needs. When one test of 400 needs a recipe, a second service or a large folder, all 400 run whenever that changes, and all of them wait for it.

## How to see it

- A recipe, a service or a `reads` stands in a group, and only few test files mention it: `git grep -l UPGRADE_ENGINES services/orders/tests`.
- The group takes long, and `fastgate times orders.database` shows a few slow tests and many quick ones.
- A comment beside a line says "for the reload test".

## Slow

```yaml
# slow .fastgate/boundaries/orders.yaml
paths: [services/orders/**]
language: rust
test:
  unit: {}
  database:
    ignored: only
    recipes: [sources]                           # for the tests in `reload` only
    reads: [out/sources/packages/catalog/**]
    resources:
      - database.postgres: { refresh: each-test }
```

An edit in `packages/catalog` runs all database tests of `orders`.

## Fast

```yaml
# .fastgate/boundaries/orders.yaml
paths: [services/orders/**]
language: rust
test:
  unit: {}                                       # stays plain
  database:
    ignored: only
    except: ["reload::"]                         # all but these
    resources:
      - database.postgres: { refresh: each-test }
  reload:
    ignored: only
    only: ["reload::"]                           # these, and nothing else
    recipes: [sources]
    reads: [out/sources/packages/catalog/**]
    resources:
      - database.postgres: { refresh: each-test }
```

The same edit now runs the few tests in `reload`. The groups share one build, because they are built with the same settings, and one server, because they ask for the same service.

In Python, TypeScript and JavaScript `files` does it:

```yaml
# .fastgate/boundaries/api.yaml
paths: [services/api/**]
language: python
test:
  unit:
    files: [services/api/tests/unit]
  search:
    files: [services/api/tests/search]
    resources: [search.index]
```

## Lines to split along

| Need of a few tests | Because otherwise |
|---|---|
| a recipe, above all one that runs often | all tests run when its files change |
| a service | all tests wait for its start, and run when its files change |
| `reads` of a folder that changes often, such as `docs/**` | each edit there runs all tests |
| other `features` or `env` | the plain tests lose their shared build |
| `parallel: false` | tests that could run side by side wait for each other |
| many seconds for each test | an edit waits for them each time. Think of `when: change` or `asked` (`10_long-suites.md`) |

## Don't split without a reason

- Each group has a start of its own. Ten groups with the same needs are slower than one.
- A Rust or Go group already runs only the packages that a change reaches, as long as it has no `features`, `programs`, `only` or `except`. So split the few special tests off, and leave the large group plain (`08_rust-builds.md`).

## Prove it

Count the tests before and after: the sum of the groups must be the old number, because a test that stands in no group runs nowhere. `fastgate check` warns with FG2069 for a file that no group takes, but not for a single Rust test that `only` and `except` both miss.
