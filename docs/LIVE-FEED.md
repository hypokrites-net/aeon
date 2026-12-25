<!-- SPDX-License-Identifier: BSD-3-Clause -->
# Live view feed

`aeon top` reads only:

- the instance store `instances.db` in Aeon's state dir: `agents` gives the
  provider rows' last-seen time, `live` the jobs running now (a row leaves
  when its process exits). Models that do not run have no row; the store
  keeps them;
- the OS: process trees, and their activity for the idle figure;
- an agent's own local session data (Codex turns; Claude's
  session and subagent metadata, below; the conversations open in Grok Bot,
  below; the plan readings in Codex's rollouts and Grok's log, once a minute);
- what runs reported, from `events.jsonl` in the state dir
  (`src/live/feed.rs`). A job nobody reported on has `-` there;
- the plan and account readings in the state dir's `records/*.jsonl` and
  `records.db` (read-only), for balance and pace.

It never reads planning or any path under the current directory.

What it reads is read on threads of its own, each question after the answer
to the one before:

| Thread | Reads | How often |
|---|---|---|
| `aeon-pulse` | the computer's processor and memory use, the processor time of the processes shown | the chosen delay, 100 to 10000 ms |
| `aeon-look` | the process list, sessions, events, records | the chosen delay, at least 1 s |
| `aeon-diffs` | `git diff` | 10 s per repository |
| `aeon-machine` | the computer's load for `aeon machine` and the graphs and grade of `aeon top --look` | 5 s |
| `aeon-errand` | what a key asked for: a stop, a strike, the action logs in the details | at once |
| `aeon-limits` | the plan readings in the files of Codex and Grok | once a minute |
| `aeon-grok-bot` | the conversations open in Grok Bot | with every look |
| `aeon-zombies` | the logs of the runs and the process list, for lost and leftover runs | 10 s |
| `aeon-records` | new lines of `events.jsonl`, into the tables of `records.db` | with every look |
| `aeon-chain` | the chain of the records | with every look |
| `aeon-anchor` | the marks of the chain kept outside the state dir | with the chain |
| `aeon-ledger` | who writes to the ledger, for the panels and its page | when its files changed |
| `aeon-scan` | which agent programs are installed | at the start, then every 10 minutes |

The thread that takes the keys and draws reads nothing. Files that have the
size and time they had are not read again; the logs of a run's details are, once
a minute, as long as they are younger than a day.

## Reported line

The detail of a job shows what its events reported, in one line:

```
T1347q::Website  finished-unreviewed  1m34s  idle 1m15s  load 0.42 0.31 0.18  tokens 251004:52873  cost -
```

| Part | From |
|---|---|
| `T1347q` | the task id the observer read from OS data; `-` when none |
| `::Website` | `metadata.liminal.project` (`lmproject`); left off when unknown |
| state | a recognised stage past working, else the watchdog |
| `1m34s` | since the process started (the OS's creation time) |
| `idle` | OS activity of the process tree (CPU time, open resources, sockets) |
| `load` | processors the process tree kept busy, over 1, 5 and 15 minutes; `-` when unknown |
| `tokens I:O` | `gen_ai.usage.input_tokens`:`gen_ai.usage.output_tokens`; `-` per unreported side |
| `cost` | `$0.42` exact, `≈$1.80` plan share, `≈$2.10 api` estimate, `-` unknown |

Watchdog: `quiet` at idle >= 10 min, `stalled` at >= 30 min, else `running`.

## Jobs

```
  Claude·claude-model-b·medium
    TASK  "Session title"  app  busy  3h00m
      tokens 90210:8120  lines +34/-2  my-repo
      T77001  "Coder: parser"  model-c·high  agent  running  30m00s
```

One row per job, its background agents indented under it ([Live view](manual/screen.md#live-view)).

| Part | From |
|---|---|
| kind | the task ID (`aeon run --task`, else the arguments, folder or title that name exactly one); else `TASK` or `CHAT` from the turn's actions; `-` when the session log does not say |
| name | the session's own title, else the last part of its folder; in double quotes |
| where | the nearest launcher above the process (below) |
| state | a recognised stage past working, else the session's status, else the watchdog |
| lines | `git diff` of the job's folder against its HEAD; shared by the jobs of one repository |

**Kind.** Judged from actions, not from intent, by entry types and tool names
only. Claude: a `Bash`, `PowerShell`, `Edit`, `Write` or `NotebookEdit` call,
or one that starts an agent. Codex: a completed `FileChange`, or a
`CommandExecution` that is not only reading, searching or listing. An unknown
tool (MCP) is not enough. The kind holds for the rest of the turn and until
the next one begins. Grok, Gemini and aider sessions at a prompt have no log
Aeon reads, so they show `-`.

**Where.** `aeon run` above it, or a headless flag of its own (`codex exec`,
`claude -p`, `grok --prompt-file`, `agy -p`, `aider --message`), means
dispatched: no word. Else `app` when a desktop app started it, `terminal` when
an interactive shell did. The nearest launcher decides, since a dispatcher may
itself run inside an app; a parent that started after its child is another
process with a reused pid. An unknown program, a script's shell or a parent
that left tells nothing, and no word is shown.

- A desktop app's own processes are no jobs: they are one line under the
  provider, their pids in its detail. The Codex app's program is called
  `ChatGPT.exe`; only the one in the `OpenAI.Codex_...` package counts. The
  Grok Bot app is `Grok Bot.exe` in the `Grok Bot` folder under
  the drive's top-level `Program Files` or a user's `AppData\Local\Programs`.
- Grok Bot's conversations come from `%APPDATA%\Grok Bot\sand-client-persistence`,
  read on a thread of its own while the app runs. File names are keys in
  base32; only the selected conversation, the list of conversations and the
  transcripts are opened, each up to 4 MiB, and only ids, titles and entry
  types are parsed. The selected conversation shows, and any other that
  changed within the hour since the app started. It is `TASK` when its latest
  turn holds a tool call, started a cloud agent or was answered by one, or
  while a shell or interpreter runs below the app (counted for the
  conversation that changed last). Otherwise the kind is `-`, not `CHAT`:
  the transcript has gaps, so one without work proves nothing. An unknown
  version or shape shows no row.
- A Codex CLI's session is the newest one begun in its folder after it
  started. Two CLIs that could both have begun it leave it to neither.
- `~/.claude/sessions/<pid>.json` gives a session's title and status. It
  counts only when its `procStart` (else `startedAt`) is the live process's.
- The newest assistant record of a log gives the model and effort in use.
- Subagents run inside the session's process. One is active when its
  `agent-<id>.meta.json` has no `finished` or `stoppedByUser` mark, its
  newest record does not end the turn, and its log was written since the
  process started and within the hour. `quiet` and `stalled` are judged from
  the last write.
- A session the Codex app server hosts shows while its rollout has an open
  turn; a thread it started stands under it.
- Only metadata fields are read, never message text, prompts or tool
  contents, but for the one row whose inspector is open in the panels: there
  the end of its log is read for the last message and the newest steps, and
  nothing of it is kept. Logs over 32 MiB are read from their tail; their tokens are not
  summed and not shown.
- What nothing reports is said in words (`model not reported`).

## Lost, orphan, leftover and stalled runs

Under a provider with any, one line: `1 orphan  2 leftover  1 lost`. Unfolded:

```
  2 leftover  1 lost
    T1234  Codex  leftover  3h10m  512MiB  the run ended 2h05m ago, these still live: cargo, rustc
    T1235  Codex  lost  9h02m  no process carries it, last sign of life 8h40m ago
```

A thread looks every ten seconds at every run `events.jsonl` knows, with its
log folder's `actions.jsonl` and one list of all processes.

| Fact | From |
|---|---|
| started, ended | the A2A states of the run; the `end` of its log |
| its processes | `proc_start` rows, and what descends from those that live |
| which process | number and `started`; for a log without `started`, the process must have begun before the row was written and after the sample before it. None is older than its `aeon run` |
| its `aeon run` | `wrapper` of the `start` row; without it, the parent of the first `proc_start` |
| this start of the machine | `boot` (Linux); nothing older than the machine's start lives |
| no progress | consecutive `sample` rows with the same `last_progress`, `last_output_ms` and `cpu_ms`; a gap of over a minute between two is sleep and does not count |

- A run no event started (an `aeon event` with an outcome) is no run and never
  lost. A run whose log is gone, or names no process, shows only when the
  machine restarted since: nothing else tells.
- What another living `aeon run` carries is that run's.
- Two scans a minute apart that see the same start of a run lost close it: one
  A2A status `TASK_STATE_UNSPECIFIED` with `liminal.end: lost`. Aeons take
  `events.lock` for it and read the log again first, so it is written once. A
  real end that comes later wins.
- A headless agent (`codex exec`, `claude -p`) started from an agent's session
  is an orphan once that session is gone. Only the view that saw both can
  tell, and as no log names the process, Aeon does not end it.

The header counts the runs that landed, failed, were lost or are left out on
the UTC day it shows, from the
tables of `records.db` (the event log until they exist). A run failed when that
was decided (`failed`, `dropped`), or, while nothing is decided, when it ended
with an error: `pass` is false, or, where there is no `pass`, a cause other than
`ok`, `no change` and `unknown`, else an exit other than 0. One that a person
halted or stopped is neither, nor is one that was rejected or superseded. The
list of events asks the same function (`Fact::outcome`), so both mean the same
by it. `landed not
reported` means nothing ever reported a landing (`aeon event change.merged`).
The window that lists the runs of a count takes them from the same reading as
the count, their titles, causes and reviews from the records that the view
holds already. The reason of a failed run is the cause and its line that
`aeon run --explain` gives.

## Recognised stages (show only what is recognised)

| Display | A2A TaskState / CDEvents type |
|---|---|
| submitted, working, input-required, auth-required, completed, rejected | `TASK_STATE_*` |
| failed | `TASK_STATE_FAILED`, `TASK_STATE_CANCELED` |
| finished-unreviewed | `dev.cdevents.change.created.0.4.0`, `dev.cdevents.change.updated.0.3.0` |
| reviewing | `dev.cdevents.testcaserun.started.0.3.0` |
| reviewed | `dev.cdevents.testcaserun.finished.0.3.0`, `dev.cdevents.change.reviewed.0.3.0` |
| landed | `dev.cdevents.change.merged.0.3.0` |
| rejected / superseded | `dev.cdevents.change.abandoned.0.3.0` with `liminal.reason` |

Anything else leaves the state cell blank; the rest of the line still shows.

Provider titles come from the instance's client and host: claude → Claude
(Anthropic), codex → Codex (OpenAI), grok → Grok (xAI), agy/gemini →
Gemini-AG (Google), host openrouter → OpenRouter. Balance and pace
come from the newest reading in `records/*.jsonl`, `records.db` or the files of
Codex and Grok. They show `unknown` when the window has reset since; the second
line then has the last good reading, else its age once that is over 20 minutes or
a later probe failed.
