<!-- SPDX-License-Identifier: BSD-3-Clause -->

# Command selection

Replace uppercase placeholders. Keep the same log root across supervisors
(default `logs`). Use a fresh child directory per attempt.

| Need | Invocation |
| --- | --- |
| Wrap a worker and capture its tree | `aeon run --agent NAME --task ID::Website --run-id RID --log DIR --title TEXT --prompt FILE --role code --size medium --timeout SECS --error-pattern TEXT --accept CHECK -- PROGRAM ARGS` |
| The same without a window; it prints the run's ID as soon as the run has begun, and the run goes on when the caller ends | `aeon run --background --agent NAME --task ID::Website --run-id RID --log DIR -- PROGRAM ARGS` |
| What a run prints, as it prints it, until the run ends | `aeon log --follow RID [--root DIR]` |
| Dispatch an A2A task (id TASK::PROJECT, liminal.* metadata) | `aeon run --a2a FILE` (`--a2a -` reads stdin; see docs/PROTOCOL.md) |
| Publish a delivery stage for a task | `aeon event EVENT --task ID::Website --subject BRANCH --repo REPO` (EVENT such as change.merged; also `aeon event EVENT --task ID::Website --outcome success --reason TEXT --agent A --model M --effort E --run-id RID`) |
| Say that a run's task landed, or was rejected | `aeon event change.merged --task ID::Website --run-id RID --repo REPO --commit SHA --added N --removed N --test-lines N --code-lines N --cost USD --title TEXT --reviewer NAME --at TIME` (TIME when it landed, for one told later: RFC 3339, not before the run ended); `aeon event change.abandoned --task ID::Website --run-id RID --reason rejected` |
| Aeon's A2A Agent Card | `aeon card` |
| Send a dispatch request to the aeon-dispatch node (`--dry-run` prints it) | `aeon dispatch --agent codex --task T1::Website --brief briefs/T1.md --base main --dry-run` |
| Installed agent CLIs, versions and probe readings | `aeon scan [--root DIR]` |
| Which tool is signed in to which provider account, for which system account, since when | `aeon tools [--root DIR] [--json]` |
| Nicknames and pairs of accounts (only the owner does this, and it is refused inside a run) | `aeon tools name TOOL NICKNAME`, `aeon tools name TOOL --clear`, `aeon tools pair SYSTEM-ACCOUNT`, `aeon tools unpair SYSTEM-ACCOUNT` |
| Who used how much of a shared provider account, and what was used outside Aeon | `aeon report usage [text\|json] [--root ROOT] [--day YYYY-MM-DD]` |
| Standards, versions and types understood | `aeon protocols` |
| Recompute totals after exit | `aeon run --summary DIR` (repeat `--error-pattern TEXT` for extra failure strings) |
| Why a run or a benchmark attempt ended as it did | `aeon run --explain RID [--root ROOT] [--json]` (what was asked, what happened, likely cause, whose fault, what to do next, and what an old record did not keep) |
| Blank the secrets in run logs written before Aeon did so itself | `aeon log --scrub RID [--root ROOT] [--json]`, or `--all` for every run; it only counts until `--yes` is added |
| Take invalid runs or benchmark attempts out of every figure | `aeon strike RID... --reason TEXT [--fault setup] [--root ROOT] [--json]` (the fault is setup, provider or record; adds a record, deletes nothing) |
| Preview matching failures, then add `--yes` to apply | `aeon strike --where --agent NAME --cause CAUSE --match TEXT --reason TEXT [--yes] [--include-landed]` |
| Say that a run counts, or does not (only the person it is for, or the orchestrator that created it with `--by`) | `aeon validate RID... [--reason TEXT] [--by NAME] [--json]`, `aeon invalidate RID... --reason TEXT [--fault setup] [--by NAME] [--json]` |
| Say that a decision about a run is wrong; the administrator settles it | `aeon dispute RID --reason TEXT [--evidence TEXT] [--by NAME] [--json]`, `aeon dispute --list [--json]`, `aeon dispute RID --settle valid --reason TEXT` |
| Who may sign, with which key (`create` and `add` make one, `vouch` trusts one, `retire` and `rotate` end a key) | `aeon identity list [--json]`, `aeon identity create NAME --kind orchestrator --model MODEL`, `aeon identity add NAME --public-key FILE`, `aeon identity vouch NAME`, `aeon identity retire NAME --reason TEXT`, `aeon identity rotate NAME` |
| Replace the administrator's lost key (the person does this themselves) | `aeon identity recovery --file FILE` makes the recovery key, `aeon identity recover --file FILE` uses it |
| Whose key a fingerprint is (exit 3: no name known) | `aeon identity lookup FINGERPRINT [--json]` (a part of 6 characters is enough), `aeon identity lookup --key FILE` |
| Whose key it is, asked over the network at the addresses the user set (only when the user wants that) | `aeon identity lookup FINGERPRINT --online [--source NAME] [--save NAME] [--json]` (a whole fingerprint, `SHA256:...` or 40 or 64 hex digits; exit 1: an address did not answer), `aeon identity source list [--json]`, `aeon identity source add NAME URL [--kind ssh\|pgp]`, `aeon identity source remove NAME` (`add`, `remove` and `--save` not from inside a run) |
| Names from the user's own file of public keys, only to look them up | `aeon identity keyring attach FILE [--name NAME]`, `aeon identity keyring list [--json]`, `aeon identity keyring detach NAME` (attach and detach not from inside a run) |
| Which security chip this computer has for keys, why it can't be used, and which keys have to be moved in time (nothing is made) | `aeon doctor [--json]` |
| The settings of this account, each with its value and where that comes from | `aeon config list [--json]`, `aeon config get NAME`, `aeon config path` |
| What of Aeon is set up on this computer, what is missing and which command sets it (exit 4: something is) | `aeon setup --check [--json]` |
| Set it up with questions; for a person at a terminal, not from inside a run | `aeon setup` (or `aeon --setup`) |
| Copy this program into the account's own folder of programs | `aeon install [--to DIR] [--replace]` |
| Change one for the person who asks for it (not from inside a run) | `aeon config set NAME VALUE`, `aeon config unset NAME` |
| Ask for signatures on every task, result and decision (off by default) | `aeon identity require on` |
| Whose task a run is, signed before it starts, for runs without `aeon run --orchestrator NAME --for PERSON` | `aeon record created --run-id RID --orchestrator NAME [--for PERSON] [--task T] [--agent A] [--model M]` |
| Report a problem with evidence | `aeon flag RID --by MODEL --reason TEXT [--evidence LINE] [--fix TEXT] [--fault setup]` |
| Review by the one who may decide (`--by NAME` for an orchestrator), and batch details | `aeon flag --list`, `aeon flag --accept ID`, `aeon flag --refuse ID`, `aeon strike --list BATCH`, `aeon strike --undo BATCH` |
| Let them count again, or list what is left out and why | `aeon strike --undo RID...`; `aeon strike --list [--json]` |
| Current and retained runs | `aeon runs --json --root ROOT --policy FILE` |
| Initial rows then state transitions | `aeon watch --json --root ROOT --policy FILE` (Ctrl-C ends observation) |
| Cancel a unique live attempt, or end what a run left behind (`zombie` orphan or leftover) | `aeon stop RID --root ROOT` |
| Send a run TERM or INT (its graceful stop) | `aeon signal RID TERM --root ROOT` |
| Pause local Aeon runs for 50 minutes, or one agent, task or run until resumed | `aeon pause 50m`, `aeon pause --agent NAME`, `aeon pause --task ID`, `aeon pause RID --json` |
| Release the global hold and resume all runs, or resume one | `aeon resume`, `aeon resume RID` |
| Experimental freeze and resume by log folder (off for now, as are halt, priority and slow) | `aeon freeze RID --root ROOT`, `aeon resume RID --root ROOT` |
| Experimental: end the processes of a run whose tool can go on with its session, to give its memory back, and let it go on later (off for now, like freeze) | `aeon hibernate RID [2h]`, `aeon wake RID`; `aeon hibernate --list` shows what sleeps, `aeon hibernate RID --dry-run` what would come free |
| Halt a run or a task Aeon did not start | `aeon halt RID` (asks nothing; what still runs after 30 s is ended) |
| Set processor and memory priority of a running task | `aeon priority RID low` (high, normal, low or idle; the computer's priority, not an order of tasks) |
| Slow a running task to a share of the processor, and give it full speed again | `aeon slow RID [--cpu PERCENT]`, `aeon slow --off RID` |
| Installed version | `aeon --version` |
| The options of one command, or of one of its actions | `aeon help COMMAND` |
| Agent CLIs found by the last scan | `aeon --installed [--json]` |
| Human terminal view | `aeon top [--refresh 500ms]` (100ms to 10s, 2s by default; F1 lists the keys, F3 opens Freeze, Halt, Strike, Priority and Slow for the selected row, F4 the sorting and folding of the table, F5 reads every provider's account figures now, `<` and `>` set the minutes between two such readings for the selected provider, F10 or q quits) |
| The same view without a window, in front, for a service manager (`aeon top` shows it, `aeon top --quit` ends it) | `aeon serve` |
| That view as a service of systemd, OpenRC or Windows, always as the user (install and remove only when the user asks, not from inside a run; exit 4: nothing is done yet, and the printed commands are for the user's root or administrator) | `aeon service print [--system [--user NAME]]`, `aeon service status`, `aeon service install [--dry-run]`, `aeon service remove [--dry-run]`; on Windows also `aeon service install --sign-in` |
| The same in panels with graphs, an inspector and who writes to the ledger | `aeon top --look` (needs 80x22, else it shows the classic view; `--refresh` goes with it) |
| zsh completion function | `aeon completions zsh` (prints the zsh completion function; save it as a file named for it in a directory on fpath) |
| Deep collection | `aeon deep status`, `aeon deep start`, `aeon deep stop` |
| Read-only MCP over stdio | [`aeon mcp --root ROOT`](mcp.md) |
| Weekly report | `aeon report weekly json --root ROOT` |
| Single agent report | `aeon report agent --agent NAME json --root ROOT [--day YYYY-MM-DD]` |
| Read the cached market basket | `aeon market basket --json` |
| Local token usage since an RFC3339 instant | `aeon sessions --agent codex --json --since 2026-01-01T00:00:00Z` |
| Replay one ledger file | `aeon ledger --json FILE` |
| Rebuild the transaction database ROOT/records.db | `aeon ledger build --root ROOT` (prints records, rows, skips, total $) |
| Newest plan usage reading per agent and window (Grok and Codex local logs and recorded probes; updates records.db in the state dir) | `aeon quota --json` |
| Move the date an agent's pace counts to, when the user says its week ends early | `aeon target NAME 100 --by "2026-12-24 23:00" --why TEXT --root ROOT` (`--clear` takes it back; `aeon target --json` shows what holds; refused inside a run; it presses nothing at the provider) |
| Put such a message into a signed envelope for another ledger | `aeon sign FILE --as NAME --for 1h --ledger ID` (prints the envelope) |
| Carry out an envelope once | `aeon apply FILE --dry-run --json --root ROOT` (exit 0 done, 4 no right, 10 to 15 the check that refused it) |
| Aeon's own agent registry | `aeon agents list --json` |
| Enrol an agent and its model·effort pairs | `aeon agents add NAME --host openrouter --pair MODEL=E1,E2` |
| Change an agent's models, pairs or defaults | `aeon agents set NAME --pair MODEL=E1,E2 --default M --effort E --cli C` |
| Leave an agent you no longer use out of pace, quota and profile, or take it back | `aeon agents set NAME --retired yes` (or `no`) |
| Remove an agent from the registry | `aeon agents remove NAME --root DIR` |
| Enrol every agent of a roster file once | `aeon agents import FILE` |
| Say one message, read from standard input, in the one lasting chat with a provider; its tool gets no tools, and no text is kept | `aeon chat PROVIDER [--model MODEL] [--effort EFFORT] [--new]` (the next call goes on in the same conversation; `--new` begins another) |
| The providers of the chat with models, efforts, each session's name and ID, and what is not available and why | `aeon chat --list` |
| True cost per task (runs, failed attempts, orchestration share) | `aeon ledger cost --json --root ROOT` (rebuilds records.db first, keeping survival rows) |
| Lines per 10 cents (L/10¢) and value per task, agent and model at 0/7/30/90 days | `aeon ledger report --json --root ROOT` (reads records.db as stored; without `--json`, a text table) |
| Archive closed ledger files and old log days (verified, then removed) | `aeon ledger archive --root ROOT [--older-than 14] [--dry-run]` (run `aeon ledger build` first; prints what moved, what stayed and why, bytes saved) |
| Restore one archived log file | `aeon ledger archive --extract logs/<day>/PATH --root ROOT` (never overwrites) |
| Check that no record was changed, taken out, put in or moved | `aeon ledger verify --root ROOT [--json] [--head NUMBER:HASH] [--anchors FILE]` (writes nothing; exit 0 whole, 3 broken, 4 whole with lines from outside the chain that no record has sealed, refused signatures, a `records.db` that differs or an outside place that lost notes, 1 not checked) |
| Number and hash of the last record, to keep on another machine | `aeon ledger head --root ROOT [--json]` (one line `NUMBER:HASH`; give it to the verify command's `--head` later) |
| Keep that by itself in a file on another disk or machine | `aeon ledger anchor add NAME FILE --root ROOT [--every 1h]` (the user chooses the place; `aeon ledger anchor list --json` shows places and failures, `aeon ledger anchor now` adds a line at once, `aeon ledger anchor print` prints it, `aeon ledger anchor remove NAME` stops) |
| Fill landing test/code splits and survival (incremental, nightly) | `aeon ledger survival --root ROOT --repo DIR` (repeat `--repo`; `--budget SECS`, default 1200, stops cleanly and leaves the rest for the next run; only source paths are blamed, the rest counted as `skipped`; commit ids looked up in a per-repo index; progress on stderr; prints landings, unresolved, checks added, pending, repos indexed, left) |
| Audit survival rows against last night's copy | `aeon ledger audit --root ROOT [--prev DB] [--out FILE]` (flags `rise:`, `drop:` over 50% between consecutive checks, `unresolved:` = resolution tried and failed; landings not reached yet print `pending: N` and runs whose records name no agent `no agent: N`, no flags; last line `RESULT: OK` or `RESULT: FLAGS n`) |
| The nightly ledger run | `aeon ledger nightly --root ROOT [--repo DIR]... [--repos-under DIR]... [--budget 1200] [--older-than 14]` (prev.db, build, survival, audit, archive into logs/ledger-survival/<day>/; prints `RESULT: OK|FLAGS n`, or `RESULT: ERROR` and exit 1) |
| List the built-in reports | `aeon report list` |
| The Productivity Monitor (hourly report) as JSON | `aeon report hourly json --root ROOT [--day YYYY-MM-DD]` |
| The ledger report through the reports module | `aeon report ledger json --root ROOT` (the same document as the ledger report command with its JSON flag) |
| UTC daily cost and landed work | `aeon history --json --days 7` (1–30 days, updates local history) |
| Read cached comparison rates | `aeon market show --json` |
| Rebuild rates from saved sources | `aeon market refresh --saved DIR --offline --date YYYY-MM-DD` |
| Record a quota reading | `aeon record probe --agent A --window weekly --used-pct N --resets-at T` |
| Store Claude's plan share from Claude Code | `aeon record statusline` (reads the JSON of a status line on standard input; see [Claude's own figures](../../docs/manual/usage.md#claudes-own-figures) for setup) |
| Record an account balance | `aeon record balance --agent A --usd-remaining N --note opening` |
| Record a ledger event | `aeon record event JSON` |
| Record an agent from recorded history | `aeon record instance --agent A --client claude [--host subscription\|openrouter] [--model M [--effort E] [--runs N]] [--first-seen T] [--last-seen T]` (into instances.db; widens only, adds no live row) |
| Record a settings or task file | `aeon record file NAME PATH` |
| Take only the listed projects (one name a line; without a list any name will do) | `aeon record file projects PATH` |
| Write a Pacific day/week snapshot | `aeon export --brief FILE --day YYYY-MM-DD` (exclusive end date, defaults to today) |

ROOT defaults to the state dir (AEON_HISTORY_DIR, else `.aeon` under
LOCALAPPDATA or HOME) wherever a command reads recorded data; for `runs`,
`watch`, `stop` and `signal` it is the run log folder, and so it is for `freeze`, `resume`,
`halt`, `slow` and `priority`, which without it look where the event log says runs log. Session adapters also accept `claude`,
`grok`, `deepseek`, `gemini-ag` and `gemini-cli`. The last three read dispatch data here.
Omit `--since` for all available sessions. Market refresh without offline
mode may fetch missing feeds and requires network permission.

For launch, options between `--log DIR` and `--` are optional. The timeout
is in seconds. Hard limits for small, medium and large are 2/4/6 hours for
`code` and 1/2/3 for `review`. Defaults are code and medium. Output goes to
`stdout.log` and `stderr.log` alongside `actions.jsonl`. Error patterns help
identify output consisting entirely of failed calls.

Supervision policy is optional. Recheck flags with a snapshot since a flag
change alone need not trigger watch output. Stop asks the owning wrapper to
signal its tree, with forced cleanup after up to 30 s. Verify the stopped
end. On ambiguity or no acknowledgement, check root, ID and wrapper status
before escalating. Never signal a PID copied from a log.

## The computer

- `aeon machine [--json]` prints how loaded the computer is and a grade from F to AAA for how well it suits the agents' work, by the share of working time in which a resource was short; no grade until 30 stretches of ten minutes. Ask it before starting one more build at once.
- `aeon machine record [--minutes N] [--json]` takes the readings where no `aeon top` runs. `aeon machine off` ends them, `aeon machine on` begins again.
- `aeon host list [--root ROOT] [--json]` and `aeon host show [ID] [--root ROOT] [--json]` show the computers that records were made on, with their parts in every revision. Records name theirs as `ID#REVISION`.
- `aeon host name ID [--same] [--root ROOT] [--json]` names this computer; `--same` says that it is the one brought in with this ID. `aeon host claims-earlier [--root ROOT] [--json]` says that records without a host are of it. Both are the user's word: only when they ask, never inside a run.
- `aeon host import FILE [--root ROOT] [--json]` brings in hosts of other computers, one JSON object per line.
- `aeon rating --host ID`, `aeon profile --json --host ID` and `aeon report NAME json --host ID` take the results of one computer; `aeon rating --by-host` gives each, and so do the other two. Without either, say when `hosts` is in the figures: times and speeds of several computers do not compare.

## Benchmarks and profiles

- `aeon bench schedule --json --roster FILE --root BENCH` plans jobs without launching them. BENCH defaults to the state dir's bench folder, for `run` and `report` too. Supply a JSON array with one entry per agent. Check readiness and quota before dispatch.
- `aeon bench run --mode benchmark --agent NAME [--model NAME] [--provider NAME] [--suite core] [--template ID] [--trials N] [--context SPEC] [--trial-index N] [--price IN,OUT] [--answer-limit TOKENS] [--max-usd D] [--timeout S] [--root BENCH] [--resume DIR] [--effort low|medium|high] [--log off|error|warn|info|debug|trace] [-- COMMAND ARGS]` launches 1 to 10 trials per task (default 3). With missing usage, a spend cap reserves the answer limit including thinking at the output price per million tokens. A capped pass stops if it cannot calculate that reserve. `--log` (or `AEON_LOG`; default `error`) sets how much of the pass is told on stderr; stdout is the result alone at every level. Benchmarking runs only in benchmark mode: `bench run` without `--mode benchmark` is refused, and no other command starts a bench pass. The custom command receives the prompt as its last argument. Other suites are calibration, calibration-rust, calibration-t3-py, calibration-t2 and calibration-t1 (multi-file crates). Resume keeps the judged attempts of a stopped pass; effort (Codex only) is passed to the CLI.
- `aeon bench verify --suite NAME` (local compilers only, no model) checks every snapshot fails its hidden checks and visible example and every answer passes both; see json.md for its output. Calibration refuses a suite whose hash is not recorded as verified.
- `aeon bench book add --from FILE.jsonl --out DIR` checks tasks the user wrote and adds the good ones to a private book. `aeon bench verify --suite own-DOMAIN --book DIR` checks one of its suites; `bench run` and `bench import` take `--book DIR` too. `aeon bench book pilot RESULTS` names tasks that every model or none solved.
- `aeon bench rate --mode benchmark --agent NAME [--model NAME] [--effort low|medium|high] [--role coder|reviewer|tester|ui-docs] [--minutes N] [--parallel N] [--max-usd D] [--seed S] [--json]` rates an agent within N minutes (default 10, all roles, 3 at once): a score per role from 0 to 100 with a 95% interval, and a letter from 30 judged tasks on. It is refused without `--mode benchmark`, for an agent held off, and below 5% of a quota window.
- `aeon rating [--agent NAME] [--role R] [--history] [--host ID|--by-host] [--json]` reads test and work ratings from state. It never starts a benchmark.
- `aeon bench run --mode benchmark --agent NAME --suite role-reviewer` asks for a JSON array of findings in findings.json. The grader matches each finding to at most one defect with the same file and kind within three lines.
- `aeon bench import RESULT-DIR [--root ROOT] [--json]` backfills tune state from one calibration or reviewer result folder or a directory of them. ROOT defaults to the state dir. Repeating an import counts each run ID once. Import skips void results, preserves placements and records no new spend.
- `aeon bench report --json --root BENCH` compares complete batches by suite, model, provider, measurement and trial count over the week, month and full history.
- `aeon bench failures [--root ROOT] [--ledger FILE|DIR] [--json]` ranks model, role, prompt and task features by failure rate relative to each kind's base rate. ROOT defaults to the state dir. The ledger defaults to ROOT/records. Check counts and Wilson intervals before interpreting lift. The unknown list identifies failures to investigate.
- `aeon profile --json [--agent NAME] [--root ROOT] [--host ID|--by-host] [--routing FILE] [--brief FILE]` combines published results, local trials and judged work. The optional paths write routing and brief data.

## Queue, prompts and calibration

- `aeon queue tag TASK [--kind K] [--scope S] [--context C] [--checkable X] [--root DIR]`: set validated tags on the task's queue row(s).
- `aeon queue list [--agent X] [--root DIR] --json` prints rows with tags, tier and `split_or_route_up`.
- `aeon prompt compile TASK [--tier T1|T2|T3] [--level 0-10] [--template ID] [--repo DIR] [--root DIR] [--json]` prints the tier prompt (T1 brief, T2 300 words, T3 150 words, file and test inlined); exit 2 with `advice` split or route-up when the task is too big.
- `aeon prompt ab [--agent X] [--root DIR] --json` compares templates per agent·model (landed rate, empty-diff rate, lines per dime, n, 95% intervals) over judged runs (archive included); a winner needs n >= 10 for every candidate and a landed interval wholly above each other's, is kept in tuning-state.json, and is dropped when the intervals overlap again.
- `aeon prompt set --agent X [--model M] [--template ID] [--level N] [--clear] [--root DIR]` is your override, honoured over A/B and calibration picks and logged (history and records/prompt-events.jsonl); `--model` limits it (and `--clear`) to that model.
- `aeon prompt select --agent X --model M --json [--run-id ID]`: with no kept winner the template arm is drawn from the run id (a stable hash).
- `aeon prompt tune-step [--agent X] [--metric landed|lpd] [--setpoint V] [--dry-run] [--root DIR] --json` decides the scaffolding level per agent·model on a window of 20-30 judged runs at the current level (20 new since the last decision): one level, only when the Wilson 95% interval of the scope-stratified landed rate (or the ledger's L/10¢ for lpd; unknown cost = unknown) excludes the setpoint, lowering only while the lower level is not known to cost more per landed run; frozen during a tune probation; changes are logged as event=prompt_level. A `aeon prompt set --agent X [--model M] --level N` freezes the level until `--clear`.
- `aeon tune --agent X [--model M] [--setpoint V] [--dry-run | --mode benchmark --approved TOKEN] [--max-usd D] [--effort-sweep | --context-sweep] [--log LEVEL] [--root DIR] [--json]` is a dry run unless `--approved` is given; a real pass also needs `--mode benchmark` (refused without it): it prints `plan` (per agent: attempts, est_tokens, est_usd, max_usd, quota_used_pct, suites and hashes; refused agents: off.json, quota over 50% or unknown) and `approval_token`. A real pass that calibrates needs `--approved TOKEN` from a dry run of the same plan under 24 h old (logged as event=tune_approved). A preflight (CLI found, login or key, python and rustc; no model call) runs before attempt 1, and a browser or opener in a run's process tree ends the pass. The effort sweep (Codex) also runs each effort over every tier's set and stores the difficulty cut-offs (`tune.effort_cutoffs`) for an effort classifier to read. Calibration uses each tier's own set (bench::tier_suites: T3, T2, T1), the oldest template per tier, 3 trials; the unit is the task (passes on 2 of 3), Wilson 95% on tasks: pass when the low end >= setpoint - 0.10, fail when the high end < setpoint, else unresolved (no move). Void (error, nothing written but spend) when harness errors (`launch`, `tui`, `timeout`, `provider`) pass 10% of attempts, a task has under 2 judged trials, or under 20 tasks are judged. OpenRouter agents stop at the dollar cap (unknown cost = $0.05 an attempt). Spend goes to records/calibration.jsonl on every exit; state is merged per agent under tuning-state.json.lock; a broken state file stops the pass and is left as it is. Gains are the fixed PID constants. Probation as before (10-30 runs, graduate at low end >= setpoint - 0.15, drop a tier at high end < setpoint, `stuck` after two T3 failures). `--context-sweep` (with `--agent`, a tuned agent) runs the CLI's context grid instead of a calibration: aider agents (`*-OR`) 7 settings (map-tokens 1024/0/2048/4096 with the target alone in the chat, the target plus neighbours or all task files with the visible test read-only, chat history capped at 1024), Codex 3 (the model_auto_compact_token_limit config: default/32000/64000), Grok and Gemini-AG none (refused). T3, plus T2 when placed at T2 or above; 3 trials with the trial loop outside and settings rotated each trial; the setting is in each result's harness fingerprint (`context`). The pick, `tune.context_best` (keyed by model), is the cheapest $/pass among settings not shown worse than the top one by a paired per-task comparison; dispatch only prints it (`prompt select`), never applies it.
- `aeon tune show [--agent X] [--root DIR] [--json]` serves the stored tuning parameters per agent (model, effort, temperature, top_p, top_k, seed, tier, template, level, gains, pid, tune, winners) from tuning-state.json; read only, Aeon never applies them (MCP: `tuning`).
- `aeon tune --all --due [--setpoint V] [--dry-run | --mode benchmark --approved TOKEN] [--max-usd D] [--log LEVEL] [--root DIR] [--json]` recalibrates each tuned agent whose weekly quota reset came after its last calibration: it always measures the current tier, demotes only on its fail, promotes only when the tier above passes, else holds; a move reversing last cycle's move needs two cycles (`pending_move`). A tier change starts a 5-run probation; a new model re-tunes in full; untuned agents in the run records get a full calibration. Agents held in `config/off.json` are refused in every path.
- `aeon prompt select --agent X --model M [--task T] [--prompt-out FILE] [--repo DIR] [--root DIR] --json` gives the prompt_class, tier and template_version dispatch records (`--env` prints DISPATCH_PROMPT_CLASS/DISPATCH_TIER/DISPATCH_TEMPLATE_VERSION/DISPATCH_PROMPT_LEVEL/DISPATCH_PROMPT_APPLIED lines). T660: `--prompt-out FILE [--repo DIR]` with `--task` writes the compiled prompt (DISPATCH_PROMPT_FILE, APPLIED=1); otherwise tier, template and level are `advisory`.
