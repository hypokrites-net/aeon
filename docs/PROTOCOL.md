# Aeon's orchestration protocol

Aeon is how Liminal dispatches work and monitors it. Dispatching is one command (`aeon run`, MCP `dispatch`); monitoring is another (`aeon top`), which only reads events and OS data and never starts anything.

This is a profile of existing open standards, copied from the Liminal orchestration profile (draft 0.2, 2026-12-21) so Aeon never reads planning at runtime. Anything that reads the standards still reads Aeon's messages and ignores the fields it does not know.

| Layer | Standard | Version | Used for |
|---|---|---|---|
| Task and its outputs | A2A (Agent2Agent) | 1.0.0 | The dispatch task, its states, its artifacts. |
| Delivery stages | CDEvents | 0.5.0 | finished-unreviewed, reviewing, reviewed, landed, rejected, superseded. |
| Envelope | CloudEvents | 1.0.2 | Every event, structured JSON, with routing extensions. |
| Usage names | OpenTelemetry GenAI conventions | development | Token and model fields. |
| Result | SMF/1 | 1 | The `result` artifact's data part. |
| Transport | liminal-net + Aeon's event log | | Publishing and observing on this machine. |

`aeon protocols` prints this list as JSON; `aeon card` prints Aeon's A2A Agent Card.

## Dispatch: the A2A task

`aeon run --a2a FILE` (or `--a2a -` for stdin), or the MCP tool `dispatch`, takes an A2A Task (or `{"task": Task}`):

- `id`: the task ID with its suffix, e.g. `T1347q` (letters, digits, `.`, `_`, `-`, at most 64), or the shorthand `TASK::PROJECT`, e.g. `T1347q::Zeta`;
- the project, `liminal.project` (required: a dispatch without both task and project is refused). Projects (D102): Xiu, AI M&C, LIMINAL-NET, Charts, Integrator, Platform, Zeta, Skillz, linux-utilities, planning; a sub-project may follow after a dot, e.g. `AI M&C.Aeon`. `aeon run --task T1347q::Zeta` and `aeon event ... --task T1347q::Zeta` accept the shorthand; a shorthand that disagrees with `liminal.project` is refused;
- `contextId`: the chain or objective, e.g. `O14`;
- `metadata`, the `liminal.*` extension: `liminal.project`, `liminal.role`, `liminal.effort`, `liminal.repo`, `liminal.files`, `liminal.needs`, `liminal.after`, `liminal.brief`, `liminal.size`, `liminal.agent`, `liminal.model`, `liminal.run`, `liminal.command`. `files`, `needs` and `after` are a string or an array of strings; `command` is an array of strings; the rest are strings. An unknown `liminal.*` key is refused; other keys pass through;
- the agent, `liminal.agent` (required, or `--agent`): Aeon never chooses one, so a task without an agent is refused before anything is written.

The worker is started exactly as `aeon run` starts it. The command comes after `--`, else from `liminal.command`. Flags given beside the file (`--agent`, `--run-id`, `--log`, `--prompt`, `--accept`, `--role`, `--size`, `--timeout`, `--error-pattern`) fill what the task leaves out. Without `liminal.run` the run ID is `<task>-<UTC yyyymmddThhmmss>`, and the log dir defaults to `logs/<run>`.

The old form, `aeon run --agent A --task T --run-id R --log DIR -- COMMAND`, still works: it is turned into a task (`id` = T, `liminal.agent`, `liminal.role`, `liminal.size`, `liminal.run`) and runs the same way.

The extension is declared once: URI `urn:liminal:a2a:ext:orchestration:0.2`, version `0.2`, listed in Aeon's card under `capabilities.extensions`.

## Events while it runs

Every event is a CloudEvent in structured JSON: `specversion` 1.0, `type`, `source` (`/aeon/run/<run>`, else `/aeon/task/<task>`), `subject` (the task, or the change or test run), `id` (`<run>-<seq>`, or `<task>-<nonce>-<seq>` for `aeon event`), `time` (RFC 3339 UTC), `datacontenttype` application/json, `data`, and the extension attributes:

- `lmtask`: the task ID (always);
- `lmproject`: the project (always on a dispatched run; on `aeon event` when the task is given as TASK::PROJECT);
- `lmagent`, `lmmodel`, `lmeffort`, `lmrun`: when known.
- `lmpid`: the OS pid of the process hosting the task in-process (a decimal string); `aeon top` lists such tasks beneath that process's job.

A2A stream events use the proto message name as their type:

- `a2a.v1.TaskStatusUpdateEvent` on every state change: `TASK_STATE_SUBMITTED` and `TASK_STATE_WORKING` at the start; `TASK_STATE_INPUT_REQUIRED` when the worker waited on a terminal UI; then `TASK_STATE_COMPLETED` (exit 0), `TASK_STATE_FAILED` (non-zero exit, timeout, failed start) or `TASK_STATE_CANCELED` (stopped). Data: `taskId`, `contextId`, `status` (`state`, `timestamp`), `metadata` (usage).
- `a2a.v1.TaskArtifactUpdateEvent`, artifact id `<task>-<name>`, with `append` and `lastChunk`:
  - `logs`: file parts (`url` file://, `filename`, `mediaType`); a first chunk at the start (stdout.log), the last chunk at the end (stdout.log, stderr.log, actions.jsonl);
  - `remarks`: a text part from `remarks.md` or `remarks.txt` in the log dir;
  - `result`: a data part `{"format":"SMF/1","text":...,"fields":{...}}`, the last SMF/1 block in stdout.log;
  - `change`: a data part (`branch`, `base`, `commit`, `commits`, `added`, `removed`, `files`, `repo`): the commits since the merge base with main.

The artifacts come before the final state.

## Usage and cost

In A2A status `metadata` and CDEvents `customData` (`customDataContentType` application/json), only when known:

`gen_ai.request.model`, `gen_ai.usage.input_tokens`, `gen_ai.usage.output_tokens`, `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.reasoning.output_tokens`, `liminal.cost.usd` with `liminal.cost.kind` (`exact`, `plan-share` or `api-estimate`; the cost is left off without a valid kind), `liminal.remarks`, and `liminal.exit` on the final state of a run that failed or was stopped (completed means 0).

A run reads them from `usage.json` in its log dir when an adapter wrote one.

## Delivery stages: CDEvents

On `TASK_STATE_COMPLETED` with commits, the run publishes `dev.cdevents.change.created.0.4.0`, or `dev.cdevents.change.updated.0.3.0` when Aeon's event log already holds a change.created for the task (a rerun). The subject is the branch; `customData` holds the usage and `liminal.change`.

Reviewers and triggers publish the rest with `aeon event NAME --task ID` (or the MCP tool `event`):

| Name | Type | Display |
|---|---|---|
| change.created / change.updated | `dev.cdevents.change.created.0.4.0` / `dev.cdevents.change.updated.0.3.0` | finished-unreviewed |
| testcaserun.started | `dev.cdevents.testcaserun.started.0.3.0` | reviewing |
| testcaserun.finished (`--outcome` success, failure, cancel or error; `--reason`) | `dev.cdevents.testcaserun.finished.0.3.0` | reviewed |
| change.reviewed | `dev.cdevents.change.reviewed.0.3.0` | reviewed |
| change.merged | `dev.cdevents.change.merged.0.3.0` | landed |
| change.abandoned (`--reason` rejected or superseded, as `liminal.reason`) | `dev.cdevents.change.abandoned.0.3.0` | rejected / superseded |

Options: `--subject`, `--repo`, `--agent`, `--model`, `--effort`, `--run-id`; `--commit`, `--added`, `--removed`, `--test-lines` and `--code-lines` (as `liminal.change`) and `--cost USD` (as `liminal.cost.usd`, `exact`). An outcome with its `--run-id` becomes a `landing` or `review` row of that run in `records.db`. Before A2A completion the display is the A2A state in lower case with hyphens (`working`, `input-required`); `failed` comes from `TASK_STATE_FAILED` or `TASK_STATE_CANCELED`.

## Transport

- **Event log:** `events.jsonl` in Aeon's state dir (`AEON_HISTORY_DIR`, else `.aeon` under LOCALAPPDATA or HOME), one canonical (sorted-key) JSON CloudEvent per line, appended in one write. `aeon top` reads it, and `records.db` follows it.
- **liminal-net:** a publisher node reaches `aeon-events` in the `aeon` scope under the user's liminal-net folder (LIMINAL_IPC_DIR) and requests `publish` with the event. With no subscriber listening the event is in the log only. A sink that fails is reported on stderr; the run itself never fails for it.

## The monitor shows only what it recognises

A known A2A state, a known CDEvents type, a known usage or extension name. Unknown types and fields are kept in the event log and never shown: an unknown type alone makes no row; an unrecognised `dev.cdevents.change.*` or `testcaserun.*` stage leaves the stage cell blank, never a guess. The line is

```
T1347q  finished-unreviewed  1m34s  idle 1m15s  tokens 251004:52873  cost -
```

with tokens as input:output (`-` for a side not reported) and cost `$0.42` exact, `≈$1.80` plan share, `≈$2.10 api` estimate, `-` unknown. Elapsed and idle come from the OS.

## Not here yet

Authentication between machines (on hold), Agent Card enrolment fields, and retention of the event log.
