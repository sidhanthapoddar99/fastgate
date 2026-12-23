# Report a problem with fastgate

`fastgate report` files a problem with fastgate itself as an issue on fastgate's GitHub. It takes two steps, because the repository is public and an issue cannot be taken back: `draft` writes a redacted file, and `send` posts exactly that file after the user's yes. A user who asks you to report a problem has given that yes.

## When to report

Report a problem in fastgate, not in the project it checks:

- fastgate crashed: exit 70, `FG1900`, or a message that says fastgate hit an internal error.
- A target kept a pass after a relevant input changed. Check the committed boundary, filters and `reads` first to distinguish a missing declaration from a reuse defect.
- A refusal looks wrong: fastgate refused a config, a run or a flag that its own help says is allowed.
- An error does not say what to do: `fastgate explain <code>` and the error's `next:` line leave you without a fix.

Don't report a failing test, a tool's own error, or a code that `fastgate explain` already fixes, because those are the project's to fix. Before you report, run the same command again. A problem that does not come back may still be worth a report, but say so in `--what`.

## Step 1: draft

```sh
fastgate report draft --title "<one line that names the problem>" --what "<what happened, what you expected, how to make it happen again>"
```

- `--run <id>` names the run the report is about. Without it, the draft takes the last run in this checkout. The first line of `fastgate last` has the run's ID, and its first 6 characters or more are enough.
- The draft holds only what fastgate itself says, never what the tests or the machine hold: fastgate's version and build, the system, doctor's write-accounting and isolation findings without its disk listing, the run's kind, verdict, counts, each target's state and reuse reason and fastgate's diagnostics without any test output, and each set config key with a value only where it is a number, a yes or no, or one of fastgate's own setting words such as a runner's name. Text, lists and tables show only their kind, because a command line or a path can hold a token or a client's name.
- Before it writes, it takes out secrets (the longest first), the checkout's paths, everything under the home but `~`, every other absolute path outside the system's own folders (Windows, UNC and `file://` paths and paths with spaces included), and the project's, the host's and the account's names, also inside names such as `<project>-api`. When the config cannot load, the checkout and its name come from the working folder's repository. The file's name is made from the redacted title. It prints each rule it applied with its count.
- It writes the file to `reports/` in fastgate's home and prints its path. It sends nothing. When `gh` is logged in, only the run's FG codes go to GitHub, to list up to five open issues that may be the same. When one of them fits, tell the user, because adding to that issue helps more than a new one.

## Step 2: send

When the user asked you to report it, such as "report it" or "file a bug for this", that request is the yes. Send the file `draft` printed at once, with no second question:

```sh
fastgate report send <file> --yes
```

Then show the user, in one message, the issue's URL, its title, the `--what` text you wrote and every redaction rule `draft` printed with its count. A redaction rule can miss a name it does not know, such as a client's or a colleague's name in `--what`, so this lets the user catch a slip at once and close the issue.

When you found the problem yourself and the user did not ask for a report, ask first:

1. Show the user the whole file, or its path and its redaction line, and ask whether to send it.
2. If they want a change, edit the file and show it again. `send` sends the file as it is.
3. After their yes, send it with the same command.

What `send` does, either way:

- With `gh` on PATH and logged in to github.com, `gh` creates the issue on github.com, whatever `GH_HOST` says, from the exact bytes `send` checked, and the command prints its URL. Give the URL to the user. When `gh` passes but prints no URL, the command fails with FG1023, because the issue may exist: look at fastgate's open issues before sending again.
- Without that, nothing is sent: the command prints a new-issue link with the title and the report's "What happened" section, both cut short. Give the user the link and the file's path, and tell them to paste the whole file into the issue's body.
- On a terminal, `send` asks the person itself. With no terminal, or with `--json`, it sends only with `--yes`.

## Export everything, when a report is not enough

When the maintainers ask for more than a report holds, such as the logs of a whole day, write one zip:

```sh
fastgate export            # into the Downloads folder, else the home folder with a note
fastgate export --to <folder>
```

Read a zip that someone sent you with `fastgate analyze --from <zip>` (`19_analyze.md`).

- It holds the kept run logs and records of past runs, each project under a plain name such as `project-1` (`run-logs/`), every row of fastgate's store as JSON lines (`analytics/`), the keys that the home's `fastgate.toml` and `tui.toml` and every config file this project reads set (`settings/`), fastgate's own records of the queue, the drafted reports and the update check (`fastgate/`), and `manifest.json`. The manifest names the version, the system, what each folder holds, every file left out with why, and how many stored binary values were left out.
- Settings show a value only where a draft's config part would: a number, a yes or no, or one of fastgate's own setting words. Every other value shows only its kind. A file that is not valid TOML or JSON is left out.
- Every file goes through the same scrubber as `draft`, and so does each file's name inside the zip. JSON is scrubbed value by value, so it stays JSON, and a value under a key that marks a secret, such as `password` or `api_token`, is masked whole, with every string inside an object or a list under such a key. JSON held in a string, such as a test's output, is read as JSON even after a line break. A credential is taken out by where it stands, even when no rule knows its value: after `Bearer`, after a flag or a name that marks a secret, in a URL's query or user part, and in a stored command's words, by the rule `queue exec` hides them by. An environment file or folder such as `.env` never goes in, judged by its own name before any renaming, and a link is never followed. From 0.7.0 a file that one of fastgate's processes keeps for another stays out too, and `manifest.json` lists each kind of them once, such as `run-logs/**/.rust-build-turn`.
- No scrubber knows every secret, and the run logs hold whatever the tests printed. The command's text, its `--json` field `read_before_sending`, the manifest and the live view all say so in the same words. Pass those words to the user before they share the zip, and never send it yourself: it is the user's file to send.
- It only reads, and it reads the store from a private copy that only its owner can read, so nothing in fastgate's home is made or changed. A failed export leaves no half zip, and exits 3 with FG1032.
- The live view's Settings › Export page writes the same zip with Enter and shows how far it got.

## Hard limits

- Never write a secret, a token, a client's name or a file's contents into `--what`. Describe what happened instead.
- Never send a report you decided on alone: without the user's request or yes, draft it and ask.
- Never send a report through any other way, such as `gh` called by hand or a pasted API call, because only `send` checks the file first.

## Its codes

| Code | Exit | Meaning | Do this |
|---|---|---|---|
| FG1019 | 2 | `--run` names a run this checkout did not keep | Take the ID from `fastgate last`, or leave `--run` out |
| FG1020 | 2 | the file is missing, unreadable, or does not start with `# <title>` | Send the file that `draft` printed |
| FG1021 | 2 | the file is longer than GitHub's 65,536 characters | Shorten its longest section, such as the run's output, show the user again, then send |
| FG1022 | 2 | no terminal to ask on, and no `--yes` | Ask the user, then pass `--yes` |
| FG1023 | 3 | `gh issue create` failed or timed out | Read gh's words in the cause. After a timeout, ask the user to look at fastgate's open issues before you send again, because the issue may exist |
| FG1032 | 3 | the export could not be written | Read the cause: no folder to write in, no room, or a store that could not be read. Give a writable folder with `--to` |
