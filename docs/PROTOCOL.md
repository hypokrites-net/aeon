# Aeon's orchestration protocol

Aeon dispatches work to coding agents and monitors it. Dispatching is one command (`aeon run`, MCP `dispatch`); monitoring is another (`aeon top`), which only reads events and OS data and never starts anything.

This is a profile of existing open standards, with fields of Aeon's own under `liminal.*` (extension version 0.2). Anything that reads the standards still reads Aeon's messages and ignores the fields it does not know.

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

- `id`: the task ID with its suffix, e.g. `T1347q` (letters, digits, `.`, `_`, `-`, at most 64), or the shorthand `TASK::PROJECT`, e.g. `T1347q::Website`;
- the project, `liminal.project` (required: a dispatch without both task and project is refused). A project is any name of 1 to 64 letters, digits, spaces and `_ - &`; a sub-project may follow after a dot, e.g. `Website.Shop`. Names are compared without case. When the state dir holds a list of projects (`aeon record file projects PATH`), others are refused. `aeon run --task T1347q::Website` and `aeon event ... --task T1347q::Website` accept the shorthand; a shorthand that disagrees with `liminal.project` is refused;
- `contextId`: the chain or objective, e.g. `O14`;
- `metadata`, the `liminal.*` extension: `liminal.project`, `liminal.role`, `liminal.effort`, `liminal.repo`, `liminal.files`, `liminal.needs`, `liminal.after`, `liminal.brief`, `liminal.size`, `liminal.agent`, `liminal.model`, `liminal.run`, `liminal.command`, `liminal.title` (what the run is called, 1 to 500 characters), `liminal.orchestrator` and `liminal.for` (who creates the task, and the person it is for; [who decides](manual/identities.md#who-decides-identities-and-signatures)). `files`, `needs` and `after` are a string or an array of strings; `command` is an array of strings; the rest are strings. An unknown `liminal.*` key is refused; other keys pass through;
- the agent, `liminal.agent` (required, or `--agent`): Aeon never chooses one, so a task without an agent is refused before anything is written.

The worker is started exactly as `aeon run` starts it. The command comes after `--`, else from `liminal.command`. Flags given beside the file (`--agent`, `--run-id`, `--log`, `--prompt`, `--accept`, `--role`, `--size`, `--title`, `--orchestrator`, `--for`, `--timeout`, `--error-pattern`) fill what the task leaves out. Without `liminal.run` the run ID is `<task>-<UTC yyyymmddThhmmss>`, and the log dir defaults to `logs/<run>`.

The plain form, `aeon run --agent A --task T::PROJECT --run-id R --log DIR -- COMMAND`, is turned into a task (`id` = T, `liminal.project`, `liminal.agent`, `liminal.role`, `liminal.size`, `liminal.run`) and runs the same way.

The extension is declared once: URI `urn:liminal:a2a:ext:orchestration:0.2`, version `0.2`, listed in Aeon's card under `capabilities.extensions`.

## Events while it runs

Every event is a CloudEvent in structured JSON: `specversion` 1.0, `type`, `source` (`/aeon/run/<run>`, else `/aeon/task/<task>`), `subject` (the task, or the change or test run), `id` (`<run>-<seq>`, or `<task>-<nonce>-<seq>` for `aeon event`), `time` (RFC 3339 UTC), `datacontenttype` application/json, `data`, and the extension attributes:

- `lmtask`: the task ID (always);
- `lmproject`: the project (always on a dispatched run; on `aeon event` when the task is given as TASK::PROJECT);
- `lmagent`, `lmmodel`, `lmeffort`, `lmrun`: when known.
- `lmtitle`: what the run is called, on each event of a run that was given a `--title` and on an `aeon event` that says one. The first name said of a run stays;
- `lmosaccount`, `lmaccount`: on the status and artifact events of a run, the marks of the accounts it ran under ([Tools and accounts](#tools-and-accounts));
- `lmpid`: the OS pid of the process hosting the task in-process (a decimal string); `aeon top` lists such tasks beneath that process's job.

A2A stream events use the proto message name as their type:

- `a2a.v1.TaskStatusUpdateEvent` on every state change: `TASK_STATE_SUBMITTED` and `TASK_STATE_WORKING` at the start; `TASK_STATE_INPUT_REQUIRED` when the worker waited on a terminal UI; then `TASK_STATE_COMPLETED` (exit 0), `TASK_STATE_FAILED` (non-zero exit, timeout, failed start) or `TASK_STATE_CANCELED` (stopped). Data: `taskId`, `contextId`, `status` (`state`, `timestamp`), `metadata` (usage).
- A run that never ended and that no process carries is closed by `aeon top` with one `a2a.v1.TaskStatusUpdateEvent`: `TASK_STATE_UNSPECIFIED`, `liminal.end` = `lost` and `liminal.remarks` (why) in its metadata, id `<run>-lost-<start in ms>`. It is neither completed nor failed.
- `a2a.v1.TaskArtifactUpdateEvent`, artifact id `<task>-<name>`, with `append` and `lastChunk`:
  - `logs`: file parts (`url` file://, `filename`, `mediaType`); a first chunk at the start (stdout.log), the last chunk at the end (stdout.log, stderr.log, actions.jsonl);
  - `remarks`: a text part from `remarks.md` or `remarks.txt` in the log dir;
  - `result`: a data part `{"format":"SMF/1","text":...,"fields":{...}}`, the last SMF/1 block in stdout.log;
  - `record`: a data part with what explains the run later (the content of `record.json`: what was asked and used, the ends of the output, the cause; secrets blanked, the prompt as a path or hash);
  - `change`: a data part (`branch`, `base`, `commit`, `commits`, `added`, `removed`, `files`, `repo`): the commits since the merge base with the branch that work lands on, which is the one `origin/HEAD` names, else `main`, else `master`.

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

Options: `--subject`, `--repo`, `--agent`, `--model`, `--effort`, `--run-id`, `--title` (as `lmtitle`); `--commit`, `--added`, `--removed`, `--test-lines` and `--code-lines` (as `liminal.change`) and `--cost USD` (as `liminal.cost.usd`, `exact`). An outcome with its `--run-id` becomes a `landing` or `review` row of that run in `records.db`.

Two more members of `customData` say what the event itself can't:

- `liminal.reviewer` (`--reviewer NAME`, on change.reviewed, change.merged, change.abandoned and testcaserun.finished): who reviewed the work. It is text and nothing else: nobody checks it, and it gives the one it names no right in the ledger. Who decides whether a run counts is told by [signatures](manual/identities.md#who-decides-identities-and-signatures) alone;
- `liminal.at` (`--at TIME`, on change.merged): when the work landed, for a landing that is told later. TIME is RFC 3339 with its zone and is kept in UTC. One that is later than now, or before the end that is recorded of the run, is refused. `time` stays the moment it was told, so the record has both.

They are members of the line like the others, so the hash and the signature below cover them. An older Aeon reads such a line and leaves out what it doesn't know.

Before A2A completion the display is the A2A state in lower case with hyphens (`working`, `input-required`); `failed` comes from `TASK_STATE_FAILED` or `TASK_STATE_CANCELED`.

## Transport

- **Event log:** `events.jsonl` in Aeon's state dir (`AEON_HISTORY_DIR`, else `.aeon` under LOCALAPPDATA or HOME), one canonical (sorted-key) JSON CloudEvent per line, appended in one write, with its place in the ledger's chain (below) and its host (`lmhost`, [hosts](#hosts)) as more extension attributes, which are not published. `aeon top` reads it, and `records.db` follows it.
- **liminal-net:** a publisher node reaches `aeon-events` in the `aeon` scope under the user's liminal-net folder (LIMINAL_IPC_DIR) and requests `publish` with the event. With no subscriber listening the event is in the log only. A sink that fails is reported on stderr; the run itself never fails for it.

## The ledger's chain

All records of a state dir are one chain: the events in `events.jsonl` and the records in `records/records.jsonl`, `records/prompt-events.jsonl` and `records/calibration.jsonl`. One row of numbers runs through all of these files. Four flat members carry it, so that a line of the log stays a CloudEvent:

| Member | |
|---|---|
| `lmchain` | `aeon-ledger/1 sha256`: the form and the hash method. `none: WHY` on a record that was written without a place |
| `lmseq` | the number, from 1, without a gap |
| `lmprev` | `lmhash` of the record before; 64 zeros in the first |
| `lmhash` | the hash of this record, 64 lower-case hex digits |
| `lmorigin` | reserved: the chain and number a record first had, when it is joined to the chain of another machine |
| `lmsig` | the signature of the machine that wrote the record: `FINGERPRINT METHOD BASE64`; `none: WHY` where one was wanted and not to be had |

`lmhash` is SHA-256 over the bytes `aeon-ledger/1`, one newline, and the line in UTF-8 as it is written (canonical JSON: keys sorted at every depth, no spaces) without its line end and without `,"lmhash":"..."`. So it covers every other member, reserved and unknown ones too. An example, the first line of a chain with one member more:

```json
{"agent":"Codex","event":"verdict","lmchain":"aeon-ledger/1 sha256","lmhash":"1e3a361cb17c906673960febfec02c77e75ed040e015ef75f0d83db7e9555870","lmprev":"0000000000000000000000000000000000000000000000000000000000000000","lmseq":1,"note":"ä\n\"x\"","run_id":"r1","verdict":"pass"}
```

A reader takes a record with another method as "not checked", never as wrong. A record keeps its own bytes and hash when it is joined to another chain later: the joining record names it.

The chain's own records are events of the kind `chain` in `records/records.jsonl`, with `what`, `ts`, `aeon` (the version) and `nonce` (a word used once):

- `start`, the first one: `id` (a random name of the chain) and `files`, for every file that was there `{file, from, bytes, lines, sha256}`;
- `outside`: `files` as above, the lines that something else wrote since the last record;
- `half`: `files`, the rest of a write that was cut off;
- `join`: `joins`, the `number` and `lmhash` of the second record of a fork; its `lmprev` is the hash of the first. A fork is two whole records with one number and one `lmprev`: two systems wrote at once and neither saw the other's lock;
- `break`: `faults` (`kind`, `number`, `file`, `line`, `text`) and `more`. Its `lmprev` is the hash of the last record known, and its number comes after the highest known one, so that no number is given twice.

### Identities and signatures

Three things are signed, each with its purpose in front, so that one is never taken for the other:

| Purpose | The signed bytes |
|---|---|
| a statement | `aeon-statement/1`, a newline, and the record as canonical JSON without `sig` and the `lm...` members |
| a record in its place | `aeon-record/1`, a newline, and the record as canonical JSON without `lmhash` and `lmsig` |
| a command from elsewhere | `aeon-command/1`, a newline, and the envelope as canonical JSON without `sig` ([commands](#commands-from-elsewhere)) |

A statement is an event in `records/records.jsonl` of the kind `identity`, `created`, `strike`, `unstrike`, `flag` (with `status` `refused`), `dispute` or `host` (with `op`). Beside what it says it has:

| Member | |
|---|---|
| `signer` | the fingerprint of the key, `SHA256:...` as SSH writes it |
| `sig` | `METHOD BASE64` |
| `chain` | the `id` of the chain it is made for |
| `after` | `NUMBER:HASH` of the last record before it was made |
| `nonce` | a word used once |
| `machine` | the fingerprint of the machine whose `lmsig` the record must have. Without it the record must stand directly behind `after`. The `create` of a machine is signed in its place by the new key itself |

It is made and signed before the ledger is locked, as a person may take their time; the machine signs its place under the lock. It counts when the signature is good, `chain` is this one, the record `after` is there and stands before it, `nonce` was not used, the machine's signature of its place is good, the key was not retired before, and the signer may say it. Otherwise it stays, counts for nothing, and the reason is shown.

| Method | |
|---|---|
| `ed25519` | RFC 8032 |
| `ecdsa-p256-sha256` | `r` and `s`, 32 bytes each |
| `rsa-pss-sha256` | from 2048 bits, a salt of 32 bytes |
| `rsa-pkcs1-sha256` | from 2048 bits |
| `sshsig` | the bytes of `ssh-keygen -Y sign -n aeon-ledger`, with a key of one of these kinds; SHA-256, or SHA-512 as ssh-keygen does |

Another method is "refused, method unknown"; SHA-1 is refused.

`identity` has `op`: `create` and `add` (`name`, `kind`, `key` as one line of SSH, `keeping`, `model`; signed by the new key itself, or by the person who vouches), `vouch`, `retire`, `rotate` (`of`, the fingerprint it is about; `rotate` also `key`), `recovery` (the administrator names the public half `key` of their recovery key; it takes the place of the one before), `recover` (`of` is the administrator's lost key, `key` the new one) and `require` (`on`). A recovery key signs `recover` and nothing else, and `recover` is signed by nothing else. The first person who signs their own identity is the administrator, and `vouches` for the machine that was there. `created` has `run_id`, `by` and optional `for`, `task`, `agent`, `model`; it must be the first record of its run. A line without a number stands where the seal on it stands, in `records/records.jsonl` behind the number before it, and one without a seal behind all. `strike` and `unstrike` with `settles` settle a dispute.

A record of the kind `keyring` (`op` is `attach` or `detach`, `name`, and for `attach` the `sha256` of the file and how many `keys` it has) says that somebody attached a file of public keys to look up names. It is no statement and gives no key a right; where the file is stands only in `keyrings.json` on that computer.

`keeping` says where the private half is: `chip` (a security chip), `software` or `own` (the person's key for SSH). It is what the key says of itself, and proves nothing; a reader shows another word as it stands. A key in a chip is ECDSA P-256 and signs with `ecdsa-p256-sha256`, or is RSA with 2048 bits and signs with `rsa-pkcs1-sha256`.

Of two decisions on a run the administrator's settlement stands over the person's, and that over the orchestrator's; of the same rank the one with the later `after`.

One writer at a time holds a lock on `records/records.jsonl` (on Windows on one byte far behind its end, so that readers are not kept out). `chain.json` notes the last number, its hash, the length of each file, the hash of its last 4096 bytes (`tail`) and the lines of an older Aeon that came during the last write (`waits`), which the next writer seals. It only saves reading everything again: a writer reads what was added since, and all of it when the note is gone, a file became shorter, was written to without becoming longer or no longer has its `tail` where it was, or a file grew that Aeon itself adds nothing to.

`aeon ledger verify` checks the chain, `aeon ledger head` prints `NUMBER:HASH`; the [ledger manual](manual/ledger.md#aeon-ledger-verify---json---root-dir---head-numberhash---anchors-file-) says what neither can show.

### Commands from elsewhere

A command is a message in an envelope. `target` is the only kind so far: where an agent's share is to be by a date.

```json
{"chain":"5f0c9d1e7a3b4c628d90e1f2a3b4c5d6","made":"2026-12-23T20:30:00Z","message":{"agent":"Claude","ends":"2026-12-25T07:00:00Z","kind":"target","use":100,"why":"the reset is pressed then"},"nonce":"0d9c1b7e55aa4f0c8f6e2a1b3c4d5e6f","sig":"ed25519 BASE64","signer":"SHA256:...","until":"2026-12-23T21:30:00Z"}
```

| Member | |
|---|---|
| `message` | `kind`, `agent`, `why` (at most 200 characters), and `ends` (RFC 3339 with a zone, later than now, at most 60 days ahead) with `use` (1 to 100, 100 when missing), or `clear` with `true`. At most 4096 bytes |
| `signer`, `sig`, `chain`, `nonce` | as in a statement; `nonce` has at most 64 bytes |
| `made`, `until` | the time it counts, a week at most. `made` may be 5 minutes ahead of the reader's clock |

No other member may stand in either, and an envelope has at most 16384 bytes. A reader checks in this order: form and size, `chain`, the times, the key (a person or an orchestrator that somebody vouched for, not retired), the signature, and that no envelope in the records has its `nonce`. Any failure refuses it whole.

What is carried out is an event of the kind `target` in `records/records.jsonl`: `agent`, `ends` and `use` or `clear`, `why`, `by`, `way` (`signed`, or `local` for the account that the state dir belongs to) and `envelope`, whole, where there was one. Of several for one agent the one said last counts, by `made` of the envelope, else `ts`. It ends at `ends`, and when the provider's weekly window began after it was said. It is no reading.

### Hosts

A host is one computer. Every record names the one it was made on, in `host_id`, and an event of `events.jsonl` in `lmhost`, as CloudEvents allow no `_` in a name. The value is `ID#REVISION`, for example `desk#2`. The ID has up to 64 letters, digits and `.`, `_`, `-`; two that differ only in capitals are one. A record that was made before Aeon knew hosts, or by an older Aeon, names none and stays valid.

A revision is an event of the kind `host` in `records/records.jsonl`:

```json
{"event":"host","family":"windows","hardware":{"bios":"1.2.0","board":"Acme B1","cores":8,"cpu":["Acme 8-Core"],"disks":["Fast SSD 2000 GB"],"gpus":["Pixel 5"],"memory":["32 GB AC-32-X ACME at 4800"],"memory_gb":64,"nics":["Wire 2.5G"],"os":"Windows 11 10.0.26100","system":"Acme Tower","threads":16},"host":"desk","host_id":"desk#1","rev":1,"ts":"2026-12-23T08:00:00Z"}
```

| Member | |
|---|---|
| `host`, `rev` | the ID and the number of the revision, from 1. The number goes on when the ID changes |
| `hardware` | the parts. One that could not be read is null, and `missing` in it says why. Never a serial number, an address, or the name of the computer or a user |
| `family` | the kind of system that read them. Windows and WSL on one state dir are one host; each compares with what it read itself |
| `was` | the ID it had before |
| `same` | true: the host that was brought in with this ID is this computer. The two become one |
| `source` | `import`: brought in from another computer, unsigned |

A state dir has one host of its own. A revision counts when its number is higher than those before; one with another ID counts only with `was` or `same`. A host that was brought in is another computer.

**The machine's key and the host are one.** The `create` of a machine names its host in `host_id`, below the signature of the new key; the machine also signs (`lmsig`) every revision of its host. Whichever comes first ties them, `rotate` keeps the tie, and from then on a record that this machine signed and that names another host is refused. No key is made for a host record: where there is none yet, the first revision has no signature, and the `create` that follows names it.

With `op` `claims-earlier` the owner says that the records up to the number `to`, all from before the first host, are of this host (`host`). Once there is a person it is a statement of the administrator. The records stay as they are, and a reader says of their host that it was stated later.

`host.json` in the state dir only notes the revision that counts now and the day the parts were looked at last.

### Tools and accounts

An agent tool of this computer is an event of the kind `tool` in `records/records.jsonl`, signed by the machine like a host. It is written only when something is other than the last one for the same `tool` and `os_account` says:

```json
{"account":"team-main","account_mark":"p-1b2c3d","change":["first seen"],"event":"tool","host_id":"desk#1","os_account":"a-3fa9c1","provider":"anthropic","signed_in":"yes","tool":"claude","ts":"2026-12-24T08:00:00Z","version":"2.1.286"}
```

| Member | |
|---|---|
| `tool`, `provider`, `version` | the command line tool, whose it is, and its version |
| `os_account` | the mark of the account of the system: `a-` and six hexadecimal digits |
| `signed_in` | `yes` or `no`; absent when the tool does not tell |
| `account` | the nickname of the account at the provider, when the owner gave one |
| `account_mark` | the mark of that account, `p-` and six digits, when the tool states its ID |
| `change` | what is other than before: `first seen`, `version`, `sign-in`, `account`, `nickname`, `gone`, `back` |
| `gone` | true: the tool is no longer there |

Run records (`start`, `end`, `task-start`, `task-end`), readings (`probe`, `balance`, `quota`, `quota-error`) and targets carry `os_account` and `account`, a run's events in `events.jsonl` `lmosaccount` and `lmaccount`. `account` is the nickname, or the mark while there is none. A value that is neither a mark nor a nickname is refused. A record from before says nothing about accounts and stays valid.

A mark is the first six hexadecimal digits of SHA-256 over `aeon-mark/1`, the salt, the letter and the account, each on a line of its own. For the system the account is its SID on Windows, and the machine ID and user number on Linux; for a provider it is the provider's name and the ID that the tool states. The salt is a random number in the state dir and in no record: without it a mark can be compared with others of the same ledger and with nothing else.

A `probe` whose figure and reset are those of the last one of its agent and window is not written. The next that is has `held`: `used_pct`, `resets_at`, `source` and `until`, the time the figure before was read last.

### Chats

The start of a conversation of `aeon chat` is an event of the kind `chat` in `records/records.jsonl`:

```json
{"effort":"high","event":"chat","host_id":"desk#1","label":"Aeon @ 1a2b3c4d","model":"model-a","provider":"Claude","session":"0b6a3c1e-5d2f-4a7b-9c8d-1e2f3a4b5c6d","ts":"2026-12-24T08:00:00Z","what":"start"}
```

`session` is the ID of the session at the provider's own tool and `label` what it is called there: `Aeon @ ` and the first eight characters of the ledger's ID. `model` and `effort` are those it began with, absent where the tool took its own. `what` is `start`, or `moved` when the tool went on with the conversation under another ID; `from` is then the ID before. No record holds a word of what was asked or answered.

### Outside notes

`aeon ledger anchor` keeps the head in files outside of the state dir, one JSON object per line, canonical and in ASCII:

```json
{"format":"aeon-anchor/1","hash":"1e3a361cb17c906673960febfec02c77e75ed040e015ef75f0d83db7e9555870","ledger":"5f0c9d1e7a3b4c628d90e1f2a3b4c5d6","number":1,"time":"2026-12-20T12:00:00Z"}
```

| Member | |
|---|---|
| `format` | the name of the format and its version |
| `ledger` | `id` of the chain's `start` record, a random name |
| `number`, `hash` | `lmseq` and `lmhash` of the last record when the note was made |
| `time` | when that was, UTC |

A line never has a path or the name of a user, computer, task or agent. Lines are only added. One that follows half a line begins with a newline, and empty lines mean nothing. A reader ignores members it does not know, counts lines of another `ledger` and of a later version, and takes any other line as no note.

A note fits when the chain has that number with that hash. When the number is not there the chain was cut off; when it has another hash, the chain was made anew after the last note further up in the same file that fits. The places are in `anchors.json` in the state dir, with the last note of each, its count of lines and its length, by which a place that went backwards shows. That file is changed only under the chain's lock. A writer claims the places that are due under the lock and adds the line after it let go, so that many writers add one line and none waits.

## The monitor shows only what it recognises

A known A2A state, a known CDEvents type, a known usage or extension name. Unknown types and fields are kept in the event log and never shown: an unknown type alone makes no row; an unrecognised `dev.cdevents.change.*` or `testcaserun.*` stage leaves the stage cell blank, never a guess. The line is

```
T1347q  finished-unreviewed  1m34s  idle 1m15s  tokens 251004:52873  cost -
```

with tokens as input:output (`-` for a side not reported) and cost `$0.42` exact, `≈$1.80` plan share, `≈$2.10 api` estimate, `-` unknown. Elapsed and idle come from the OS.

## Not here yet

Authentication between machines (on hold), Agent Card enrolment fields, and retention of the event log.
