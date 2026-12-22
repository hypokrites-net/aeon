# Aeon

Aeon monitors and controls AI coding agents (Claude, Codex, Grok, Gemini and
OpenRouter models) from the terminal: which agents are running, what each task
costs, and how much of each plan is left. It runs on Windows and Linux.

**Install.** On Windows, download the program from the
[releases](https://github.com/hypokrites-net/aeon/releases) and run it in a
terminal. Elsewhere, build it with a current stable Rust and a C compiler:

    git clone https://github.com/hypokrites-net/aeon
    cd aeon
    cargo build --release

The program is then `target/release/aeon`. Run it without arguments for the
live view, or `aeon --help` for every command.

`aeon run` dispatches and controls one worker, `aeon top` only monitors, and
`aeon stop` / `aeon signal` control a run.

Aeon stands alone. It keeps what it records in its own
[state dir](#state-dir-and-aeon-record-t1453) and reads no other tool's files
apart from the agents' own session logs. [DESIGN.md](DESIGN.md) holds the
original design.

## Release

This is 1.0.0a, an alpha; [CHANGELOG.md](CHANGELOG.md) lists what it holds. The command
set is frozen for 1.0. Each line shows one invocation and the list has every
command of `aeon --help` (tests/skill.rs fails when either side lacks one).
Replace uppercase arguments with your own values. The CLI and MCP server both
report the version from Cargo.toml, where `1.0.0a` is written `1.0.0-a`.

- `aeon --version` prints the installed version.
- `aeon --installed` lists the agent CLIs the last `aeon scan` found, with version, provider, probe state and path; `--json` prints them as JSON. It starts nothing.
- `aeon --help` lists commands and options.
- `aeon -h` shows the same help in short form.
- `aeon top` opens the live monitor, also the default when you run `aeon`; it only monitors.
- `aeon deep status` checks the state of deep monitoring.
- `aeon deep start` arms deep collection for the next `aeon run` (needs admin on Windows and the eBPF helper on Linux).
- `aeon deep stop` cancels the request or detaches a running collection.
- `aeon completions zsh` prints the zsh completion script.
- `aeon run --agent NAME --task ID::Zeta --run-id RUN-ID --log DIR -- COMMAND` runs a command and records its output; `--a2a FILE` takes the task as an A2A message instead.
- `aeon runs --json` lists supervised runs.
- `aeon watch --json` monitors supervised runs.
- `aeon stop RUN-ID` requests that a run stop.
- `aeon signal RUN-ID TERM` (or INT, HUP, QUIT, KILL, USR1, USR2, STOP, TSTP, CONT) sends a run a control signal through its liminal-net object `aeon-run-<control>`. TERM, INT and HUP are its graceful stop (also published as the stop file, as `aeon stop` does; the stop file is the only path across WSL and Windows); QUIT dumps the tree then kills it; KILL kills it; USR1 writes a checkpoint row; USR2 reloads its limits; STOP and TSTP pause it (cgroup freezer or SIGSTOP to the group on Linux, the job's threads suspended on Windows; the watchdog and timeout clocks stop) and CONT resumes it. Other signals are refused. A wrapper without the object (an older build) fails with "this wrapper has no signal support" for any signal but the stop verbs. Every control signal is one `signal` row with its sender in `actions.jsonl`; a sender inside the run's own tree is refused.
- `aeon sessions --agent codex --json` lists local sessions for an agent.
- `aeon ledger build` builds the ledger database.
- `aeon ledger --json FILE` replays one ledger file.
- `aeon ledger survival` measures how many landed lines are still there after 7, 30 and 90 days.
- `aeon ledger audit` compares the survival rows with the previous copy of the database.
- `aeon ledger nightly` runs build, survival, audit and archive in order.
- `aeon ledger cost --json` prints the true cost per task.
- `aeon ledger report --json` prints lines per 10 cents and value per task, agent and model.
- `aeon ledger archive --dry-run` shows which closed ledger files and old log days would be archived; without the switch it archives them.
- `aeon quota --json` prints the newest plan usage reading per agent and window.
- `aeon agents list --json` prints Aeon's own agent registry.
- `aeon agents add NAME --host HOST` enrols an agent.
- `aeon agents set NAME --default MODEL` changes an agent's entry.
- `aeon agents remove NAME` takes an agent out.
- `aeon agents import FILE` enrols every agent of a roster file once.
- `aeon report list` lists available reports.
- `aeon report hourly json` prints the hourly report.
- `aeon report weekly json` prints the weekly report.
- `aeon report ledger json` prints the ledger report.
- `aeon report agent --agent NAME json` prints the report of one agent.
- `aeon history --json` shows recent monitoring history.
- `aeon export --brief FILE` writes an efficiency snapshot.
- `aeon market show --json` displays the market snapshot.
- `aeon market basket --json` prints the cached market basket.
- `aeon market refresh` rebuilds the comparison rates and may fetch missing feeds; `--offline` keeps it off the network.
- `aeon profile --json` shows agent profiles.
- `aeon queue list --json` lists queued tasks.
- `aeon queue tag TASK --kind KIND` sets a task's tags.
- `aeon prompt compile TASK` prepares a prompt for a task.
- `aeon prompt ab --json` compares prompt templates over judged runs.
- `aeon prompt set --agent NAME --template ID` records the owner's choice of template or level.
- `aeon prompt select --agent NAME --model MODEL --json` prints the prompt class, tier and template for a dispatch.
- `aeon prompt tune-step --dry-run --json` shows the next scaffolding level per agent and model.
- `aeon tune --agent NAME --dry-run` previews tuning changes for an agent.
- `aeon tune show --json` prints the stored tuning parameters.
- `aeon bench report --json` summarizes benchmark results.
- `aeon bench run --mode benchmark --agent NAME` runs benchmark trials.
- `aeon bench import RESULT-DIR` adds a saved result directory to the tuning state.
- `aeon bench failures --json` prints failure rates by feature.
- `aeon bench schedule --json --roster FILE` plans benchmark jobs without starting them.
- `aeon bench verify --suite NAME` checks a suite's snapshots and answers.
- `aeon mcp` serves MCP requests over standard input and output.
- `aeon event change.merged --task ID::Zeta --run-id RUN-ID --commit SHA` says that a task landed (see [Landed or rejected](#landed-or-rejected-the-one-call-of-a-dispatcher)); other names publish the other CDEvents stages.
- `aeon dispatch --agent codex --task T1::Zeta --brief briefs/T1.md --base main --dry-run` sends a dispatch request to the `aeon-dispatch` node (it does not schedule); `--dry-run` prints the message instead; unknown agents and absolute brief paths are refused.
- `aeon card` prints Aeon's A2A Agent Card.
- `aeon scan` finds the installed agent CLIs (PATH and known install places), records each one's version and first/last seen in installed.json, and turns read-only provider probes into readings.
- `aeon protocols` lists the standards, versions and types Aeon understands.
- `aeon record probe --agent Claude --window weekly --used-pct 40 --resets-at 2026-12-21T00:00:00Z` records a quota reading in the state dir.
- `aeon record balance --agent NAME --usd-remaining N` records an account balance.
- `aeon record event JSON` records a ledger event.
- `aeon record instance --agent NAME --client claude --model M --runs 3 --last-seen 2026-12-20T00:00:00Z` records an agent known from recorded history, so the live view lists it.
- `aeon record file NAME PATH` records a settings or task file.

## Live view

Run `aeon` or `aeon top` from any folder, in Windows Terminal, a Linux
terminal or Xiu. The view refreshes every two seconds. It reads the instance
store, the event log and the recorded readings in the state dir, the OS, and
the agents' own session data, never the folder it was started in.
[docs/LIVE-FEED.md](docs/LIVE-FEED.md) lists every source and every state shown.

One table holds everything:

```
AGENT PROVIDER              BALANCE     PACE     CPU       RSS  FILES   LOAD  PROCS
Claude (Anthropic)              60%   behind    3.1%    812MiB   2210   0.42     14
  Claude app  9 processes  cpu 1.2%  rss 410MiB
  Claude·claude-opus-5-6·medium                 1.9%    402MiB   1100   0.40      5
    TASK  "Example planning"  app  busy  1h12m
      tokens 90210:8120  lines +34/-2  my-repo
      T1234  "Coder: parser"  opus-5-6·high  agent  running  12m04s
    CHAT  "Ideas for a name"  app  idle  3h01m
Codex (OpenAI)                  76%  on time    0.4%    180MiB    310   0.05      2
  Codex·gpt-6.3-astra·low                       0.4%    180MiB    310   0.05      2
    T1235  running  5m10s
Gemini-AG (Google)          unknown  unknown
  last seen 7h20m ago
```

- The providers Aeon knows (Claude, Codex, Gemini-AG, Grok, OpenRouter) always
  show, with balance, pace and the totals of all their processes.
- A model·effort row shows only while a job of it runs. What ran before stays
  in the instance store and in `aeon agents list`.
- Each job is one row under its model, its background agents indented under
  it; an agent's row names its model when that differs from its session's. A
  job whose model or effort is unknown stands directly under its provider, so
  nothing that runs is hidden. A process of no known provider is under `Other`.
- A job's row says its kind, its name, where it runs, its state and its age:
  - kind: the task ID where the job carries one (the first its title names;
    the name then leaves it out), else `TASK` when it does work and `CHAT`
    when it only talks. This is judged from actions, not from
    intent: in the current turn (between turns, the latest) it ran a command,
    changed a file, or has a background agent. Answering, searching the web
    and only reading files stay a chat. A dispatched or headless run without an ID is
    always `TASK`. `-` when nothing tells, as in a Grok Bot conversation that
    shows no work: the app's files leave some of it out.
  - name, in double quotes: the session's title, else the folder it works in.
  - where: `app` (a desktop app hosts it), `terminal` (a CLI at a shell
    prompt) or `agent` (inside a session); nothing for a dispatched run, or
    when it cannot be told.
- Anything more (tokens, lines changed, folder; for a provider, how old its
  reading is once that is over an hour or its newest probe failed, or its last
  good reading when it is unknown) is on a second line. A short screen
  leaves out as many of these as it must, from the bottom. Jobs in one
  repository share its line count, and the row says so.
- The Claude, Codex and Grok Bot desktop apps are one line each under their
  provider. A conversation open in Grok Bot is a job, `busy` while it changed
  within the last minute; its age is the time since that change.
- Enter opens the details of any row: process IDs, threads, CPU, memory and
  load per process, how the job was started and what says so.

CPU is the share of host capacity since the previous sample, so the first
sample shows a dash, as does anything unavailable. FILES counts open files
(handles on Windows), LOAD is the one-minute average. No command lines are
displayed and no deep tracing is turned on.

Balance and pace come from the newest reading Aeon has stored for the
provider's week, in either of its two stores: `records/*.jsonl` (`aeon record
probe`, `aeon record balance`, `aeon scan`) or `records.db` (`aeon run`, `aeon
quota`), or in the session files of Codex and Grok, which the view reads once
a minute as `aeon quota` does. They show `unknown`, with the last good reading on the second line,
when the window has reset since. A later probe that failed hides nothing: the
figures stay, and the second line says how old they are and that the probe
failed, as in `read 2h ago, probe failed`. Dollars have no
reset, so the last balance stays the same way. A pay-as-you-go account (OpenRouter)
has no week to keep pace with: its PACE is always a dash. Codex calls its limits `primary` and `secondary`; one that resets more
than six hours after a reading is its week. Weekly pace is the elapsed percentage of the seven days
before the reset. Quiet (10 minutes) and stalled (30 minutes) are judged from
the activity of the process tree. The day's landed and failed counts are
runs, use Pacific dates and come from `records.db`, which follows the event
log; `landed not reported` means nothing ever reported a landing.

A provider with rows of its own carries a mark before its name: ▾ open, ▸
folded (`[-]` and `[+]` where the terminal may lack those signs). Folded, it keeps
its totals and says what it hides, as in `1 app, 2 models, 6 jobs`. It stays
folded while Aeon runs, whatever starts or ends, and all are open at the next
start.

The last row is a bar of the keys that do something at the moment. A narrow
screen leaves out whole keys, never Help and Quit; below 8 rows there is no
bar, but every key works. F1 lists them all:

| Key | Does |
| --- | --- |
| F1, ?, h | the list of keys; again, Enter or Esc closes it |
| F3, / | shows only providers with the typed text in their name, ignoring case; Enter keeps the filter, Esc clears it |
| F5, p | collapses every provider, or expands all |
| F6, s | sorts by CPU, memory, then context |
| Enter | opens or closes the details of the selection |
| Space | collapses or expands the provider of the selected row |
| Left, Right | on a provider, collapse and expand it; on another row, Left goes to the row it belongs to |
| Esc | back from the details or the list of keys |
| F10, q, Ctrl-C | quits (F10 and Ctrl-C also while typing a filter) |
| Up/Down, k/j, Page Up/Down, Home/g, End | select |
| J, K | scroll a line down, up |

With no size, a dumb terminal or redirected output, the command prints one
plain snapshot and exits.

## Agent registry

Aeon keeps its own registry, `agents.json` in its home: `AEON_HOME`, else
the platform's config directory (`%APPDATA%\aeon`, `~/Library/Application
Support/aeon`, `$XDG_CONFIG_HOME/aeon` or `~/.config/aeon`); `--root DIR`
overrides it for the `agents` commands. It reads no other tool's files. A new
home holds the built-in clients only. Each entry records host (subscription,
openrouter, local), cli, models, allowed model·effort pairs (`pairs`), source
(builtin, enrolled, discovered), first_seen, last_seen, evidence, and `seen`:
the pairs that had a recorded instance. Entries stay when their agent stops;
only `remove` takes one out.

- `aeon agents list [--json]`
- `aeon agents add NAME --host H [--cli C] [--model M]... [--pair MODEL=E1,E2]... [--default M] [--effort E]`
- `aeon agents set NAME [same flags]` (a model's `--pair` replaces its efforts)
- `aeon agents remove NAME`
- `aeon agents import FILE` reads one roster file the user names, once.

The MCP tools `agents_list`, `agents_add`, `agents_set` and `agents_remove` do
the same. Instances come from OS process events only
(`registry::Book::observe_process`: model·effort from argv, a T#### task from
argv, cwd or title). `aeon agents list` keeps an agent once an instance of it
was recorded; the live view shows its models while they run. `aeon run` sets `AEON_TASK`
in the child's environment so the task is visible to the OS.

`aeon::agents::all()` lists the readers and exported OpenRouter agents.
`aeon::agents::get(name)` looks up an agent. Reports retain unknown counts
and exit states when the source omits them. The registry uses reported costs
and stores no prices.

## `aeon sessions --agent codex --json [--since RFC3339]`

Read a snapshot of `rollout-*.jsonl` under `$CODEX_HOME/sessions` (default
`~/.codex/sessions`). An inclusive cutoff such as `2026-01-01T00:00:00Z`
filters usage events. Earlier records still establish context and counters.
Only sessions and turns with usage in the window appear.

Each session includes its ID, explicit run ID when available, model, turns
and summed usage. A turn context sets the model and groups token events by
turn ID. Without IDs each context starts a group. A session spanning models
has no single model. Missing values appear as `"unsupported"`, including
totals where any contributing value is unavailable.

`input_tokens` counts fresh input. Add `cached_input_tokens` for all input.
`output_tokens` already includes `reasoning_output_tokens`. The reader
differences cumulative snapshots, restarting on counter resets, and uses
last usage when totals are unavailable. The report counts `malformed`
lines (including torn JSON and records over 1 MiB) and `unknown` record
or event types across the scan.

## `aeon sessions --agent claude --json [--since RFC3339]`

Read `projects/*/*.jsonl` under `$CLAUDE_CONFIG_DIR` (default `~/.claude`).
The cutoff is inclusive. Each assistant message counts as one turn. Repeated
message IDs within a session use the last usage snapshot in scan order.
Fresh input includes cache creation. Only cache reads count as cached input.
Claude does not break out reasoning tokens, so they appear as `"unsupported"`.
The same report format and line limits apply as for Codex. Non-assistant
records count toward `unknown`.

## `aeon sessions --agent grok --json [--since RFC3339]`

Read `~/.grok/sessions/*/*/{events.jsonl,usage.json}`. Grok Build numbers
turns from zero in events and one in usage. Only per-turn snapshots count.
Fresh input excludes cache reads. Output includes reasoning. Missing usage
is unsupported even when the event log identifies a turn. Start and end
cover the full session. The inclusive cutoff selects turns by completion
time, falling back to start for unfinished turns. Event lines are limited
to 1 MiB and usage snapshots to 8 MiB. Unrelated events count as unknown.

## `aeon sessions --agent deepseek --json [--since RFC3339]`

Run from the folder that holds the run logs, or from a worker's worktree:
this reader is the one that looks in the current directory. Under
`logs/<group>/<task>/`, it takes the run ID from
`deepseek-<id>.report.md` and falls back to `deepseek-<id>.log` if the
report lacks usage. Dispatch disables analytics. In a worktree, the reader
prefers Aider 0.86.2 `--analytics-log` events in `.aider.analytics.jsonl`,
`.aider.analytics.log` or `.aider.analytics.json` over `.aider.chat.history.md`.
The inclusive cutoff uses analytics event time. Text reports lack absolute
turn timestamps, so the cutoff selects whole files by modification time.

`prompt_tokens` includes cache reads. Without an explicit cache hit count,
both fresh and cached input are unsupported. Aider does not separate reasoning
tokens. The `rounded` flag marks counts expanded from Aider's `k` notation.
`cost_usd` is the message cost per turn and the latest cumulative cost per
session. When the cutoff excludes earlier turns, only selected message costs
are summed. Missing prices are unsupported.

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

## `aeon quota [--json]`

Updates `records.db` in the state dir and shows the newest observation per
agent and window from both stores, `records/*.jsonl` and `records.db`: the
readings the live view, `history`, `export`, the reports and the policy caps
use. A reading whose window ended is shown as `unknown` with the last good
figure; in JSON it carries `unavailable_since`. When a later probe failed, the
reading stays until its window ends, with `probe failed` and the time; in JSON
it carries `probe_failed_at`, and what decides on a fresh figure must not take
it for one: `aeon tune` refuses a paid pass on it. JSON is an array with UTC timestamps and a nullable reset.
Both this command and ledger builds sample the last 256 KiB of Grok's unified
log and each of the four most recently modified Codex rollouts. Older readings
survive rebuilds. Check the observation time when logs are quiet or missing.

## `aeon ledger build [--root DIR]`

Write the transaction database `ROOT/records.db` (SQLite, bundled through
rusqlite) from `ROOT/records/*.jsonl` and from the runs in Aeon's own event
log, `ROOT/events.jsonl`; ROOT defaults to the state dir. The JSONL files stay the write-ahead log: each
build replaces the database from scratch, so a deleted `records.db` loses
nothing and two builds hold identical rows. It prints record, row and skip
counts.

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
exposes `build`, `import` and `dump`.

Each build then prices the ledger (`aeon::ledger::cost`). A run's
`usd`/`usd_source` is exact when its `end` record carries `usd` or
`cost_usd` (`usd_source` then the record's own when it names one, e.g.
`openrouter:generation` from a dispatcher that reads each OpenRouter
generation's cost, failed runs included, T619; a
record whose `usd_source` is `unknown` has no exact cost); otherwise tokens × the agent's per-token price from
`ROOT/config/plans.md` (`$X in / $Y out per 1M`, or `$Z per 1M in + 1M out`
split by the market's in:out ratio, `$0` for free tiers) as
`estimated:plan`; otherwise tokens × the daily market average from
`ROOT/market/prices.json` as `estimated:market` (subscriptions such as
Claude and Codex); otherwise NULL, `unknown`. Input is priced in two parts (T618): fresh input (`tokens.fresh_in`) at the full input rate and cached reads (`tokens.in` - `fresh_in`) at the cache-read rate, which is the `cache_read` $ per token in market/prices.json when given, else 0.1 × the input rate (`cost::CACHE_READ_FRACTION`); a run with no `fresh_in` counts all input as fresh. The ledger report and the hourly value price market $ per line the same way, so both sides of value are counted alike. Agent names go through one alias table (`report::hourly::agent_name`: case ignored, `Grok CLI` = `Grok`, `DeepSeek` = `DeepSeek-OR`) in ledger cost (plan lookup), the ledger report, profile and the reports. Claude orchestration rows are
priced at the market average and split equally over the tasks they
`serve` (their own task when they serve none). `price` gets each plan row
(monthly `plan_usd`, the source column's date) and daily `market` rows from
`market/data/history.jsonl` and `market/prices.json`. `task_cost`
holds per task: runs, run usd, failed attempts and their usd, fix rounds,
orchestration share, unknown runs, and true cost = runs + failed attempts +
orchestration share; the task costs sum to the ledger total.

State files (T1320): market/prices.json, config/plans.md,
config/models.json, config/off.json, task rows and bench result.json files
are read only as regular files of at most 16 MiB of UTF-8
(`bounded::STATE_MAX`); ledger and market JSONL files at most 256 MiB
(`bounded::JSONL_MAX`). A larger, non-regular or non-UTF-8 file is treated as
unreadable (as if absent where the reader allows that), never truncated.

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
status was decided. A run that is also in the imported records appears once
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
cost of the run). The event goes to the log first and from there to the
tables.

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
recomputes the same counts. `aeon::ledger::survival` exposes `split`,
`alive`, `is_test` and `update`.

## `aeon ledger audit [--root DIR] [--prev DB] [--out FILE]`

The survival audit (T577). It
compares the `survival` rows of `ROOT/records.db` with an older copy (`--prev`,
last night's; missing or unreadable = none) and prints one line per flag:
`rise:` a (commit, check date) whose alive count went up since the old copy;
`drop:` a commit losing more than 50% of its alive lines between consecutive
checks (by days 0, 7, 30, 90); `unresolved:` a landing with a commit id but no
survival row that `ledger survival` tried and could not find (kept in the
`survival_attempt` table). Landings survival has not reached yet (a run
stopped by `--budget`) are not flags: they are counted on a `pending: N` line
before the result. The last line is `RESULT: OK` or `RESULT: FLAGS n`; `--out`
also writes the lines to a file. Flags exit 0; a database that cannot be read
prints `RESULT: ERROR ...` and exits 1.

## `aeon ledger nightly [--root DIR] [--repo DIR]... [--repos-under DIR]... [--budget SECS] [--older-than DAYS]`

The whole nightly run in one command. It
writes `ROOT/logs/ledger-survival/<day>/` (day in UTC): (a) `prev.db`, a copy
of the current records.db (a rerun the same day keeps the first copy); (b)
`ledger build` with costs, survival rows and landing splits carried over
(`build.log`); (c) `ledger survival` with the repos given, `--budget` default
1200 s, leaving the rest pending (`survival.log`); (d) the audit against
prev.db (`audit.txt`); (e) `ledger archive` with `--older-than` (default 14)
(`archive.log`). `--repos-under DIR` adds DIR and each immediate subdirectory
holding `.git`. It prints one line per step, up to 50 flags and
`RESULT: OK|FLAGS n`; a failed step prints `RESULT: ERROR <step>: ...` and
exits 1.

## `aeon ledger archive [--root DIR] [--older-than DAYS] [--dry-run]`

Keeps the live logs small without losing anything (A1-ARCHIVE, T576).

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
  (`logs/<day>/...`, the form FruggalRocks log IDs use), size and sha256.
  A live file is removed only when the archive re-read from disk matches the
  index entry for entry and the file's sha256 matches; changed or new files
  stay. A rerun finishes a day whose archive exists but whose files remain.
- `--dry-run` writes nothing and prints what would move and the bytes saved.
- `ledger build` and `ledger cost` read `records/archive/*.jsonl.gz` as well as
  the live files (a live file wins over a member of the same name), so a
  deleted `records.db` still rebuilds to the same rows.

`aeon ledger archive --extract logs/<day>/PATH [--root DIR]` restores one
archived log file to its place, checked against the index; it never
overwrites and refuses paths outside `logs/`. Compression is flate2 and tar
(MIT/Apache-2.0); sha256 is built in. `aeon::ledger::archive` exposes `run`,
`extract`, `sources`, `members`, `tar_entries` and `sha256`.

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
line (`tokens.in` - `fresh_in`) × the cache-read rate (T618) + tokens out per
line × market $ per output token (market/prices.json); market L/10¢ = 0.10 / market $ per line. value = L/10¢ /
market L/10¢. A landing whose run has no start record is never an agent or
model row; it is counted under `unattributed`. A records.db built before
T616 lacks fresh input and falls back to `tokens.in` until `ledger build`.
Without `--json` it prints one line per agent, model and task.


T619 run records: the run table also holds each `end` record's
`finish_reason`, `request_id` (OpenRouter generation id), `prompt_class`,
`tier` and `template_version` (NULL for older rows). `task_cost` gains
`failed_unknown` (failed runs with no known cost); the ledger report shows
such a task's cost as unknown (`usd` null, `cost_unknown` landings, text
`$unknown`) instead of counting the failed run as $0.

## `aeon mcp [--root DIR]`

A Model Context Protocol server (A1-MCP, D92) over stdio only: no port is
ever opened, the client starts the process itself. Messages are
newline-delimited JSON-RPC 2.0 (protocol version 2025-06-18). Methods:
`initialize`, `notifications/initialized`, `ping`, `tools/list`,
`tools/call`, `resources/list`, `resources/read`. Errors: -32700 bad JSON,
-32600 invalid request, -32601 unknown method, -32602 bad params (unknown
tool, unknown or mistyped argument), -32002 unknown resource. Notifications
never get a reply.

Each tool returns one text content item holding JSON. The read-only ledger tools are
`ledger_report` (the document of `ledger report --json`), `ledger_cost` (the
document of `ledger cost --json`, but priced from the stored records.db
without rebuilding it) and `ledger_survival` (stored survival checks per
commit, optional `commit` prefix; git is never run). These tools copy
`ROOT/records.db` into memory and compute there, so the file is never written.
Without a records.db these tools answer `isError: true` with
`{"error": "...missing; run aeon ledger build first"}`. Report tools and
`report://` resources are described under `aeon report`. See
skill/references/mcp.md for client configuration.

`stop_run`, `dispatch`, `event`, `agents_add`, `agents_set` and
`agents_remove` request or make a change; every other tool only reads.
`stop_run` takes a required string `run_id`
and requests a stop via `aeon stop RUN-ID --root ROOT/logs`. It waits for
the wrapper's acknowledgement and never starts a run. Success returns
`{"run_id":"RUN-ID","stopped":true}`. Refusals return `isError: true` with
the same error message as the CLI.

Agent tools (T595), also read-only, reading ROOT without a subprocess:
`agent_status` (the rows of `runs --json --root ROOT/logs` grouped by agent:
counts per state and the running, quiet or stalled runs; optional `agent`),
`agent_runs` (run records from ROOT/records/*.jsonl; optional `agent`, `task`,
`since` RFC 3339), `queues` (the state dir's tasks/ rows: `<Agent>.json` queued,
`<Agent>.started.json` started, running when `<Agent>.<task>.pid` exists;
optional `agent`, `state`; rows that are not objects and files that are not a
JSON list are left out and named under `skipped`), `profile` (the document of `profile --json`;
optional `agent`) and `market` (basket, `standard_price_per_task` and each
source's fetched date from ROOT/market/prices.json; never fetches).
`quota` returns the latest stored reading per agent and window from
`ROOT/records/*.jsonl` and `ROOT/records.db` in the `aeon quota --json` format
(optional `agent`).
Run the CLI to refresh readings from local logs.
Agent filters ignore case; a filter that matches nothing gives an empty list.
`aeon::mcp::serve(root, reader, writer)` runs the same loop over any
reader and writer.

## `aeon queue tag|list` and model tiers (A1-PROMPT, T620)

Every queue row (tasks/<Agent>[.started].json in the state dir) carries `tags`, its prompt
class: `kind` fix|feature|test|refactor|docs|port, `scope`
function|file|files|cross-repo, `context` self-contained|read|explore,
`checkable` failing-test|new-test|review. `aeon queue tag TASK --kind K
[--scope S] [--context C] [--checkable X] [--root DIR]` validates and writes
them (unknown values and keys are rejected, nothing is written); fields not
given keep their earlier or inferred value. An untagged row's tags are
inferred from its `files` count and its brief's words and marked
`"inferred": true`. `aeon queue list [--agent X] [--root DIR] --json` prints
each row's tags, its agent's `tier` and `model`, and `split_or_route_up` when
the scope is wider than the tier takes (T3 function, T2 file, T1 cross-repo).

Tiers come only from ledger data (src/prompt/tiers.rs): over an agent·model's
newest 20 finished runs, T1 needs landed rate >= 0.70 and empty-diff (exit 5)
rate <= 0.10, T2 >= 0.40 and <= 0.25 (`THRESHOLDS`, one table); else, and
below 5 runs or with no data, T3. `aeon profile --json` gives each profile
`tier`, `landed_rate`, `empty_diff_rate` and `n` (and `work.recent`).

`aeon prompt compile TASK [--tier T1|T2|T3] [--level 0-10] [--template ID] [--repo DIR] [--root DIR] [--json]`
(T621) compiles the row's brief into a tier prompt from the newest template in
templates/prompt/<tier>-v<N>.md: T1 the brief unchanged; T2 at most 300 prose
words with the row's first `files` entry and its `test` file inlined
(search-replace edits, medium reasoning); T3 at most 150 words, the same
inlining plus a worked example, whole-file edits and a low reasoning budget.
Words in fenced code blocks do not count. Rule sentences (SMF, undo, 0BSD, ...)
are left out of T2/T3: the dispatcher enforces them. The tier is --tier, else --level (0-3 T1, 4-6 T2, 7-10 T3), else the
agent's measured tier. `--json` gives `template_version`, `prompt_class` (the
tags), `tier`, `level`, `edit_format`, `reasoning_budget`, `words` and
`prompt`. A task wider than the tier, over its word limit, or whose file
cannot be inlined exits 2 with `advice` `route-up` or `split` and `route_to`;
no prompt is ever truncated.

Prompt recording and A/B (T622, src/prompt/ab.rs). Run records carry
`prompt_class` (kind/scope/context/checkable), `tier` and `template_version`:
`aeon prompt select --agent X --model M [--task T] [--prompt-out FILE] [--repo DIR] [--root DIR] [--env] [--json]`
prints them for dispatch (`--env`: DISPATCH_PROMPT_CLASS, DISPATCH_TIER,
DISPATCH_TEMPLATE_VERSION, DISPATCH_PROMPT_LEVEL, DISPATCH_PROMPT_APPLIED,
for the dispatcher to put in the run's `end` record). T660: with
`--task` and `--prompt-out` it compiles the task at the selected tier and
template and the agent·model's level (frozen, else the PID's, else 8 = T3
with no data) and writes the prompt to FILE (DISPATCH_PROMPT_FILE,
DISPATCH_PROMPT_APPLIED=1); tier, template and level are labelled only then.
Otherwise (no file asked for, or the compiler refused) they read `advisory`
and APPLIED=0. The selection itself is in `--json` `selected`. `aeon prompt ab [--agent X] [--root DIR] --json` compares
each agent·model's templates on landed rate, empty-diff (exit 5 or an empty
diff verdict) rate and lines per dime (landed lines / (usd × 10); null when a
run's cost is unknown), each rate with n and a Wilson 95% interval. Only
judged runs count (a final outcome; a run held for review is not a failure),
read from the live ledger and its archive. A template wins only when every
candidate of its tier has n >= 10, its landed interval lies wholly above each
other's (no overlap) and its empty-diff rate is no higher; the winner is kept
in tuning-state.json (per agent: tier, template, level, override, winners by
`model|tier`, history) and logged to records/prompt-events.jsonl, and dropped
again (`prompt_ab_winner_dropped`) when later runs make the intervals overlap.
Calibration picks (`aeon tune`) are kept apart, under `calibrated`, below a
winner. Until a winner, each run's arm is drawn from its run id
(`prompt select --run-id ID`, a stable hash): randomised, not alternated.
`aeon prompt set --agent X [--model M] [--template ID] [--level N] [--clear]`
is the owner override: honoured over winners (a template sets its tier); with
`--model` it applies to (and `--clear` clears) that model only; written to the
history and to the ledger events. `prompt compile` uses the
selection unless `--template` is given.

Scaffolding PID controller (T623, src/prompt/pid.rs). `aeon prompt tune-step
[--agent X] [--metric landed|lpd] [--setpoint V] [--dry-run] [--root DIR] --json`
decides per agent·model on a window of judged runs (final outcome, by run id,
archive included): the newest 30 dispatched at the current level since it was
set, at least 20, and 20 new ones since the last decision. The landed rate is
stratified by task scope (each scope weighted by its share of the
agent·model's judged runs), so a change in task mix does not move it. `lpd` is
the ledger's L/10¢ over the window (Σ lines / (Σ usd × 10), lines = code + 0.5
× test alive at the newest survival check in records.db, else the outcome's);
a run of unknown cost makes it unknown (no move), never $0. The level moves
one step only when the Wilson 95% interval (lpd: a ratio-estimator interval)
excludes the setpoint: below it = more scaffolding; above it = less, only
while the lower level is not known to cost more per landed run (0.7 is a
floor). EWMAs of landed and lpd are kept apart (`ewma_landed`, `ewma_lpd`) for
display. The setpoint defaults to a 0.7 landed rate (`lpd` needs
`--setpoint`, its error is relative). The output is a scaffolding level 0-10, mapped by one
table (`LEVELS`: scope, code included, example, edit format, reasoning budget,
task size) to settings and a tier (0-3 T1, 4-6 T2, 7-10 T3). Gentle gains
(P 3, I 0.5, D 0.5; integral within +-0.6); errors within +-0.05 hold; the
push must also reach 0.5; the integral is held while the level is at 0 or 10
pushing outward. The loop is frozen while the agent·model is on a tune
probation. State is in
tuning-state.json (`agents.X.pid.MODEL`); each change is an `event=prompt_level`
record (agent, model, old, new, error, p, i, d) in records/prompt-events.jsonl
and the agent's history. `prompt set --agent X [--model M] --level N` freezes
the level (per model with `--model`) until `--clear`. The hourly report carries `prompt_levels` for the brief's
Profiles slide.

Benchmark mode (T1437). `aeon bench run` and a real `aeon tune` pass
(`--approved TOKEN`) run only with `--mode benchmark`; normal use monitors and
controls and never starts a bench, calibration or tune run. `aeon tune show
[--agent NAME] [--root DIR]` (MCP `tuning`) serves the stored tuning parameters
on request; Aeon never applies them. No output ranks agents or failures:
measured numbers are listed by name.

What a pass does while it runs goes to stderr, one line each as it happens;
stdout holds only the result, the same at every level (T1606). `--log LEVEL`
of `aeon bench run` and `aeon tune` chooses how much, in lower or upper case;
without it the variable `AEON_LOG` does, and without that it is `error`. Each
level adds to the one before it:

- `off`: nothing.
- `error`: attempts the harness lost, and why a pass stopped.
- `warn`: retries, waits for `--pace`, unknown cost, 80% of `--max-usd` used.
- `info`: start and end of the pass, start and result of each attempt (pass or
  fail, time, tokens, cost). A wrong answer is a result, not an error.
- `debug`: the settings used, files, exit codes and how an attempt was graded.
- `trace`: programs started and ended, and the time of each step.

A line reads `TIME LEVEL AGENT·MODEL·EFFORT TASK n/N KIND: REASON [LOG FOLDER]`.
No level prints prompts, answers, hidden tests, keys, environment values or
what a provider sent back. (`aeon run --log DIR` is another flag: the folder
for the run's log files.)

New-agent tuning (T624, src/prompt/tune.rs). `aeon tune --agent X [--model M]
[--setpoint V] [--dry-run] [--root DIR] [--json]` runs the calibration suites
bench/calibration.json (12 small Python tasks) and bench/calibration-rust.json
(8 small Rust tasks written for it, not textbook classics), each with known
answers and hidden tests, versioned, through `aeon bench run --mode benchmark --suite S
--template ID --trials 3 --timeout 600` (T662). Each attempt's prompt is
compiled by the prompt compiler from the template under test (T2/T3 inline the
file and one visible example test; never the answer or the hidden tests), and
the agent's own CLI is launched headless with the model (Codex `exec`, Grok `--prompt-file`, Gemini-AG `-p`,
`*-OR` aider `--message-file --yes-always`); an agent with no known headless
mode or no model is refused. Attempts the harness spoiled (`harness`: `launch`,
`tui` when the CLI opened a terminal UI, `timeout` without output) are kept
apart and not counted; a pass with none judged is an error, not a result. Its
tokens and dollars go to records/calibration.jsonl as an orchestration task
(task-start/task-end, role `orchestration`, result `calibration`). Starting at T3 / level 8 and climbing T3, T2, T1 while a tier's best template
passes at the setpoint (0.7). The most capable passing tier (else T3), its best
template, its level (T1 2, T2 5, T3 8) and PID gains (scaled 0.5-2 by how
steeply the pass rate moves between tiers; under a 0.1 change per tier the
level has nothing to act on and the gains are the smallest) go to tuning-state.json
(`agents.X.tune`, tier, template, `calibrated`, `pid.MODEL`, `gains.MODEL`) and
the profile (`tune`, and `brief.tune` for the Profiles slide). Then probation:
the judged runs dispatched after it started, at that tier with tighter limits
(watchdog stall 15 min, no cross-repo, every run reviewed) and the PID frozen.
From 10 runs a later `tune --agent X` graduates the agent once the Wilson 95%
interval's low end reaches the setpoint less 0.15, drops a tier once its high
end is below the setpoint, else waits; at 30 runs the rate decides (setpoint
less 0.075). A second probation failed at T3 stops the loop (status `stuck`,
an `alert` for the owner) until the model changes.
Every step is an `event=tune` record in records/prompt-events.jsonl. A model in
the run records other than the calibrated one marks the agent re-tune.
`aeon tune --all --due` (the hourly heartbeat) first calibrates in full every agent the
ledger's run records name that has no tune state yet (skipping agents held off in
`config/off.json`), then recalibrates each tuned agent
whose weekly quota reset (pacing reset times; OpenRouter agents the weekly
opening balance) came after its last calibration: the suite only, a tier change
starts a 5-run probation; agents with a new model are tuned in full and listed
under `retune`. `--dry-run` dispatches and writes nothing.

### Prompt type and size (T938)

`aeon tune --agent X --model M --prompt-sweep --dry-run --root DIR`
plans a sweep for coder, reviewer, tester and ui-docs. Use `--role reviewer`
to limit it to one role. Review the attempt count and estimated spend before
replacing `--dry-run` with `--mode benchmark --approved TOKEN`. A full grid runs 8,544 attempts
across the two T3 coder suites and the three role suites. The usual quota,
hold, stop-file and OpenRouter spend limits apply.

Each role gets short instructions, a detailed spec, a spec with examples
and a checklist, each with and without a visible test. Coders get the public
example, reviewers and UI/docs checkers get a findings schema check, and
testers get the compile-and-run script. Grading stays the same in both arms.
The size targets are about 2k, 8k, 32k and 128k tokens including the brief.
The last step stops at the model's `context_window`. The sweep reads
model-specific limits in `config/models.json` or `config/capabilities.json`
before falling back to the agent's `limits.context_window.value`. An unknown
window or a required brief that cannot fit prevents a launch.

The bench adds public source snapshots and deterministic CI history.
It estimates three bytes per code token and one per digit or separator in
the history. The entire rendered prompt has a conservative UTF-8 byte cap
equal to the window in tokens. Provider wrappers, tool calls and generated
output are outside this measurement.

`agents.X.tune.prompt_sweeps[M][role].cells` records first-try accuracy,
the three repeat rates, their sample standard deviation, the Wilson 95%
interval for judged attempts and charged dollars. Harness errors are
excluded. Highest accuracy wins, then lowest deviation, then lowest cost.
Only a completed sweep updates `agents.X.tune.prompt_best[M][role]`.
`prompt select` uses this template, test visibility and size for the queue
role (default coder) unless the owner overrides the template. Dispatch
uses the row's actual files for context, rechecks the window and refuses
to truncate a required brief or test.

## `aeon report NAME [json|--json|text|build] [--root DIR] [--day YYYY-MM-DD]` and `aeon report list`

Reports are built into Aeon (A1-REPORTS, D92), not plugins: each is a
module under `src/report/` implementing the `Report` trait (`name`, `about`,
`data(root, day)` returning one JSON document, optional `html(data)` and
`text`). `aeon report list` names them. `aeon report
NAME json` (or `--json`) prints the data document; `text` prints the text
form; with no format a report with a text form prints it, otherwise JSON.
`--day D` reports up to the end of that Pacific day; without it, up to the
start of the current UTC hour.

- `ledger`: the `aeon ledger report` document unchanged; `aeon ledger
  report [--json]` is its alias and prints the same output.
- `hourly`: the Productivity Monitor.
  `schema_version` 1; sections `cover` (date, hour, headline from
  reports/notes.md, the last 24 hours), `weekly` (the same over 7 days),
  `by_agent` (24 hours: runs = `end` records, landed, failed, blocked,
  rating, usd, agent_s, git commits, lines added/removed and Coded-By lines,
  and from the ledger report lines, ledger_usd, usd_per_line, l_per_10c,
  value; `by_agent_7d` the same over 7 days; a record without an agent
  takes its run's, and runs with no agent anywhere are only summed in
  `unattributed`, never a row), `value` (market L/10¢, market $ per line, tokens per line, and
  `committed`: committed dollars and coded lines per plan agent, unranked), `pacing` (each agent's last task-end pacing
  reading in the week, and `chart`: the weekly series, resets,
  models and status lines), `git` (commits and lines over 24 hours and
  7 days, and 14 days of Coded-By lines on main; `source_paths_only`: no
  logs/, brief/, ledger/, target/, *.log, *.jsonl, *.db or files over 1 MB,
  and an untagged commit whose author is not ours counts for nobody), `ledger` (`figures` and
  the full `report`) and `needs_you` (code, repo, item from notes.md "Needs
  you"). Cover and weekly carry commits and lines added/removed. Each
  section has `stale_since` (null, or the report time with `missing` naming
  the absent sources: records/*.jsonl, records.db, reports/notes.md, git repos,
  config/plans.md, market/prices.json). Git is read locally (never
  fetched) in the `git.trees` of ROOT/history.json (see `aeon history`); with
  none, git figures are null, never 0. Market prices come from the
  market/prices.json cache only. `not_ported` is empty.

`aeon report NAME build [--root DIR] [--day D]` writes
`ROOT/reports/NAME/DATE.json` (the data document) and, when there is a
rendering, `ROOT/reports/NAME/DATE.html`, each through a temporary file and a
rename, and prints the paths written. DATE is `--day`, else the document's
own date (hourly: `cover.date`). The HTML is the report's `html()`; when
`hourly` cannot render its document, an existing `ROOT/reports/DATE.html` is
copied. Without either, only the JSON is written.

Over MCP (`aeon mcp`): tool `report_list` (reports and their built dates),
tool `report` (`name`, `day` YYYY-MM-DD or `today`, `format` json|html; json
serves the built file when there is one, else computes it; an unknown report
or a day without HTML is a -32602 error), and resources
`report://NAME/today/json` (computed on read), `report://NAME/today/html`
(the HTML built for today, Pacific; -32002 when none is built yet), `report://NAME/DATE/json` and
`report://NAME/DATE/html` (`text/html`), which are the built files; a date
not built is -32002.

## `aeon run`

`aeon run` wraps one command so the whole process tree is stopped together and written to one log. On Windows the tree is a job object. On Linux it is a cgroup v2 child when that directory is writable, otherwise a process group. The command's exit code is `aeon`'s exit code. Stdin is passed through. Stdout and stderr are copied to the log and to the matching stream of `aeon`.

```
aeon run --agent NAME --task ID --run-id ID --log DIR [--prompt FILE] [--accept COMMAND] [--timeout SECS] [--error-pattern TEXT]... -- COMMAND [ARGS...]
aeon run --summary DIR
```

Use a fresh log directory for each run. `--prompt FILE` saves the original
brief as `prompt.md` before launch. Pass the brief to the coder separately.
After the coder exits, Aeon copies a regular `REPORT.md` from the working
directory if present, even without an acceptance command.

```sh
aeon run --agent coder --task T377 --run-id r1 --log logs/r1 --prompt brief.md --accept "cargo test --locked" -- coder brief.md
```

`--accept` runs a trusted command with `bash -c` in the same working directory
after the coder tree stops, even on a nonzero coder exit. Bash must be on PATH.
The coder timeout excludes this check. The coder's exit code stays unchanged.
`RunOutcome.acceptance` holds the check result. `acceptance.log` starts with
`exit_code=N` followed by combined stdout and stderr (first MiB plus a notice
if truncated). A runner error records 127 and a diagnostic. Without `--accept`,
the result is absent and no check log is written. Keep secrets out of the
brief, report and check output.

The action log and the summary object are specified in [docs/ACTIONS.md](docs/ACTIONS.md).

## `aeon history --json [--days N]`

The window includes today in UTC and defaults to 30 days (1 through 30).
History reads the state dir: it replays `records/*.jsonl` in filename order
and takes matching dated market snapshots from `market/archive/` or
`market/prices.json`. No refresh or network access is needed. A state dir
nothing was recorded in yet gives no days. The runs in `events.jsonl` count
too. A landing counts on the UTC day it landed, or on the day its run ended
when the record has no time.

Set `AEON_HISTORY_DIR` to choose another state dir. The default is `.aeon`
under LOCALAPPDATA on Windows or HOME elsewhere. In that directory, optional
`history.json` can contain

```json
{
  "agents": {
    "Meter": {"billing":"api", "spend_cap_usd":5},
    "Plan": {"billing":"plan", "monthly_usd":52, "quota_cap_points":15}
  },
  "git": {
    "executable":"<absolute trusted Git executable>",
    "trees":["<absolute trusted local repository root>"]
  }
}
```

Use main worktrees with their own trusted .git directories. Omit the git
section to leave line counts unknown. History reads local main, credits each
commit by its `Coded-By:` trailer (none counts as Claude) and counts added plus removed lines by commit date. Tasks are
distinct IDs with a landed outcome, grouped by run end date. All completed
attempts contribute spend, including retries. End cost_usd takes precedence
over the matching agent and run balance. Plan estimates multiply monthly USD
by 12/52 and the fraction of weekly quota used. Probe changes count on the
later observation day within the same reset. Daily caps flag at or above the
limit. Rates and caps apply across the selected window.

Unknown costs, missing comparisons and zero divisors give null. The market
multiple compares observed cost scaled to two million tokens at the actual
input/output mix with the market standard of one million each way.

The locked history.jsonl journal appends changed daily aggregates only.
The last complete record for a date wins. A torn tail is discarded and
reported as torn_line_dropped. At 16 MiB archive the journal locally and
rerun to rebuild from the same source files, settings and local main.

## `aeon sessions --agent gemini-ag --json [--since RFC3339]`

Each Antigravity dispatch in the state dir's `records/*.jsonl`
produces one session keyed by run ID. The inclusive cutoff uses the end
time when available, otherwise the start time. Without a cutoff, the
reader also checks the state dir's `logs/<group>/<task>/gemini-ag-<id>.{report.md,log}`
for runs missing a ledger end. These files lack event timestamps.

Dispatch totals preserve fresh and cached input separately when recorded.
Unsplit footer input appears as `prompt_tokens`. Dispatches lack turn
breakdowns, so `turns`, reasoning and other unavailable fields read
`"unsupported"`. The separate Gemini CLI chat history is excluded.
Quota readings appear under `probes` by pool (Gemini-AG and Gemini-GPT),
filtered by observation time. They never supply token counts. Older records
named `Gemini-AG (Claude/GPT)` count toward Gemini-GPT.

## Run watchdog

`aeon run` accepts `--role code|review` and `--size small|medium|large`.
The default is code, medium. Hard caps in hours are 2/4/6 for code and
1/2/3 for review, in increasing size order. An explicit `--timeout`
remains a separate deadline.

The supervisor tracks stdout/stderr growth and cumulative tree CPU time.
An adapter can publish cumulative token counts as `{"in":12,"out":4}`
in `tokens.json` in the run log directory. Use a separate directory per run.
Once a minute it samples file paths, sizes and modification times under
the launch directory, skipping symlinks, .git, target and the run logs.
An incomplete scan or one exceeding 100,000 entries contributes no signal.

After 10 minutes without progress it records a quiet note. At 30 minutes
or the hard cap it requests tree shutdown, allowing 750 ms before forcing
survivors to stop. The log directory's append-only `ledger.jsonl` records
start, state notes and end. Stalls have exit -1 and wall_s through the
last progress sample. The action log retains actual duration.

`aeon runs --json --root DIR` returns snapshots with UTC `last_progress`.
`aeon watch --json --root DIR` emits one initial row per run, then one
row per state change. Stopped stalls stay stalled for review. Other
completed runs show closed until an exit-zero run goes two hours without
a verdict, when it becomes finished-unreviewed. Append a verdict such as
`{"event":"verdict","run_id":"r1","verdict":"done"}` to that run's
ledger to close it.

`cargo test --locked` uses fake trees and logs. The former live process
checks are a manual smoke example, built with `cargo build --locked --bins
--example run_smoke`. Running that example launches real fixture processes.

## State dir and `aeon record` (T1453)

Every command that reads recorded data reads the state dir
(`AEON_HISTORY_DIR`, else `%LOCALAPPDATA%\.aeon` or `~/.aeon`), never the
current directory, unless `--root DIR` names another one. For three kinds of
command `--root` is a narrower folder: the market folder for the `market`
commands (default `market/` in the state dir), the bench folder for `bench
run`, `report` and `schedule` (default `bench/` in the state dir), and the run
log folder for `runs`, `watch`, `stop` and `signal` (default `logs` in the
current directory, where the runs were given their `--log`). The agent
registry has a home of its own, `AEON_HOME`.

On Windows a program that a packaged app started, such as the Claude desktop
app, gets a private copy of some files it changes under `%LOCALAPPDATA%`, so
an Aeon started there and one in your own terminal may each have a
`records.db` of their own.

| Path under the state dir | Holds |
| --- | --- |
| `events.jsonl` | the protocol event log (`aeon run`, `aeon event`), the main source |
| `records/*.jsonl`, `records.db`, `records.lock` | ledger events, the SQLite build of them and of the event log, and its writer's lock |
| `config/` | `plans.md`, `models.json`, `off.json`, `capabilities.json`, `effort-features.json` |
| `market/prices.json`, `market/archive/`, `market/data/` | market prices, daily archive, fetched pages |
| `benchmarks/`, `bench/`, `calibration/`, `tuning-state.json` | benchmarking, profiling and tuning |
| `tasks/` | task rows for prompt compiling (`<Agent>[.started].json`, `brief_text` inline) |
| `reports/` | built reports and `notes.md` |
| `history.json`, `history.jsonl` | settings (prices, git trees) and journal of `aeon history` |
| `instances.db`, `installed.json` | agents seen and agent CLIs found |

Data arrives through the CLI (every line written is canonical JSON):

- `aeon record probe --agent A --window 5h|weekly|monthly --used-pct N --resets-at T [--at T]`
- `aeon record balance --agent A --usd-remaining N [--note TEXT] [--at T]`
- `aeon record event JSON` (start, end, task-start, task-end, verdict, outcome, progress, note, probe, balance, correction, orch, flag or dispatch; any other kind is refused)
- `aeon record instance --agent A --client C [--host subscription|openrouter] [--model M [--effort E] [--runs N]] [--first-seen T] [--last-seen T]`
  (an agent seen in recorded history, into `instances.db`; it only widens what is there and adds no live row;
  `--host` is needed when the client does not tell it)
- `aeon record file NAME PATH` (the settings and task files above)

The live view's BALANCE and PACE come from these readings and show
`unknown` until something records one, and again once the window it belongs
to has reset. A failed probe in between is only noted beside them. `aeon scan` (and the live view, on its own) records Grok's and
Gemini's; `aeon run` and `aeon quota` store Codex's from its own logs, and
`aeon run` the ones Claude reports; else use `aeon record probe`.

## Licence

Aeon is [BSD-3-Clause](LICENSE). The benchmark tasks under `bench/` keep the
licences bench/README.md names (0BSD and [MIT](bench/LICENSE)). The eBPF
program `linux-deep/deep.bpf.c` is BSD-3-Clause or GPL-2.0, at your choice.
The library in `vendor/liminal-net/` is [0BSD](vendor/liminal-net/LICENSE).
The crates it is built with are listed in
[THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
