# Agents and recognition

[Manual](README.md)

See [Recognition and classify()](../RECOGNITION.md) for how Aeon identifies
agents from OS events.

## Agent registry

Aeon keeps its own registry, `agents.json` in its home: `AEON_HOME`, else
the platform's config directory (`%APPDATA%\aeon`, `~/Library/Application
Support/aeon`, `$XDG_CONFIG_HOME/aeon` or `~/.config/aeon`); `--root DIR`
overrides it for the `agents` commands. `AEON_HOME` moves the registry alone, not
the [state dir](settings.md#state-dir-and-aeon-record). It reads no other tool's files. A new
home holds the built-in clients only. Each entry records host (subscription,
openrouter, local), cli, models, allowed model·effort pairs (`pairs`), source
(builtin, enrolled, discovered), first_seen, last_seen, evidence, and `seen`:
the pairs that had a recorded instance. Entries stay when their agent stops;
only `remove` takes one out.

- `aeon agents list [--json]`
- `aeon agents add NAME --host H [--cli C] [--model M]... [--pair MODEL=E1,E2]... [--default M] [--effort E] [--retired yes|no]`
- `aeon agents set NAME [same flags]` (a model's `--pair` replaces its efforts)
- `aeon agents remove NAME`
- `aeon agents import FILE` reads one roster file the user names, once.

The MCP tools `agents_list`, `agents_add`, `agents_set` and `agents_remove` do
the same. A `retired` agent is left out of the pace and quota rows and the
profile; its runs stay in the reports. `aeon agents list` keeps an agent once an instance of it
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
