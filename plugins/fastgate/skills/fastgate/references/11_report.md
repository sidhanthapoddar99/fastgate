# Report a problem with fastgate

`fastgate report` files a problem with fastgate itself as an issue on fastgate's GitHub. It takes two steps, because the repository is public and an issue cannot be taken back: `draft` writes a redacted file, and `send` posts exactly that file after the user's yes. A user who asks you to report a problem has given that yes.

## When to report

Report a problem in fastgate, not in the project it checks:

- fastgate crashed: exit 70, `FG1900`, or a message that says fastgate hit an internal error.
- A check kept a pass after a relevant input changed. Check the committed boundary, filters and `reads` first to distinguish a missing declaration from a reuse defect.
- A refusal looks wrong: fastgate refused a config, a run or a flag that its own help says is allowed.
- An error does not say what to do: `fastgate explain <code>` and the error's `next:` line leave you without a fix.
- A run lost time through fastgate: it waited for memory or threads while no other run was there, it got few threads although cores and memory were free, or it became much slower after an update and the project did not change. First read `fastgate queue why` while it waits, or `fastgate analyze run <id>` afterwards, and put their numbers into `--what`.
- fastgate stopped or failed a run that had nothing wrong, and the same command passes unchanged.
- The user or you have a suggestion that would make fastgate better.

Don't report a failing test, a tool's own error, or a code that `fastgate explain` already fixes, because those are the project's to fix. Before you report, run the same command again. A problem that does not come back may still be worth a report, but say so in `--what`.

## When a run tells of fastgate's own fault

fastgate knows some of its own faults by the run's numbers. Every `run` and every `gate` that shows one ends with a line about it:

```text
fastgate's own fault, not reported yet (seen 4 times since 1 January): a gate waited 1m15s for memory while no other run was live. You decide when to ask the user for a yes or no. yes: fastgate report draft --fault waits-alone --run 3f2a91c04b7e, then fastgate report send <file> --yes · no: fastgate report decline waits-alone
```

The line comes each time and is a suggestion to you. Finish the user's task first. Then you decide whether to ask now, and how often to ask again while the fault comes back. Its first words say where the fault stands:

| The line says | Do this |
|---|---|
| `not reported yet (seen 4 times since 1 January)` | Ask the user for a yes or no when it suits them |
| `reported for 0.11.0 on 1 January (<url>), and 0.11.1 still shows it` | Ask again, and say that the newer version has the fault too |
| `It was reported on 1 January: <url>`, without commands | Nothing to ask. Name the issue when the user wonders about the fault |

- **Yes:** run the two commands after `yes:`. The first one writes the whole report and prints its file, so you write no title and no text. Put that file in the place of `<file>` in the second one. `send` notes the issue's URL, and the next line names it. An issue that the user opens by hand is not noted.
- **No:** run the command after `no:`. The line then stays away for this kind on this computer, also after an update. `fastgate report decline <kind> --undo` takes the no back.

| Kind | What happened | Needs |
|---|---|---|
| `internal-error` | fastgate crashed (FG1900) or hit an internal error (FG1999) | the code. A crash can leave no report, then the command has no `--run` |
| `stopped-with-room` | fastgate's own memory limit stopped the tests (FG8038), and the second try got clearly more memory at once | both starts in `widths` |
| `waits-alone` | a run or gate waited a minute or more for memory or threads while no other run was live and the computer had room | the queue's looks in `admission_waits` |
| `few-threads` | for a minute or more, and for most of the time its tests ran, a run had a quarter or less of the threads it may have. Checks or tests waited for one, and half of the cores and memory for one more test were free | `widths.few_threads`, which a run notes at its looks for more threads. Only tests count, not lint or types |
| `slow-itself` | fastgate's own work, with no test, build, tool or wait beside it, took more than 30 s and more than a quarter of the run | every stage of the run, and a look at the computer that found it all but idle |
| `slower-with-update` | the tests of a check take at least half as long again as with the version before, and they and the whole run at least 10 s longer | five runs with the version before and three with this one, green, alone on the computer, in the same words and on the same files. Mostly `--no-cache` runs are that alike |

Your own limits, such as `--max-threads`, `reserve` or `parallel: false`, another run and other programs never count as a fault. fastgate says nothing where a number is missing or something else can be the cause, so a run without this line can still have a fault: the list above holds then too.

With `--json` the same stands in `fault`: `note` says how often the kind was seen and whether it was reported or declined, `ask` holds the question and the commands, and `others` the other faults of the same run. The line names the gravest fault that still wants an answer. No line comes in CI or in a run inside another run. The user turns the lines off with `ask-to-report: false` in `~/.fastgate/fastgate.yaml`.

## Ask the user, with a question of one word

Most users never report a fault, because nobody asks them. So ask, when you meet one of the cases above and the user did not ask for a report:

1. Finish the user's task first, or the part that can be finished.
2. Write the draft (step 1). It sends nothing.
3. Ask one question that yes or no answers, with your question tool if you have one. Say in one line what went wrong, and in one line what the report holds:

   ```text
   fastgate waited 47 s for memory although nothing else ran. That looks like a fault in fastgate.
   Shall I report it on fastgate's public GitHub? The report holds the version, the system and this
   run's numbers, and no code, test output, paths or project names. (yes / no)
   Draft: ~/.fastgate/reports/1798831133-waits-for-memory.md
   ```
4. **Yes:** send it (step 2), then show the issue's URL. **No, or no answer:** send nothing and go on.

You decide how often you ask. Ask again when the problem comes back and costs the user time, and say that it is not reported yet. Stop when the user said no to this problem or when it is reported. Before you ask, look into `reports/` in fastgate's home: a draft of the same problem is there when somebody met it before, so use it and add what is new. Two problems at once make one question. Never ask in CI or where nobody can answer: name the draft's path in your reply.

## Keep private things out, and write it general

The issue is public, so write `--title` and `--what` for a stranger who knows fastgate and has never heard of this project. `draft` takes out what it knows, such as paths, files and the names in the config. It can't know a name that only people know, so you leave these out from the start:

| Never in the report | Write instead |
|---|---|
| a path, such as `/home/ana/work/shop/api/src/main.rs` | "a source file", "the build folder in the checkout" |
| the name of a project, package, check, branch, service or database | "a Rust package", "a check with a database", "service A" |
| the name of a person, company, client, computer or account, an e-mail address | "one computer", "the user" |
| a password, token, key, address with an IP or a host, a variable's value | nothing. Say only which kind of value it was |
| code, a test's output, a commit message, a link to a private page | what happened, in your own words |

Keep what helps to repeat the fault, because it is not private: fastgate's version, the system, the number of threads, the memory, the times, FG codes, fastgate's own words, and the kind of tool, such as Cargo or pytest. Describe the general case: "a gate with two databases waits although nothing else runs", and not what this project was doing.

Before you ask the user, read the whole draft once against this table. Find something? Edit the file and read it again. Not sure about a word? Take it out.

## Step 1: draft

```sh
fastgate report draft --title "<one line that names the problem>" --what "<what happened, what you expected, how to make it happen again>"
```

- `--run <id>` names the run the report is about. Without it, the draft takes the last run in this checkout. The first line of `fastgate last` has the run's ID, and its first 6 characters or more are enough.
- `--fault <kind>` takes the title and the text from fastgate, with the run's numbers and no name of the project, so `--title` and `--what` are not needed. `--title` then replaces fastgate's title, and `--what` adds to its text. The run must show that fault. Only `internal-error` also works without a kept run.
- The draft holds only what fastgate itself says, never what the tests or the machine hold: fastgate's version and build, the system, doctor's write-accounting and isolation findings without its disk listing, the run's kind, verdict, counts, each check's state and reuse reason and fastgate's diagnostics without any test output, and each set config key with a value only where it is a number, a yes or no, or one of fastgate's own setting words such as a tool's name. Text, lists and tables show only their kind, because a command line or a path can hold a token or a client's name.
- Before it writes, it takes out secrets (the longest first), the checkout's paths, everything under the home but `~`, every other absolute path outside the system's own folders (Windows, UNC and `file://` paths and paths with spaces included), the project's, the host's and the account's names, also inside names such as `<project>-api`, the project's own files (`<file>`), and the names of its checks, boundaries, services and steps (`check-1`, `part-1`, `service-1`, `step-1`). A name of common words alone, such as `api.unit`, stays. In fastgate's own sentences it also takes out what they quote. When the config cannot load, the checkout and its name come from the working folder's repository. The file's name is made from the redacted title. It prints each rule it applied with its count.
- It writes the file to `reports/` in fastgate's home and prints its path. It sends nothing. When `gh` is logged in, only the run's FG codes go to GitHub, to list up to five open issues that may be the same. When one of them fits, tell the user, because adding to that issue helps more than a new one.

## Step 2: send

When the user asked you to report it, such as "report it" or "file a bug for this", that request is the yes. Read the draft against § Keep private things out, then send the file with no second question:

```sh
fastgate report send <file> --yes
```

Then show the user, in one message, the issue's URL, its title, the `--what` text you wrote and every redaction rule `draft` printed with its count. A redaction rule can miss a name it does not know, such as a client's or a colleague's name in `--what`, so this lets the user catch a slip at once and close the issue.

When you found the problem yourself, a yes to the question above is the yes. Send the file with the same command, and show the same things afterwards. If the user wants to read or change the file first, show it, edit it and ask again. `send` sends the file as it is.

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

- It holds the kept run logs and records of past runs, each project under a plain name such as `project-1` (`run-logs/`), every row of fastgate's store as JSON lines (`analytics/`), the keys that the home's `fastgate.yaml` and `tui.toml` and every config file this project reads set (`settings/`), fastgate's own records of the queue, the drafted reports and the update check (`fastgate/`), and `manifest.json`. The manifest names the version, the system, what each folder holds, every file left out with why, and how many stored binary values were left out.
- Settings show a value only where a draft's config part would: a number, a yes or no, or one of fastgate's own setting words. Every other value shows only its kind. A file that is not valid YAML, TOML or JSON is left out.
- Every file goes through the same scrubber as `draft`, and so does each file's name inside the zip. JSON is scrubbed value by value, so it stays JSON, and a value under a key that marks a secret, such as `password` or `api_token`, is masked whole, with every string inside an object or a list under such a key. JSON held in a string, such as a test's output, is read as JSON even after a line break. A credential is taken out by where it stands, even when no rule knows its value: after `Bearer`, after a flag or a name that marks a secret, in a URL's query or user part, and in a stored command's words, by the rule `queue exec` hides them by. An environment file or folder such as `.env` never goes in, judged by its own name before any renaming, and a link is never followed. A file that one of fastgate's processes keeps for another stays out too, and `manifest.json` lists each kind of them once, such as `run-logs/**/.rust-build-turn`.
- No scrubber knows every secret, and the run logs hold whatever the tests printed. The command's text, its `--json` field `read_before_sending`, the manifest and the live view all say so in the same words. Pass those words to the user before they share the zip, and never send it yourself: it is the user's file to send.
- It only reads, and it reads the store from a private copy that only its owner can read, so nothing in fastgate's home is made or changed. A failed export leaves no half zip, and exits 3 with FG1032.
- The live view's Settings › Export page writes the same zip with Enter and shows how far it got.

## Hard limits

- Never ask for a yes, and never send, before you have read the whole draft against § Keep private things out. No rule of `draft` replaces that.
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
