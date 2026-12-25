# Long suites

A run ends when its longest check ends. So a faster check helps only when it is the one that sets the end, and more cores help only a check that can use them.

## Which one sets the end

```sh
fastgate analyze run <ID>      # "What set its end"
fastgate times api.unit        # its slowest tests
fastgate improve               # FG6910: one test decides the end. FG6918: one group could be cut
```

| You see | Do |
|---|---|
| one test takes most of the group's time | split that test, or make its setup smaller. No setting helps |
| many tests, and few threads used | the next section |
| the setup takes longer than the tests | give the fixture a wider scope: once for each file or worker, and not for each test |
| most of the time is building | `08_rust-builds.md` |
| it waits for a recipe or a service | `03_split-by-what-tests-need.md`, so that only the tests wait which need it |

## Tests that run one after another

A setting that once repaired one unsteady test often holds back the whole suite:

```yaml
# slow .fastgate/languages/python.yaml
split: false                    # two tests use the same port
```

```yaml
# .fastgate/boundaries/api.yaml
paths: [services/api/**]
language: python
test:
  unit:
    files: [services/api/tests/unit]            # these run side by side
  port:
    files: [services/api/tests/port]            # only these wait for each other
    split: false
```

Better still, give each test its own port with `request`, and the second group is not needed.

The same holds for `parallel: false` at the top of a boundary, for `--runInBand` of Jest, `fileParallelism: false` of Vitest and `-p 1` in `GOFLAGS`.

## A command that could use more threads

fastgate gives a `custom` one thread unless you write `parallel: true` or `run` itself names `$FASTGATE_LEASE_THREADS`. A script that reads `$FASTGATE_LEASE_THREADS` inside it (or runs work on several threads) needs `parallel: true`:

```yaml
# .fastgate/boundaries/firmware.yaml
paths: [firmware/**]
custom:
  tests:
    type: test
    run: [sh, scripts/test-firmware.sh]     # passes -j"$FASTGATE_LEASE_THREADS" inside
    parallel: true
    reads: []
```

When the tests are files of their own, `each` is better: fastgate runs them side by side, times each one, and starts the long ones first.

## Tests that need not run after every edit

`when` takes a group off the daily path. Each of these proves less, so name it in your reply:

| Write | For |
|---|---|
| `when: change` | a slow group left out of a plain `fastgate run` (no `--changed`); it runs when `--changed` or `--delta` reaches a file it counts (lockfiles included), or by name or `--all` |
| `when: asked` | a benchmark, a long search with random input, a suite that reaches a real service. No gate starts it, so CI must name it |

## Prove it

The run as a whole must end earlier: compare the seconds from the command to the verdict, twice before and twice after. A group that got faster while the run did not was not the one that sets the end.
