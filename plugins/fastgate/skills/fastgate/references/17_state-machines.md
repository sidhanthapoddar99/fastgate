# State machines: find the implicit ones and make them explicit

This page owns three jobs: checking one change for a new implicit state machine, scanning a code base for the ones already there, and converting one machine to an explicit form with the tests that prove it. The scan is a review pass (`16_review.md`), so it runs on the user's word. The conversion is ordinary work once the user has chosen the form.

## What a state machine is here

An **implicit state machine** is behaviour that has states and allowed moves between them, where the code never names the states or the moves in one place. The states live in flags, optional fields, the order of calls, timers, a status column, a file on disk, or a pair of booleans that can never both be true.

An **explicit state machine** has its states named in one type, such as an enum, a tagged union or a constrained column, and every move made in one place: one move function, one table of allowed moves, or one method per move on a typed state.

Implicit machines are where stuck states and lost work come from. A flag that outlives its phase, a second writer of a status column, or a deadline that nothing renews passes every unit test that checks one call, and fails only on an order of events nobody wrote down. An explicit machine turns those orders into one list a reader and a test can walk.

### Is this a state machine?

It is one when at least one of these holds and something gates what may happen next:

- two or more flags or optional fields that together say which phase a thing is in;
- a `status`, `state` or `phase` value compared in more than one place;
- fields filled in a fixed order, so "which fields are set" is the state;
- a timer, deadline or retry counter that gates the next action;
- call order that the code checks, such as `if (this.closed) return`;
- a marker, lock or phase file on disk that decides a script's next step;
- several UI state hooks that together encode one flow, such as idle, loading, editing, saving and error;
- a database status column.

It is not one when it is a plain boolean option, a cache, a counter, a config value, a pure function, or a one-shot "loaded once" guard with no other state. Leave those out, because a scan that reports everything is a scan nobody acts on.

It is already explicit when all its states are in one type and all its moves are in one place. Count it in one line, so the totals stay honest. When something writes the phase outside that place, such as a flag kept beside the enum or a second writer, report it as a machine with a leak, because an enum with a side door has the same bugs as no enum.

### The signs that find real machines

The checklist above defines a machine. These shapes are where the real ones hid in practice, so search for them first:

| Sign | What goes wrong |
|---|---|
| A flag beside a phase value | The flag outlives the phase or disagrees with it, because only some moves clear it |
| Two clocks for one life | One deadline is renewed and the other is not, so the thing dies while its renewals still answer "ok" |
| Gate methods that each test their own subset of flags | One gate ignores a flag another sets, and a "resume" clears every flag from any state |
| An optional value used as a phase | `None` means "being created", and a reader cannot tell it from "gone" |
| A branch on an error message's text | A retry fires only on one exact message, and stops when the wording changes |
| A rule kept by convention across several callers | Two callers keep "cancel only before send", and the third breaks it |
| A status column with allowed values but no rule for its moves | Any writer can move any row anywhere, and some value is never reached |
| A second writer in another app or language | Two owners of one row disagree about the moves |
| A derived state worked out again in each query | "Live" means `expires_at > now()` in five places, and one of them drifts |
| A move function nobody calls | The move it was meant to make happens somewhere else, unchecked |
| An in-memory journal pruned by time | Unknown outcomes are forgotten after a restart or a timeout |
| An identity built from content | The same request gets a new ID when its content changes, so a retry duplicates it |
| Phase words saved to a file by a script | Each step changes files before it saves its phase, so a crash leaves the two disagreeing |
| A single slot per thread or module | Any call without the right context resets someone else's state |
| UI state kept twice, as state and as a ref | The two are one render apart, and an event reads the stale one |
| A busy flag cleared by watching a side effect | The flag clears on some outcomes and stays set on the one nobody watched |
| Counters raised by hand in several places | A copy path forgets one, and two generations share a number |
| A create with no request ID | A retry after a lost reply makes a second row |

### Patterns to search for, per language

- **Rust:** a `Mutex<State>` holding several `bool`s; `Option<T>` meaning "being created"; `AtomicBool` flags; a `HashMap<Id, Instant>` of deadlines beside another clock for the same thing; a `thread_local!` single slot; a status `String`; a `match` on an error's message; a `resume` or `cancel` with no caller. Already explicit: an enum with an exhaustive `match`, a consuming builder, a `Drop` guard.
- **TypeScript and React:** several `useState` hooks for one dialog or flow; a `useRef` that mirrors state; `submitted`, `pending`, `busy` or `held` flags cleared by watching something else; module-level variables; `setTimeout` or `setInterval` that gates an action; a `Map` of requests by ID; an ID made from content; a class with many state fields; a reconnect counter one path forgets to raise; a request with no request ID.
- **Python:** status strings in raw SQL with scattered `UPDATE … SET status`; an app that writes a row another app owns; attributes set to `None` until a later call fills them.
- **Go:** a struct with several `bool` fields under one `sync.Mutex`; a `status string` field; a goroutine whose phase is a channel that may or may not be closed.
- **SQL:** a status column with `CHECK (col IN (…))` and no rule for its moves; a value no writer reaches; a derived state recomputed per query; writers in several languages. Already explicit: a trigger that refuses moves not in a table.
- **Shell:** phase words saved to a file; marker, lock and resume files; a step that changes files before it saves its phase; a list of phases kept only in a comment.

A seed search finds the files to read first; it never replaces reading them:

```sh
git grep -nE 'state|status|phase|pending|inFlight|in_flight|closing|closed|ready|retry|attempt|resume|marker|lock|Option<|null|undefined|enum'
```

## Checking one change

Run this on every change that adds state kept between calls, as part of ordinary review, because a machine caught when it is written costs one comment and one found later costs a scan. It needs no approval.

- A new flag or optional field beside an existing phase: make it part of the phase instead.
- A second writer of a status column or a phase field: route it through the one move function or trigger.
- A new state or move with no test: add the tests in § Converting one machine, step 7.
- A new status column: give it the form the repo's `AGENTS.md` records for columns, such as form C below. When it records none, ask the user, because the form is a repo-wide choice.

## Scanning a code base

A scan reads the whole code base, or the areas the user names, and writes one file per segment, a merged ranked list, the candidate forms, and proposed conversions. It changes no code.

### What to ask the user first

Ask these in one message, each with its default, because each answer changes the plan and a wrong guess costs a rerun:

1. **Scope.** The whole repo or some areas, and which folders are third-party, generated or leftovers. Default: every tracked source file outside `vendor/`, generated code and binaries.
2. **What may run.** Whether tests may run. When they may, an open risk can be proved with a failing test. Default: read only.
3. **Where the output goes,** and whether the tracker may be edited or only a log folder written. Default: a new log folder in the project's tracker, and no tracker edit beyond it.
4. **What counts as worst in this product,** such as data sent to a device, money, stored data that cannot be rebuilt, or security. This orders the ranking inside each harm class.
5. **Which changes need the user's word first,** such as device output, saved formats, moves across an app boundary and migrations.
6. **The scale:** one agent, or a lead with scanners. Default: from the size, as steps 1 and 2 of § The steps say.
7. **The explicit form,** if the user has already chosen one. Default: show the options on real code first (§ The forms) and let the user choose.

### The steps

1. **Inventory.** List the tracked files with `git ls-files`. Sort each into source, test, document, binary or third-party. Count source lines per area. Note folders that hold files on disk but nothing tracked. Leave those folders out, because nothing in them ships.
2. **Split.** Below about 30,000 source lines in all, one agent scans everything with this page's checklists, because a split costs more than it saves. Above that, put every source file in exactly one segment of about 20,000 to 30,000 lines or about 200 files, following owner boundaries: one app or package per segment where it fits. Save the split as a script and one file list per segment, so the coverage check in step 6 has something exact to compare against. Name who owns each crossing: the segment that holds most of a machine reports it.
3. **Read the rules.** Read the root and each area's `AGENTS.md`, `CLAUDE.md` and READMEs. Note every rule that names a state or an order, such as "a write is never repeated", because those rules name the machines the code must keep.
4. **Brief.** Write one shared scanner brief, as § The scanner brief shows, and a short prompt per segment. The shared brief keeps every result in one format and the hard limits in one place. The segment prompt holds its file lists, the docs to read first, the hot spots where state is kept between calls, its crossing rule, the domain stakes ("output to a device counts as wrong data"), its output path and its ID prefix.
5. **Scan.** Start every scanner in one message, so they run side by side. Each runs the seed search, then reads every file in its list, then follows every write of each state it finds. A machine is read in full only when every place that changes its state has been seen.
6. **Coverage gate.** Before any other check, read each scanner's three coverage lists: read in full, skimmed, not opened. Any file that can hold state between calls and was only searched goes back to its scanner with an exact list of files to read. In practice more than half the scanners searched large files instead of reading them, and the second pass found some of the highest-ranked machines.
7. **Check.** The lead checks the fifteen machines with the worst harm class as the scanners report it, and at least three per segment, as § How the lead checks a finding says. Send back what the lead cannot settle as a specific question, such as "who calls `resume`, and from which state?", because "recheck M3" gets the same answer again.
8. **Merge.** Join the same machine reported from two or three sides, and name the pairs kept apart on purpose, such as two ends of one protocol with separate state. Put each machine in a group from § Ranking, and give full entries to groups A to D. Count the already-explicit machines, and the ones among them that leak. Merge with a script over each finding's header line, not by hand, because a hand merge of hundreds of entries drops some without a trace. Add the rank numbers last.
9. **Forms.** Show the candidate forms on three real machines of different kinds, such as server memory, a UI flow and a database column, each with a short sketch and what it catches that today's code does not. End with a recommendation. The user chooses.
10. **Propose.** Group the conversions into rounds: first the open harms, each with a failing test; then the machines with recorded harm in servers and the database; then the UI; then a rule in `AGENTS.md`, so new machines start explicit. Give each a size and its tests. Mark the ones that need the user's word first. Write the leave list, § What to leave as it is, with a reason for each group.
11. **Index and hand over.** Write the question, the method, the short answer, the files, the questions nobody could answer, what was not read, and any rule a scanner broke.

**With one agent,** skip the shared brief (step 4) and the merge script (step 8), and keep the rest: the coverage lists, because they show what was only searched; and the checks of step 7, run on your own findings after the scan, reading each cited line again as if someone else wrote it. When group A holds anything, offer the user a second agent to check those findings, because a scanner that checks itself repeats its own mistakes.

Cite machines by ID everywhere until the end, and add ranks only from the final merged list, because ranks cited early change and every citation then needs a correction.

### The output

```text
<log folder>/
├── 00_index.md            # the question, the method, the short answer, the files, the handover
├── 10_<segment>.md …      # one file per scanner, as written; corrections go in 70, never here
├── 70_all-machines.md     # every machine, merged and ranked, each marked "checked by the lead" or "as the scanner reported"
├── 80_explicit-forms.md   # the candidate forms on three real machines, and the recommendation
└── 90_proposed-subtasks.md  # the conversions in rounds, the leave list, and the decisions that are the user's
```

### The scanner brief

A filled example. Copy it, and replace each `<…>`.

```markdown
# Scanner brief: find the implicit state machines in one segment of <product>

You are one of <N> scanners. A lead agent checks and merges the results, and <owner> reads
your file, so it must stand alone. This brief is all the context you have. Read it to the end,
then read the segment part of your prompt.

## The task
Research only. Find every implicit state machine in your segment, describe each one, and say
what could be improved. Write the result to the one file your prompt names.
<the definition, the signs and the "not a machine" list from this page>

## Where you work
- Code: <worktree path> at commit <hash>. Cite `path:line` at that commit.
- Read the root `AGENTS.md`, and each area's `AGENTS.md` and README, before you scan.
- Evidence of harm: `git log` with `--grep`, `-S`, `-G`, `-L` and `--follow`, `git blame`,
  the tests, warning comments, and the tracker at <path> (read only).
- Your file lists: <path>/seg-<NN>-src.txt and seg-<NN>-tests.txt.

## Hard limits
- Change no code and no tracker file. Write only your output file and your scratch folder.
- <What may run: "run no tests, builds or containers", or the commands the user allowed.>
- No git command that changes a repo. Start no agents and no terminals.
- If a permission prompt blocks you, stop and say so in your reply.

## How to scan
- Read every source file in your list, not a sample. Start from the seed search, but read
  each file: a file you only searched goes in the "skimmed" list.
- For each machine, follow every write of its state.
- A machine that crosses into another segment is reported by the segment that holds most of it.
- An already-explicit machine gets one line, so the count is honest. One with a leak is a machine.
- Do not invent harm. A risk you can show from the code is not harm that happened: call it a
  risk and say how it would happen. Take a harm class from what a commit body or a tracker
  item records, never from a commit's subject line alone.

## What your file contains
1. Summary: two to six lines.
2. One section per machine, numbered S<NN>-M<k>, opening with its header line and then the
   nine parts of the finding template.
3. Already explicit: one line each, with its path.
4. Crossings: one line each, naming the segment.
5. Files: read in full, skimmed, not opened (with the reason). Every file in your list appears
   in exactly one of the three.

## When you finish
Reply in under 15 lines: your file's path, the machine count, the already-explicit count,
your top three with their harm class, and what you could not read.
```

### The finding template

Every machine starts with one header line, so a script can merge the files, and then nine parts. The header line has eight fields, in this order:

```text
ID | name | where | states (count) | kept in | harm class | evidence (commit, tracker path, test, or "no record") | confidence
```

A filled example, from an imagined upload client:

````markdown
## S03-M2 Upload session

ID | S03-M2 | Upload session | `src/upload/session.ts:40-118` | 5 | browser memory | stuck state (risk) | no record | high

**What it controls.** One file upload, from the picker to the stored file.

**Where it lives.** `src/upload/session.ts:40-118` (`UploadSession`), `src/upload/retry.ts:12-30`.

**States.**
- Idle: `uploadId` is `null` and `isUploading` is false.
- Sending: `isUploading` is true.
- Retrying: `isUploading` is true and `retryCount > 0`.
- Done: `uploadId` is set and `isUploading` is false.
- Failed: `error` is set.

**Moves.** `start` sets `isUploading`; `onChunkAck` advances; `onError` sets `error` and calls
`retry`, which raises `retryCount`; `onComplete` sets `uploadId` and clears `isUploading`.

**Where the state is kept.** Four fields on the session object.

**Loose ends.**
- `retry` does not clear `error`, so a retry that succeeds ends with both `uploadId` and `error` set.
- `cancel` clears `isUploading` but not `retryCount`, so the next upload starts as Retrying.

**What goes wrong today because it is implicit.** No harm found in the history. A cancelled
upload followed by a new one reports "retrying" from its first chunk (`session.ts:77`).
Harm class: stuck state (risk)

**What could be improved.** One tagged union `Idle | Sending | Retrying | Done | Failed` and one
`step(state, event)` function (form A). Small: `session.ts` and `retry.ts`.

**Confidence.** High that it is a machine and that all writers were read. The server's side of
a cancelled upload was not read.
````

The nine parts, in order:

1. The name and what it controls, in one line.
2. Where it lives, as `path:line`.
3. The states, and how the code recognises each one.
4. The moves: each move, its trigger and the function that makes it.
5. Where the state is kept: memory, a column, a file, the browser, or several.
6. Loose ends: moves the code allows by accident, moves forbidden only by convention, flag combinations that mean nothing, and states with no way out.
7. What goes wrong today because it is implicit, with evidence: a commit hash and subject, a tracker path, a test, a warning comment. Or "no harm found" in those words. End with one line: `Harm class:` and one of `lost work or wrong data`, `stuck state`, `confusion for the next reader`, `no harm found`, followed by `(risk)` when the harm is shown from the code but never recorded.
8. The improvement: the form and its size, with the files it touches.
9. Confidence, and what was not read.

### How the lead checks a finding

Scanners' mistakes come back in the same confident voice as their findings, so the lead checks before anything is ranked:

- Open the cited lines, and confirm the code does what the claim says.
- Prove each "only", "never" and "nothing" with a search for every writer or caller, across every language and app, because those claims are the ones scanners get wrong:

  ```sh
  git grep -n '<state field>'            # every writer of the state
  git grep -n '\.resume('                # a move nobody calls
  git grep -n "'<status value>'"         # a state no writer reaches
  ```

- Read the body of each cited fix commit, not only its subject, with `git show -s --format='%h %ad %s%n%b' --date=short <hash>`, because a subject such as "fix lost lease" often turns out to be a refused request, not lost work.
- Check the status of each cited tracker item. An open item means the harm is open today.
- Trace across boundaries when the harm needs several segments, such as a browser's renewal through a route to the deadline it never reaches.
- Label each merged entry "checked by the lead", with what was checked, or "as the scanner reported", and add "not reproduced" when no test ran.
- Put corrections in the merged file, with the reason. Leave each scanner's file as written, so the reader can see what changed.

### Ranking

Rank by harm, never by how easy a fix is, because the easy ones are rarely the ones that lose data.

| Group | Meaning |
|---|---|
| A | Lost work or wrong data, open today |
| B | Lost work or wrong data, recorded and fixed, while the machine is still implicit |
| C | Stuck state, open today |
| D | Stuck state or a dropped action, fixed, while the machine is still implicit |
| E | Confusion for the next reader, with a named risk |
| F | Confusion for the next reader |
| G | No harm found |

- A fixed machine still ranks, because its shape lets the same harm back in.
- Inside groups A to D, order by the stakes the user named in § What to ask the user first: stored data and device output first, then edits, then everything else.
- "Open today" means the harm is shown in code or by an open tracker item, not that anyone saw it happen.
- Groups A to D get full entries in the merged file. Groups E to G get one table row each.

## The forms

Show these on the project's own code and let the user choose. The common choice is form A for state in memory, form C for database columns, and form B only for one owner's fixed sequence.

Whichever form is chosen, **a phase is written in one place.** An enum with a flag beside it, or with a second writer, has the same bugs as no enum.

### A. One type and one move function

The states are one enum or tagged union, and each state carries its own data. One function takes the state and an event and returns the next state or a refusal. Side effects every move needs, such as waking waiters, happen there once.

```rust
enum Upload {
    Idle,
    Sending { chunk: u32 },
    Retrying { chunk: u32, attempt: u8 },
    Done { id: UploadId },
    Failed { error: UploadError },
}

fn step(state: Upload, event: Event) -> Result<Upload, Refused> {
    use {Event::*, Upload::*};
    let event_name = event.name();
    // No wildcard on the state: a new state fails to compile until this match handles it.
    let next = match &state {
        Idle => match event { Start => Some(Sending { chunk: 0 }), _ => None },
        Sending { chunk } => match event {
            Ack => Some(Sending { chunk: chunk + 1 }),
            Error(_) => Some(Retrying { chunk: *chunk, attempt: 1 }),
            Complete(id) => Some(Done { id }),
            _ => None,
        },
        Retrying { chunk, attempt } => match event {
            Ack => Some(Sending { chunk: chunk + 1 }),
            Error(_) if *attempt < 3 => Some(Retrying { chunk: *chunk, attempt: attempt + 1 }),
            Error(error) => Some(Failed { error }),
            _ => None,
        },
        Done { .. } | Failed { .. } => None, // final states refuse every event
    };
    next.ok_or(Refused { state: state.name(), event: event_name })
}
```

```ts
type Upload =
  | { kind: "idle" }
  | { kind: "sending"; chunk: number }
  | { kind: "done"; id: string }
  | { kind: "failed"; error: Error };

function step(state: Upload, event: UploadEvent): Upload {
  switch (state.kind) {
    case "idle": if (event.type === "start") return { kind: "sending", chunk: 0 }; break;
    case "sending": /* … */ break;
    case "done": case "failed": break;
    default: { const unreachable: never = state; return unreachable; }
  }
  throw new RefusedMove(state.kind, event.type);
}
```

It catches: a combination of flags that means nothing cannot be written, a new state fails to compile until the outer `match` handles it, and a forbidden move is refused by name instead of happening quietly. Put no wildcard arm on the state, because a wildcard there lets a new state compile unhandled. The wildcard arms on the event are refusals, never a silent "stay where you are", because a silent arm hides the move the code should not make.

### B. A typed state per stage (typestate)

Each state is its own type, and a move consumes the old value and returns the new one. A move that is not allowed has no method, so it cannot be written.

```rust
struct Request<S> { body: Vec<u8>, state: S }
struct Unsigned;
struct Signed { signature: Signature }

impl Request<Unsigned> {
    fn sign(self, key: &Key) -> Request<Signed> { /* … */ }
}
impl Request<Signed> {
    fn send(self, client: &Client) -> Result<Response, SendError> { /* … */ }
}
```

It fits only a value one owner carries through fixed steps: builders, loaders, a guard whose `Drop` releases something. It does not fit a value shared through an `Arc`, or a TypeScript object, where nothing stops code from keeping and using the old value.

### C. A table of allowed moves

The moves are data, as rows of (from, to), and one function checks them. In SQL that is a trigger that refuses any move the table does not list, including the first state an insert writes. It costs one migration and catches writers in every language. A caller changes only where it made a move the table refuses, or where it guarded a move with `WHERE status = …` and skipped the row silently. Decide per writer: keep the guard where skipping is expected, such as a race two workers can lose, and drop it where a skipped row is a mistake, so the trigger refuses it loudly.

```sql
CREATE TABLE state_moves (
  machine    text NOT NULL,           -- '<table>.<column>'
  from_state text NOT NULL,           -- '(new)' for the first state an INSERT may write
  to_state   text NOT NULL,
  PRIMARY KEY (machine, from_state, to_state)
);

-- One function for every column: the trigger passes the column's name.
CREATE FUNCTION refuse_unlisted_move() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  v_machine text := TG_TABLE_NAME || '.' || TG_ARGV[0];
  v_from    text := CASE TG_OP WHEN 'INSERT' THEN '(new)' ELSE to_jsonb(OLD) ->> TG_ARGV[0] END;
  v_to      text := to_jsonb(NEW) ->> TG_ARGV[0];
BEGIN
  IF v_from IS DISTINCT FROM v_to AND NOT EXISTS (
       SELECT 1 FROM state_moves
       WHERE machine = v_machine AND from_state = v_from AND to_state = v_to) THEN
    RAISE EXCEPTION '% may not move from % to %', v_machine, v_from, v_to;
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER uploads_status_moves BEFORE INSERT OR UPDATE OF status ON uploads
  FOR EACH ROW EXECUTE FUNCTION refuse_unlisted_move('status');

INSERT INTO state_moves VALUES
  ('uploads.status', '(new)',   'pending'),
  ('uploads.status', 'pending', 'sending'),
  ('uploads.status', 'sending', 'done'),
  ('uploads.status', 'sending', 'failed');
```

Build the shared table and the one trigger function first, because each later column then costs one `INSERT` per move and one `CREATE TRIGGER`. A sweep that updates many rows, such as a job reaper, filters on the states it may move from, because one refused row fails the whole statement.

### Scripts

A script's form A is a `phase_of` function that works out the phase from the facts on disk and refuses a mismatch by name, one `case` over that phase with a refusal for any other word, and a `save_phase` that refuses a word not on the list:

```bash
die() { echo "$*" >&2; exit 1; }
PHASES=(none prepared applied done)
save_phase() { [[ " ${PHASES[*]} " == *" $1 "* ]] || die "unknown phase '$1'"; printf '%s\n' "$1" > "$PHASE_FILE"; }
phase_of() {
  local saved; saved=$(cat "$PHASE_FILE" 2>/dev/null || echo none)
  if [[ $saved == prepared && ! -d $WORK_DIR ]]; then
    echo "the phase file says prepared, but $WORK_DIR is missing" >&2; return 1
  fi
  echo "$saved"
}

while :; do
  phase=$(phase_of) || exit 1          # a die inside $(…) leaves only the subshell, so check here
  case $phase in
    none)     prepare || exit 1; save_phase prepared ;;
    prepared) apply   || exit 1; save_phase applied ;;
    applied)  finish  || exit 1; save_phase done ;;
    done)     break ;;
    *)        die "unknown phase '$phase'" ;;
  esac
done
```

Save each phase after the step it names, so a crash between the two repeats the step instead of skipping it. Make each step safe to repeat. When one cannot be, make `phase_of` check the files the step leaves and refuse a mismatch by name, because the next run must recognise where the crash left it.

## Converting one machine

1. **Name the states,** each with the data it carries.
2. **List every writer** of the state: every language, every app, earlier migrations and scripts. A refusal of a move the code makes today breaks production, so the list must be complete before anything refuses.
3. **Write the failing test first.** It must fail on today's code. If it passes, the scan was wrong about this machine: record that and change nothing.
4. **Write the move function or the trigger,** in the form the user chose.
5. **Route every writer through it,** and delete the moves nobody calls.
6. **Remove every flag that sat beside the phase,** because a flag left behind becomes the next leak. Remove a state no writer reaches as well, because a reader takes a listed state as one the code makes. For a column, first check that no row holds it; when rows may hold it, ask first, as step 9 says.
7. **Write the tests for the machine:**
   - every allowed move passes;
   - at least one forbidden move is refused, by name;
   - every state that is not final has a way out;
   - the regression tests of earlier fixes to this machine still pass.

   For a database column, run the allowed and the refused move from each writer's language, because each language's driver reports the trigger's refusal its own way and a writer that swallows it hides the refusal. Put the tests where `14_tests-and-suites.md` § Where tests live says. A database test runs on a server its run starts (`14_tests-and-suites.md` § Database suites).
8. **Commit one machine at a time,** so each can be reviewed and reverted alone. Land both sides of a protocol together, because one side alone breaks the other.
9. **Ask first** before a conversion that changes output sent to a device, a saved format, a migration of live data, or a write that moves across an app boundary, because those cannot be undone by a revert.

## What to leave as it is

Not every machine earns a conversion. Leave these, with the reason written in the leave list:

- one gesture, one request or one dialog, inside one file;
- a scheduler or queue with one writer;
- per-call meters, slots and caches;
- loaders and exports that fail closed;
- states worked out on read, with nothing stored;
- UI that follows the browser's own life cycle;
- leases, sessions and markers with one writer and tests;
- health and process records with one owner;
- a case where nothing reads the missing half.

## The rule in AGENTS.md

A scan's last round adds a rule to the repo's `AGENTS.md`, so new machines start explicit. A filled example, for a repo that chose form A in memory and form C for columns:

```markdown
- Name a new state machine's states in one type and make every move in one function, because a
  phase spread over flags passes every single-call test and fails on an order nobody wrote down.
  A database status column gets a row per allowed move in `state_moves` and the move trigger.
  A flag or optional field is not a phase: when it would say which phase a thing is in, add the
  state to the type instead. A reviewer checks for a new flag beside a phase, a second writer of
  a status column, and a move with no test.
```

## Cost and scale

One measured scan split a large code base into ten segments of 21,000 to 61,000 source lines, larger than step 2 advises, and ran twelve agents: ten scanners at high effort, one helper that extracted the findings, and the lead. It took about 50 minutes from the first read to the report, and that is a heavy spend. More than half its scanners searched their largest files instead of reading them, which is why step 2 sizes segments smaller and step 6 gates on coverage. One agent with this page's checklists is enough below about 30,000 lines. Raise the scanner count only with the size, and tell the user the cost before the scan starts, because the user owns that budget.
