# Checks that never rest

**The trap:** a check runs in every run, although nobody changed anything. It is green each time, so it looks like work that has to be done.

## How to see it

```sh
fastgate gate --all && fastgate gate --all   # the second one: which checks ran?
fastgate why repo.links                      # its `cache:` line names the cause
```

`references/04_reuse.md` § A check runs every time? explains each message. Here are the causes that come from the config or from the tests, and what to write.

## A command without `reads`

```yaml
# slow .fastgate/boundaries/repo.yaml
paths: [scripts/**]
custom:
  shell:
    type: lint
    run: [shellcheck, "{file}"]
    each: ["scripts/*.sh"]
```

Nobody knows what else the command opens, so it runs each time. Say it, also when the answer is "nothing":

```yaml
# .fastgate/boundaries/repo.yaml
paths: [scripts/**]
custom:
  shell:
    type: lint
    run: [shellcheck, "{file}"]
    each: ["scripts/*.sh"]
    reads: []                    # nothing besides the files of this boundary
```

Give every `custom` a `reads`, and look for one that lost it after each change of the config: it costs time in every run, and nothing warns.

## A test that writes into the project

A log, a report, a cache or a snapshot that changes while tests run takes the pass away from every check that counts it, and from the ones that count its folder.

1. **Best: write it outside.** Use the temporary folder of the test tool, or `request`:

   ```yaml
   # .fastgate/boundaries/api.yaml
   paths: [services/api/**]
   language: python
   test:
     unit:
       request: { REPORT_DIR: folder }     # an empty folder for this run
   ```

2. When these tests alone rewrite it with the same content, and it belongs to the project: `writes: [services/api/snapshots/**]`.
3. When no test reads it: a line in `.gitignore` and in `.fastignore`.

Look at the files that changed last after a run: `git status --short --ignored`, and `find . -newer .git/index -type f` for the ones that Git ignores.

## A variable that is new in each terminal

What a check sees of your shell counts. A variable that a session sets anew makes each terminal start all checks again:

```yaml
# slow .fastgate/fastgate.yaml
checks:
  variables: { keep: [SSH_AUTH_SOCK, SESSION_ID, CI_JOB_ID] }
```

Drop from `checks.variables.keep` every variable that tests don't truly need, move a variable that only one boundary reads into that boundary's own `variables: { keep: [...] }` so other boundaries keep their passes when it changes, and strip noisy shell variables with `remove` (in `fastgate.yaml` or in one boundary) or `mode: strict`:

```yaml
# .fastgate/fastgate.yaml
checks:
  variables:
    remove: [SESSION_ID, CI_JOB_ID]
```

```yaml
# .fastgate/boundaries/deploy.yaml
paths: [deploy/**]
variables:
  keep: [SSH_AUTH_SOCK]          # only deploy's tests and custom see and count it
```

Two terminals with a different `PATH` do the same when a folder with files in it differs. The reason names the folders: `in PATH added …, removed …`. Start both from the same shell setup.

## `reuse: false` that reaches too far

`reuse: false` in a service holds for every check that uses the service, and at the top of a boundary for all its tests and commands. Write it only in the one group whose result no file shows:

```yaml
# .fastgate/boundaries/payments.yaml
paths: [services/payments/**]
language: python
test:
  unit:
    files: [services/payments/tests/unit]
  provider:                      # asks a real service
    files: [services/payments/tests/provider]
    reuse: false
    when: asked
```

Before you write it, ask what the result depends on. Often it is a file that nobody named.

## A command that names Docker

A group whose command names `docker` runs each time, because no file shows what stands in a container. Two ways out:

- Make the container a service (`07_services.md`). fastgate starts and ends it, and the tests rest.
- When the tests start containers themselves, name the images: `container-images: ["postgres:18.1"]`.

When only a few tests of the group need Docker, give them a group of their own, and the others rest: `12_tests-that-keep-their-pass.md` § Keep live tests apart.

## A warning

A lint or a type check with a warning keeps no pass. Repair the warning, or switch that rule off in the tool's own settings.

## Prove it

Commit, run twice, and see `reused` for the check. Then change a file that it reads, and see it run.
