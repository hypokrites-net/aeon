# The ledger

[Manual](README.md)

## Contents

- [`aeon ledger --json FILE`](#aeon-ledger---json-file)
- [`aeon ledger build`](#aeon-ledger-build---root-dir)
  - [Runs from the event log](#runs-from-the-event-log)
  - [Reporting a landing or rejection](#landed-or-rejected-the-one-call-of-a-dispatcher)
- [`aeon ledger cost --json`](#aeon-ledger-cost---json---root-dir)
- [`aeon ledger survival`](#aeon-ledger-survival---root-dir---repo-dir---budget-secs)
- [`aeon ledger audit`](#aeon-ledger-audit---root-dir---prev-db---out-file)
- [`aeon ledger nightly`](#aeon-ledger-nightly---root-dir---repo-dir---repos-under-dir---budget-secs---older-than-days)
- [`aeon ledger archive`](#aeon-ledger-archive---root-dir---older-than-days---dry-run)
- [`aeon ledger verify`](#aeon-ledger-verify---json---root-dir---head-numberhash---anchors-file-)
  - [Lines from outside the chain](#lines-from-outside-the-chain)
- [`aeon ledger anchor`](#aeon-ledger-anchor)
- [`aeon ledger report`](#aeon-ledger-report---json---root-dir)

## `aeon ledger --json FILE`

Read one JSONL ledger file. `runs` maps run IDs to the available
`start`, `end`, `verdict` and `outcome` records. Task events use the same
start and end slots. Corrections replace named end fields in file order.
For interrupted runs they update the start or supply an end if they set exit.

`probes` maps each full agent name to series grouped by window and
`resets_at`. The last item in each `readings` array is the latest by
`observed_at` (falling back to `ts`). Undated readings come first.
`balances` holds dollar readings per agent in file order.
`malformed` counts invalid records including lines over 1 MiB, and
`unknown` counts unsupported events. Both are skipped.

In Rust, use `aeon::ledger::read` for one snapshot or append successive
manifests to `aeon::ledger::Replay` before calling `finish`.

A target (`aeon target`, `aeon apply`) is a record of the kind `target` with `agent`,
`ends` and `use` or `clear`, `why`, `by`, and `way`: `local` from the account the
state dir belongs to, or `signed` with the whole `envelope` it came in. It is what
somebody wants and never a reading: when a week ends early because a reset will be
pressed, the readings of that week stay as the provider gave them, and only what pace
counts to moves ([another date than the reset](usage.md#another-date-than-the-reset-aeon-target)).
`aeon record event` does not take one.

## `aeon ledger build [--root DIR]`

Write the transaction database `ROOT/records.db` (SQLite, bundled through
rusqlite) from `ROOT/records/*.jsonl` and from the runs in Aeon's own event
log, `ROOT/events.jsonl`; ROOT defaults to the state dir. The JSONL files are
the ledger, the database is made from them: each build replaces it, and two
builds hold identical rows. Before you delete `records.db`, know that plan
readings taken from the agents' own files are only there; a build carries them
over from the old file. Everything else comes back with the next build. It
prints record, row and skip counts.

Imported: `start` into `dispatch` and `run`; `end` into `run` (end, exit,
duration, tokens in/out) and `output` (files, lines); `verdict` into `review`
(one row per verdict, reasons as findings JSON); `outcome` into `output`
status, `run.fix_round`, the last review's `undo_caught`, and `landing` when
landed; Claude `task-start`/`task-end` into `orchestration`. `survival` and
`price` and `task_cost` are filled by the cost step below; `survival` is
created empty for a later step. Every other record (probes,
balances, notes, corrections, lines without `run_id`, malformed or duplicate
lines) becomes a `skip` row with file, line and reason; every record that
became a row has a `src` row (file, line). `aeon::ledger::db`
exposes `build` and `import`.

Each build then prices the ledger (`aeon::ledger::cost`). A run's
`usd`/`usd_source` is exact when its `end` record carries `usd` or
`cost_usd` (`usd_source` then the record's own when it names one, e.g.
`openrouter:generation` from a dispatcher that reads each OpenRouter
generation's cost, failed runs included; a
record whose `usd_source` is `unknown` has no exact cost); otherwise tokens × the agent's per-token price from
`ROOT/config/plans.md` (`$X in / $Y out per 1M`, or `$Z per 1M in + 1M out`
split by the market's in:out ratio, `$0` for free tiers) as
`estimated:plan`; otherwise tokens × the daily market average from
`ROOT/market/prices.json` as `estimated:market` (subscriptions such as
Claude and Codex); otherwise NULL, `unknown`. Input is priced in two parts: fresh input (`tokens.fresh_in`) at the full input rate and cached reads (`tokens.in` - `fresh_in`) at the cache-read rate, which is the `cache_read` $ per token in market/prices.json when given, else 0.1 × the input rate (`cost::CACHE_READ_FRACTION`); a run with no `fresh_in` counts all input as fresh. The ledger report and the hourly value price market $ per line the same way, so both sides of value are counted alike. Agent names go through one alias table (`names::agent_name`: case ignored, `Grok CLI` = `Grok`, `DeepSeek` = `DeepSeek-OR`) in ledger cost (plan lookup), the ledger report, profile and the reports. Claude orchestration rows are
priced at the market average, or, when only their duration is known, by the
hour of the monthly plan in `config/plans.md`; without such a plan their cost
is unknown. It is split equally over the tasks they
`serve` (their own task when they serve none). `price` gets each plan row
(monthly `plan_usd`, the source column's date) and daily `market` rows from
`market/data/history.jsonl` and `market/prices.json`. `task_cost`
holds per task: runs, run usd, failed attempts and their usd, fix rounds,
orchestration share, unknown runs, and true cost = runs + failed attempts +
orchestration share; the task costs sum to the ledger total.

State files: market/prices.json, config/plans.md,
config/models.json, config/off.json, task rows and bench result.json files
are read only as regular files of at most 16 MiB of UTF-8
(`bounded::STATE_MAX`), market JSONL files at most 256 MiB
(`bounded::JSONL_MAX`). A larger, non-regular or non-UTF-8 file is treated as
unreadable (as if absent where the reader allows that), never truncated.
The ledger itself, `records/*.jsonl`, may be of any size; a file of more than
256 MiB is not archived. When a file of the ledger cannot be read, a command
that needs it says so and stops, as figures without it would be wrong.

### Runs from the event log

`aeon run`, `aeon event` and the live view add the runs of `events.jsonl` to
`records.db` as they happen, from where the last pass stopped; no build is
needed. The position is kept inside `records.db`, so a second copy of the
database beside the same log fills itself. One Aeon writes at a time
(`records.lock` beside the database); another one leaves the work to it.

| Event | Rows |
| --- | --- |
| `TASK_STATE_*`, `logs`, `change`, `result` | `dispatch` (agent, model, task, project, sent), `run` (start, end, exit, duration, tokens, model, effort), `output` (files, lines, log folder, `exit=N` or `failed`) |
| `change.merged` | `output.status` `landed`, `landing`, `review` |
| `change.abandoned` | `output.status` `rejected` or `superseded`, `review` |
| `change.reviewed`, `testcaserun.finished` | `review` |

A run started more than once under one run ID is one row: its first start, its
last end, and the time worked in all of them. `output.decided` is when the
status was decided, and for a landing, like `landing.ts`, when it landed. A run
that is also in the imported records appears once
and keeps the records' values; the events only fill what is missing, and a
later outcome event replaces an earlier recorded outcome. What no event says
stays empty: a run without an outcome event has no landing and no review. An
outcome sent without `--run-id` is kept as `task:ID`, as nothing says which run
it meant. `aeon history` and the reports replay the same runs, so they agree
with the tables. `PRAGMA user_version` is the version of these tables; a
database from a newer Aeon is left alone.

### Landed or rejected: the one call of a dispatcher

When a task lands:

```sh
aeon event change.merged --task ID::PROJECT --run-id RUN-ID --repo REPO --commit SHA --added N --removed N
```

When it is rejected (or `--reason superseded`):

```sh
aeon event change.abandoned --task ID::PROJECT --run-id RUN-ID --reason rejected
```

RUN-ID is the one given to `aeon run`. Optional on both: `--agent`, `--model`,
`--effort`, `--test-lines N`, `--code-lines N` and `--cost USD` (the exact
cost of the run), and also:

- `--title TEXT`: what the run is called, up to 500 characters. The first name
  that was said of a run stays, so one given to `aeon run --title` is not
  changed by this.
- `--reviewer NAME`: who reviewed the work. It is shown as `reviewed by NAME`
  and is only text: it gives nobody a right to
  [decide](identities.md#who-decides-identities-and-signatures).
- `--at TIME`, for `change.merged` only: when it landed, if you report it later,
  as in `--at 2026-12-24T09:30:00+01:00`. The run counts for the day it landed
  on, and its details show when that was reported too. A time later than now, or
  before the end that is recorded of the run, is refused with exit code 2.

Said again without `--reviewer` or `--at`, a landing keeps the ones it has, unless
it names another commit.

The event goes to the log first and from there to the tables. An Aeon from before
these three options reads such events, but puts neither names nor reviewers nor
times of `--at` into the tables; `aeon ledger build` of a newer one does.

## `aeon ledger cost --json [--root DIR]`

Rebuild `ROOT/records.db` as above and print `total_usd`, `runs_usd`,
`orchestration_usd` and one `tasks` row per task (see the skill's
json.md, `ledger cost`). Like `ledger build`, it keeps the old file's
survival rows and landing splits.

## `aeon ledger survival [--root DIR] [--repo DIR]... [--budget SECS]`

Run after `ledger build` (nightly). For every `landing` row with a commit it
finds the repo (the row's `repo` if that is a directory, else a lookup in the
commit index of the `--repo DIR`s: tables `repo_index` (repo, head) and
`repo_commit` (commit_id, repo), one `git rev-list --all` per repo, rebuilt
only when that repo's HEAD moved; a row's `repo` name picks among several
hits, else `--repo` order), writes back the repo path and full commit id (so
later runs skip the search), and replaces `lines_added`, `lines_removed`,
`test_lines` and `code_lines` with git's numbers (`git show --numstat -M`
against the first parent; renames count under the new path). `test_lines`
and `code_lines` are the added lines by path rule: a file under a `tests`,
`test`, `__tests__`, `spec` or `fixtures` directory, or named `test_*`,
`*_test.*`, `*_spec.*`, `*.test.*` or `*.spec.*` is test; everything else is
code. Only source paths are counted or blamed: files under `logs/`,
`brief/`, `ledger/`, `target/` or `node_modules/` (any level), `*.log`,
`*.jsonl`, `*.db`, binaries (numstat `-`; for blame, files `git grep -I`
calls binary) and files over 1 MB are left out; their added + removed lines
go to the landing's `skipped` column.

`--budget SECS` (default 1200) is a time budget: when it is spent the run
stops cleanly after committing what it did (each landing is its own
transaction) and the rest waits for the next run. Progress (each repo
indexed, each repo worked on) goes to stderr; the summary line adds repos
indexed and landings left for the next run.

It then adds one `survival` row per commit and check date at landing and 7,
30 and 90 days after the commit date (UTC): `lines_alive` counts the lines
of the whole tree at that date's newest first-parent HEAD commit (the commit
itself at day 0) that `git blame -M -C -C` attributes to the commit, so
moved and copied lines stay alive; the added columns `days`, `test_alive`
and `code_alive` split it. The run is incremental: a stored (commit, check
date) is never redone and a date after today waits. It prints landings,
unresolved commits, checks added and checks pending. Survival rows are
derived from git, not the jsonl: `ledger build` (and `ledger cost`) carries
them, and the landing splits survival filled, over from the old records.db, so
nightly runs stay incremental; after deleting records.db the next run
recomputes the same counts. `aeon::ledger::survival` exposes `split`
and `is_test`.

## `aeon ledger audit [--root DIR] [--prev DB] [--out FILE]`

Compares the `survival` rows of `ROOT/records.db` with an older copy (`--prev`,
last night's; missing or unreadable = none) and prints one line per flag:
`rise:` a (commit, check date) whose alive count went up since the old copy;
`drop:` a commit losing more than 50% of its alive lines between consecutive
checks (by days 0, 7, 30, 90); `unresolved:` a landing with a commit id but no
survival row that `ledger survival` tried and could not find (kept in the
`survival_attempt` table). Landings survival has not reached yet (a run
stopped by `--budget`) are not flags: they are counted on a `pending: N` line
before the result, and so are the runs whose records name no agent, on a
`no agent: N` line. The last line is `RESULT: OK` or `RESULT: FLAGS n`; `--out`
also writes the lines to a file. Flags exit 0; a database that cannot be read
prints `RESULT: ERROR ...` and exits 1.

## `aeon ledger nightly [--root DIR] [--repo DIR]... [--repos-under DIR]... [--budget SECS] [--older-than DAYS]`

The whole nightly run in one command. It
writes `ROOT/logs/ledger-survival/<day>/` (day in UTC): (a) `prev.db`, a copy
of the current records.db (a rerun the same day keeps the first copy; the
copies of earlier days are removed); (b)
`ledger build` with costs, survival rows and landing splits carried over
(`build.log`); (c) `ledger survival` with the repos given, `--budget` default
1200 s, leaving the rest pending (`survival.log`); (d) the audit against
prev.db (`audit.txt`); (e) `ledger archive` with `--older-than` (default 14)
(`archive.log`). `--repos-under DIR` adds DIR and each immediate subdirectory
holding `.git`. It prints one line per step, up to 50 flags and
`RESULT: OK|FLAGS n`; a failed step prints `RESULT: ERROR <step>: ...` and
exits 1.

## `aeon ledger archive [--root DIR] [--older-than DAYS] [--dry-run]`

Keeps the live logs small without losing anything.

- **Ledger.** A dated `ROOT/records/YYYY-MM-DD.jsonl` is closed when it is not
  the newest dated file and its month is over (UTC); undated files, such as
  the `records.jsonl` that `aeon record` appends to, are never archived. A closed file is archived
  only if every record (non-empty line) is in `records.db` as a `src` row
  (file and line of a record that became a row) or a `skip` row, so run
  `ledger build` first. It is appended as one gzip member, named after the
  file, to `records/archive/<YYYY-MM>.jsonl.gz`. The archive is then re-read
  from disk and the original is removed only if exactly one member of that
  name holds the same sha256 and record count. `records/archive/MANIFEST.json`
  lists file, archive, records, bytes, sha256, archived_at and db_rows.
- **Task logs.** Each `ROOT/logs/<YYYY-MM-DD>/` older than `--older-than` days
  (default 14) goes into `logs/archive/<day>.tar.gz`, with
  `logs/archive/<day>.index.json` listing every file's path
  (`logs/<day>/...`), size and sha256.
  A live file is removed only when the archive re-read from disk matches the
  index entry for entry and the file's sha256 matches; changed or new files
  stay. A rerun finishes a day whose archive exists but whose files remain.
- `--dry-run` writes nothing and prints what would move and the bytes saved.
- `ledger build` and `ledger cost`, the history, strikes, identities and hosts
  read `records/archive/*.jsonl.gz` as well as the live files. A live file that
  begins with the text of a member of the same name stands for it; when they
  differ, the read stops with `conflicting copies`.

`aeon ledger archive --extract logs/<day>/PATH [--root DIR]` restores one
archived log file to its place, checked against the index; it never
overwrites and refuses paths outside `logs/`. Compression is flate2 and tar
(MIT/Apache-2.0). `aeon::ledger::archive` exposes `run`,
`extract`, `records` (every ledger file, live or archived), `members`,
`tar_entries` and `sha256`.

Archiving moves files that the ledger's chain has sealed and changes none of
them: `aeon ledger verify` finds them in the archive. When
[lines](#lines-from-outside-the-chain) wait for their seal, a record that seals
them is written first; when that cannot be done no file of records is packed, and
the reason is printed. `records.jsonl` and `events.jsonl`, where the chain itself
stands, are never archived.

## `aeon ledger verify [--json] [--root DIR] [--head NUMBER:HASH] [--anchors FILE|-]...`

Every record that Aeon writes has a number, the SHA-256 of the record before
it and its own: one chain for the state dir, through `events.jsonl` and
`records/*.jsonl` (the form is in
[docs/PROTOCOL.md](../PROTOCOL.md#the-ledgers-chain)). There is nothing to
set up. `verify` reads all of it, changes nothing, and says that it is whole,
or the first place that is wrong and how:

| Word | |
| --- | --- |
| `changed` | what a record or an older, sealed file says is not what it said |
| `missing` | numbers are not there, or a sealed file is gone |
| `inserted` | a line stands there that no record of the chain knows, or a number stands twice |
| `out of order` | a record stands after a higher number |
| `cut at the end` | `chain.json`, `records.db` or the head you gave knows a later record |
| `cut off` | an [outside note](#aeon-ledger-anchor) names a record that is no longer there |
| `rewritten` | an outside note has another hash for a number: the chain was made anew since the number that is given, or later |
| `replaced` | the place was set up for another ledger than the one that is there now |

| Exit code | |
| --- | --- |
| 0 | whole, or nothing is recorded yet. [Lines from outside the chain](#lines-from-outside-the-chain) that a record has sealed, or that came less than a minute ago, are told and change nothing |
| 1 | not checked: a file cannot be read, also one given with `--anchors`, or records have a hash method that this Aeon does not know |
| 2 | a wrong command line, or no folder where `--root` says |
| 3 | broken |
| 4 | whole, but have a look: a line from outside the chain that no record has sealed, a fork that is not joined yet, refused signatures, a `records.db` that says something else, or an outside place that lost notes. A place that is away is only a warning |

With `--json`, `state` has one word. A file given with `--anchors` that cannot be
read makes the exit code 1 with any of them but `broken`:

| `state` | Exit code | |
| --- | --- | --- |
| `whole` | 0 or 4 | every record is there as it was written. It is this word also when lines from outside the chain are all sealed: a change of them would show like one of a record, so there is nothing to look at. `outside` counts them |
| `none` | 0 or 4 | nothing is recorded yet |
| `outside` | 4 | a line from outside the chain is not sealed |
| `forked` | 4 | a fork is not joined yet |
| `unchecked` | 1 | a file of the ledger cannot be read, or records have a hash method that this Aeon does not know |
| `broken` | 3 | the first place that is wrong is in `first` |

- **Nothing is refused.** When something is wrong, the next record comes
  behind a `break` record that names it. The chain stays broken from then on,
  also when the file is put right again: every report, rating and cost
  document says so in `chain`, and the live view on a line of its own.
- **An older Aeon**, or another program, that writes into the same folder is
  told ([below](#lines-from-outside-the-chain)). Its lines count as before.
- **From before.** The first record of the chain holds the length and hash of
  every file that was there, as it was. Nothing is rewritten, and nothing can
  be said about the time before.
- **Half a line** from a write that was cut off is kept, named, and is no
  record. It is no sign of a change.
- **`no agent: N`** counts the runs whose records name none. That is no fault
  of the chain and changes no exit code; `aeon strike --list` names them.
- **`N records with no host`** do not name the computer they were made on: those from before Aeon knew hosts, or from an older Aeon. No fault
  either ([`aeon host`](hosts.md#aeon-host)).
- **Signatures**, once anybody signs: `signatures` counts the good ones, the
  results and decisions without one, and lists those that are refused, with the
  reason. `signed by NAME` names each key with its fingerprint, how many records
  it signed and the last; a key that no identity here has is told with
  `no name known`, as its signatures can't be checked ([who decides](identities.md#who-decides-identities-and-signatures)).
- **`records.db`** is only an index. `verify` makes it again in memory from
  the lines it says it has read and compares; `aeon ledger build` puts it
  right. What is measured in Git, prices, and plan readings taken from the
  agents' own files are in the index only.
- The flags that a policy raises stay in the logs of their run, which are no
  part of the chain.

What the chain cannot show by itself:

- An end that was cut off, once `chain.json` and `records.db` are gone or were
  changed too.
- A chain that somebody made anew from some record on. It has no secret: who
  can write the folder can also compute hashes. Only a head that is kept where
  they cannot write shows it.
- Who wrote a record, and whether what it says was ever true.

So keep the head elsewhere. `aeon ledger anchor` (below) does it by itself.
By hand, `aeon ledger head` prints `NUMBER:HASH` on one
line, in this form for good, and `aeon ledger verify --head NUMBER:HASH`
compares, also when more was written since. `aeon ledger head --json` gives number,
hash, method, chain and state. It exits 1 when there is no chain yet.

Keep the state dir on a disk of this machine. A folder that a program syncs
between machines, and one that Windows and WSL write at the same time, have no
lock that both see. Two records that got the same number behind the same record
are a **fork**: both are kept and count, the next record joins them, and
`verify` says "whole, forked at N and joined at M". An older copy that comes
back is told as broken. Where a folder cannot be
locked at all, records are written without a number and say why. On Windows an
app from a package can see its own copy of some of the files and the common
one of others (see [state dir](settings.md#state-dir-and-aeon-record)); it then
writes without a number too, and `verify` in it says that it cannot check.

### Lines from outside the chain

An older Aeon, or another program, may add lines or whole files to the same
folder. They are not written through the chain, so nothing shows a change of
them until the next record of Aeon: that one comes behind a record that seals
them, which holds the hash of their bytes. `verify` tells these kinds:

- **Sealed.** One line says how many there are, in how many files and since when
  they are sealed. `verify` compares each seal with what stands in the file now.
  These lines are no fault and stay in this count for good.
- **In doubt.** Where a seal does not fit, the chain is broken, with the word
  `changed` or `missing`: a sealed line was changed, went or was written on. The
  lines that it speaks of do not count as sealed, and neither do those whose
  seal this Aeon cannot check.
- **Not sealed.** This is the warning: how many, with the file and line of the
  first and the reason. Look for an older Aeon that still runs, or for what
  keeps Aeon from writing to the chain, which the line then says itself.
- **New.** In its first minute a line only waits for the next record and is no
  alarm. It counts as new while its file was changed less than a minute ago,
  unless the line names a time of its own that is older and comes after the last
  record, or the live view saw it a minute ago. So `verify` alone can take a line
  that names no time for new as long as other lines keep coming to its file. A
  file that is put there with an older date, as some programs copy it, is told at
  once.

`verify` reads everything each time. The live view and the next record read only
what was added since, and everything when a file changed in another way. A change
that keeps the length of one of Aeon's own files, made together with a line that
another program adds, is what they can miss and `verify` finds. A packed file that
is changed or gone shows in the live view, and not to the next record.

The live view warns of lines that are not sealed, of a break, a fork that is not
joined or a sealed line that was changed, and when the chain cannot be checked. The
sealed ones stand only with the ledger: on its page (`d`) in the classic view, and
in the details of a host in the panels.

## `aeon ledger anchor`

Outside notes: the number and hash of the last record, in a file that lies
where you choose, such as another disk, a shared folder of a server, the
folder of a private repository or a synced folder.

```sh
aeon ledger anchor add NAME FILE [--every 10m|1h|1d] [--root DIR]
aeon ledger anchor list [--json] [--root DIR]
aeon ledger anchor remove NAME [--root DIR]
aeon ledger anchor now [NAME] [--root DIR]
aeon ledger anchor print [--root DIR]
```

`add` makes FILE, or takes one that has such notes already (several ledgers may
share one), and notes the head at once. From then on a line is added after a
record was written, at most once an hour for each place, or as `--every` says
(1m to 366d). When nothing was recorded, nothing is added. `now` adds a line at
once, and exits 1 when a place did not take it. `remove` leaves FILE as it is.

Aeon only adds one line of about 220 bytes to FILE. It opens no network
connection and starts no program: a repository is committed and pushed, and a
folder synced, by your own means. `print` writes the line to standard output
for any other way. The line holds a random ID of the ledger, a number, a hash
and the time, and no path or name (the form is in
[docs/PROTOCOL.md](../PROTOCOL.md#outside-notes)).

Folders that your [settings](settings.md#every-setting) name as `notes` are
places too, called `notes`, `notes-2` and so on: each gets a file
`aeon-ledger-1a2b3c4d.jsonl`, with the first characters of the ledger's ID, and a
line an hour. Only your own account writes there, and only for the ledger that
your settings mean. Taken out of the settings, the place is no longer written to.

A place never keeps a record waiting. When it is away, full, slow or refused,
the record is written all the same, `list` and `verify` say what failed, and it
is tried again with a record that comes 5 minutes later or more. A command may
take up to 2 s longer at its end while a line is on its way. A FILE that is gone
is not made again, as its disk may only be away: `remove` the place and `add` it
again when that is what you want.

`aeon ledger verify` compares every note with the chain, and says how old the
newest one is. `--anchors FILE` compares with a file that is not set up, such
as a copy from a server, and `--anchors -` with standard input. Notes of other
ledgers are passed over and counted. Half a line, and a place that went
backwards or lost lines it had, are named.

What stays open:

- Who can write the ledger and the outside place can change both. The strong
  form is a place that only takes additions: a repository whose history is
  kept elsewhere, or a server account that can add to a file and not change it.
- What was recorded after the newest note can still be cut off unseen. The last
  records before a pause wait for the next record or for `anchor now`.
- The list of places is a file in the state dir, `anchors.json`. Who can change
  the ledger can remove a place there: when `verify` says "no outside note" and
  you had set one up, compare with `--anchors FILE`.
- A note that does not fit says that the chain or the note was changed, not
  which, and nothing about whether a record was ever true.

## `aeon ledger report [--json] [--root DIR]`

Reads `ROOT/records.db` as stored (run `ledger build` and `ledger survival`
first; it never rebuilds) and prints L/10¢, lines per 10 cents, per task,
agent and model at landing, 7, 30 and 90 days. Lines of a landing at a day =
code alive + 0.5 × test alive (its survival row). A landing's $ = its task's
true cost split equally over the task's landings; agent and model are the
landing run's. L/10¢ = Σ lines / (Σ $ × 10) over the landings checked at that
day (null when none is). Market: tokens per line = Σ run fresh input tokens
(`tokens.fresh_in`, cached reads excluded, else `tokens.in`; out) / Σ landed lines added + removed over landed runs with tokens; market $ per line
= fresh tokens in per line × market $ per input token + cached tokens per
line (`tokens.in` - `fresh_in`) × the cache-read rate + tokens out per
line × market $ per output token (market/prices.json); market L/10¢ = 0.10 / market $ per line. value = L/10¢ /
market L/10¢. A landing whose run has no start record is never an agent or
model row; it is counted under `unattributed`. An older records.db without
fresh input falls back to `tokens.in` until `ledger build`.
Without `--json` it prints one line per agent, model and task.

The run table also holds each `end` record's
`finish_reason`, `request_id` (OpenRouter generation id), `prompt_class`,
`tier` and `template_version` (NULL for older rows). `task_cost` gains
`failed_unknown` (failed runs with no known cost); the ledger report shows
such a task's cost as unknown (`usd` null, `cost_unknown` landings, text
`$unknown`) instead of counting the failed run as $0.
