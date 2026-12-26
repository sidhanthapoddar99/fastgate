# Services: databases, containers, servers

**The trap:** each group, or each test, starts a server of its own. A server takes seconds and memory, and a copy of a prepared database takes milliseconds.

## One server, a copy for each test

```yaml
# slow .fastgate/boundaries/orders.yaml
paths: [services/orders/**]
language: rust
test:
  store:
    ignored: only
    only: ["store::"]
    resources:
      - database.postgres: { refresh: true, args: { seed: shop } }
  import:
    ignored: only
    only: ["import::"]
    resources:
      - database.postgres: { refresh: true, args: { seed: empty } }
```

`refresh: true` gives a group the server for itself, so the two groups need two of them. Other `args` ask for another service, which again is a server with its own migrations.

```yaml
# .fastgate/boundaries/orders.yaml
paths: [services/orders/**]
language: rust
test:
  store:
    ignored: only
    only: ["store::"]
    resources:
      - database.postgres: { refresh: each-test }
  import:
    ignored: only
    only: ["import::"]
    resources:
      - database.postgres: { refresh: each-test }
```

Both use one server, and each test gets a fresh copy. Give all groups the same start data, and let a test add what only it needs.

| The tests | Write |
|---|---|
| only read, or clean up after themselves | nothing. All share the server as it is |
| write, and each is a program of its own: Rust, a `custom` with `each` | `refresh: each-test` |
| write, in one program: pytest, Vitest, Jest, Bun | nothing in the config, and a fixture that makes a copy for each test (`references/18_resources.md` § PostgreSQL). `refresh: true` only when no fixture can do it, because then the group waits until it has the server alone |

## Copies made one by one

A script that makes one copy starts anew for each test. With `several: true` one call makes many. The template `templates/resources/database.yaml` with `templates/scripts/pg.sh` does this, keeps the data in memory and waits for no disk. Take it instead of writing your own.

`at-once` limits how many tests use the server at the same time. Without a need for it leave it out. With too small a number the tests wait in line while cores are free. The real limit is the connections of the server: tests at once, times the connections of one test.

## `reads` of a service

What a service counts, its tests count too. So an edit there runs every test behind it:

```yaml
# slow, in .fastgate/resources/database.yaml
services:
  postgres:
    reads: [db/**]              # with the notes, the scripts for production and old dumps
```

```yaml
# in .fastgate/resources/database.yaml
services:
  postgres:
    reads: [db/migrations/**]   # what the start commands really open
```

## A server that ends too early

A service with `run` stays on for the next run. One with `background: true` lives for one run, so each run waits for its start. For something slow to start, write `run` and `cleanup`, and a `request` for its port and name.

`fastgate resources status` shows what is on. When a service starts anew in each run, its `ready` fails: run that command by hand.

## Prove it

1. Run the group twice with `--no-cache`. The second run must not start the server again.
2. `fastgate resources status` during the run: one server for the groups that ask for the same.
