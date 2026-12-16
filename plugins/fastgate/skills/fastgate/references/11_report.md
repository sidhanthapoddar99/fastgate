# Report a problem with fastgate

`fastgate report` files a problem with fastgate itself as an issue on fastgate's GitHub. It takes two steps, because the repository is public and an issue cannot be taken back: `draft` writes a redacted file, the user reads it, and `send` posts exactly that file after their yes.

## When to report

Report a problem in fastgate, not in the project it checks:

- fastgate crashed: exit 70, `FG1900`, or a message that says fastgate hit an internal error.
- A pass looks wrong: a target kept its pass after an edit its tests read, or the reuse line names a reason that does not fit the change.
- A refusal looks wrong: fastgate refused a config, a run or a flag that its own help says is allowed.
- An error does not say what to do: `fastgate explain <code>` and the error's `next:` line leave you without a fix.

Don't report a failing test, a tool's own error, or a code that `fastgate explain` already fixes, because those are the project's to fix. Before you report, run the same command again. A problem that does not come back may still be worth a report, but say so in `--what`.

## Step 1: draft

```sh
fastgate report draft --title "<one line that names the problem>" --what "<what happened, what you expected, how to make it happen again>"
```

- `--run <id>` names the run the report is about. Without it, the draft takes the last run in this checkout. The run's ID is the first line of `fastgate last`.
- The draft holds only what fastgate itself says, never what the tests or the machine hold: fastgate's version and build, the system, doctor's write-accounting and isolation findings without its disk listing, the run's kind, verdict, counts, each target's state and reuse reason and fastgate's diagnostics without any test output, and each set config key with a value only where it is a number, a yes or no, or one of fastgate's own setting words such as a runner's name. Text, lists and tables show only their kind, because a command line or a path can hold a token or a client's name.
- Before it writes, it takes out secrets (the longest first), the checkout's paths, everything under the home but `~`, every other absolute path outside the system's own folders (Windows, UNC and `file://` paths and paths with spaces included), and the project's, the host's and the account's names, also inside names such as `<project>-api`. When the config cannot load, the checkout and its name come from the working folder's repository. The file's name is made from the redacted title. It prints each rule it applied with its count.
- It writes the file to `reports/` in fastgate's home and prints its path. It sends nothing. When `gh` is logged in, only the run's FG codes go to GitHub, to list up to five open issues that may be the same. When one of them fits, tell the user, because adding to that issue helps more than a new one.

## Step 2: show the user, then send

1. Show the user the whole file, or its path and its redaction line, and ask whether to send it. A redaction rule can miss a name it does not know, such as a client's or a colleague's name in `--what`.
2. If they want a change, edit the file and show it again. `send` sends the file as it is.
3. After their yes, send it:

```sh
fastgate report send <file> --yes
```

- With `gh` on PATH and logged in to github.com, `gh` creates the issue on github.com, whatever `GH_HOST` says, from the exact bytes `send` checked, and the command prints its URL. Give the URL to the user. When `gh` passes but prints no URL, the command fails with FG1023, because the issue may exist: look at fastgate's open issues before sending again.
- Without that, nothing is sent: the command prints a new-issue link with the title and the report's "What happened" section, both cut short. Give the user the link and the file's path, and tell them to paste the whole file into the issue's body.
- On a terminal, `send` asks the person itself. With no terminal, or with `--json`, it sends only with `--yes`.

## Hard limits

- Pass `--yes` only after the user said yes to this file, because the issue is public and cannot be taken back.
- Never write a secret, a token, a client's name or a file's contents into `--what`. Describe what happened instead.
- Never send a report through any other way, such as `gh` called by hand or a pasted API call, because only `send` checks the file first.

## Its codes

| Code | Exit | Meaning | Do this |
|---|---|---|---|
| FG1019 | 2 | `--run` names a run this checkout did not keep | Take the ID from `fastgate last`, or leave `--run` out |
| FG1020 | 2 | the file is missing, unreadable, or does not start with `# <title>` | Send the file that `draft` printed |
| FG1021 | 2 | the file is longer than GitHub's 65,536 characters | Shorten its longest section, such as the run's output, show the user again, then send |
| FG1022 | 2 | no terminal to ask on, and no `--yes` | Ask the user, then pass `--yes` |
| FG1023 | 3 | `gh issue create` failed or timed out | Read gh's words in the cause. After a timeout, ask the user to look at fastgate's open issues before you send again, because the issue may exist |
