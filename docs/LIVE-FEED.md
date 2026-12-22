<!-- SPDX-License-Identifier: BSD-3-Clause -->
# Live view feed (T1452)

`aeon top` reads only:

- the instance store `instances.db` in Aeon's state dir: `agents` gives the
  provider rows' last-seen time, `live` the jobs running now (a row leaves
  when its process exits). Models that do not run have no row; the store
  keeps them;
- the OS: process trees, and their activity for the idle figure;
- an agent's own local session data (Codex context and turns; Claude's
  session and subagent metadata, below; the conversations open in Grok Bot,
  below; the plan readings in Codex's rollouts and Grok's log, once a minute);
- reported run data through the `EventLog` interface (`src/live/feed.rs`),
  which the event log plugs into. Until then nothing is reported;
- the plan and account readings in the state dir's `records/*.jsonl` and
  `records.db` (read-only), for balance and pace.

It never reads planning or any path under the current directory.

## Reported line

The detail of a job shows what its events reported, in one line:

```
T1347q::Zeta  finished-unreviewed  1m34s  idle 1m15s  tokens 251004:52873  cost -
```

| Part | From |
|---|---|
| `T1347q` | the task id the observer read from OS data; `-` when none |
| `::Zeta` | `metadata.liminal.project` (`lmproject`); left off when unknown |
| state | a recognised stage past working, else the watchdog |
| `1m34s` | since the process started (the OS's creation time) |
| `idle` | OS activity of the process tree (CPU time, open resources, sockets) |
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

One row per job, its background agents indented under it (README, "Live view").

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
  `C:\Program Files` or a user's `AppData\Local\Programs`, no other.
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
  contents. Logs over 32 MiB are read from their tail; their tokens are not
  summed and not shown.
- What nothing reports is said in words (`model not reported`).

The header counts the runs that landed or failed on the Pacific day, from the
tables of `records.db` (the event log until they exist). A run failed when its
state says failed or canceled and no outcome event came after. `landed not
reported` means nothing ever reported a landing (`aeon event change.merged`).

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
line then has the last good reading, else its age once that is over an hour or
a later probe failed.
