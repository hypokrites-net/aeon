<!-- SPDX-License-Identifier: BSD-3-Clause -->

# Command selection

Replace uppercase placeholders. Keep the same log root across supervisors
(default `logs`). Use a fresh child directory per attempt.

| Need | Invocation |
| --- | --- |
| Wrap a worker and capture its tree | `aeon run --agent NAME --task ID::Zeta --run-id RID --log DIR --prompt FILE --role code --size medium --timeout SECS --error-pattern TEXT --accept CHECK -- PROGRAM ARGS` |
| Dispatch an A2A task (id TASK::PROJECT, liminal.* metadata) | `aeon run --a2a FILE` (`--a2a -` reads stdin; see docs/PROTOCOL.md) |
| Publish a delivery stage for a task | `aeon event EVENT --task ID::Zeta --subject BRANCH --repo REPO` (EVENT such as change.merged; also `aeon event EVENT --task ID::Zeta --outcome success --reason TEXT --agent A --model M --effort E --run-id RID`) |
| Say that a run's task landed, or was rejected | `aeon event change.merged --task ID::Zeta --run-id RID --repo REPO --commit SHA --added N --removed N --test-lines N --code-lines N --cost USD`; `aeon event change.abandoned --task ID::Zeta --run-id RID --reason rejected` |
| Aeon's A2A Agent Card | `aeon card` |
| Send a dispatch request to the aeon-dispatch node (`--dry-run` prints it) | `aeon dispatch --agent codex --task T1::Zeta --brief briefs/T1.md --base main --dry-run` |
| Installed agent CLIs, versions and probe readings | `aeon scan [--root DIR]` |
| Standards, versions and types understood | `aeon protocols` |
| Recompute totals after exit | `aeon run --summary DIR` (repeat `--error-pattern TEXT` for extra failure strings) |
| Current and retained runs | `aeon runs --json --root ROOT --policy FILE` |
| Initial rows then state transitions | `aeon watch --json --root ROOT --policy FILE` (Ctrl-C ends observation) |
| Cancel a unique live attempt | `aeon stop RID --root ROOT` |
| Send a run TERM or INT (its graceful stop) | `aeon signal RID TERM --root ROOT` |
| Installed version | `aeon --version` |
| Agent CLIs found by the last scan | `aeon --installed [--json]` |
| Human terminal view | `aeon top` (F1 lists the keys, F10 or q quits) |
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
| Aeon's own agent registry | `aeon agents list --json` |
| Enrol an agent and its model·effort pairs | `aeon agents add NAME --host openrouter --pair MODEL=E1,E2` |
| Change an agent's models, pairs or defaults | `aeon agents set NAME --pair MODEL=E1,E2 --default M --effort E --cli C` |
| Remove an agent from the registry | `aeon agents remove NAME --root DIR` |
| Enrol every agent of a roster file once | `aeon agents import FILE` |
| True cost per task (runs, failed attempts, orchestration share) | `aeon ledger cost --json --root ROOT` (rebuilds records.db first, keeping survival rows) |
| Lines per 10 cents (L/10¢) and value per task, agent and model at 0/7/30/90 days | `aeon ledger report --json --root ROOT` (reads records.db as stored; without `--json`, a text table) |
| Archive closed ledger files and old log days (verified, then removed) | `aeon ledger archive --root ROOT [--older-than 14] [--dry-run]` (run `aeon ledger build` first; prints what moved, what stayed and why, bytes saved) |
| Restore one archived log file | `aeon ledger archive --extract logs/<day>/PATH --root ROOT` (never overwrites) |
| Fill landing test/code splits and survival (incremental, nightly) | `aeon ledger survival --root ROOT --repo DIR` (repeat `--repo`; `--budget SECS`, default 1200, stops cleanly and leaves the rest for the next run; only source paths are blamed, the rest counted as `skipped`; commit ids looked up in a per-repo index; progress on stderr; prints landings, unresolved, checks added, pending, repos indexed, left) |
| Audit survival rows against last night's copy | `aeon ledger audit --root ROOT [--prev DB] [--out FILE]` (flags `rise:`, `drop:` over 50% between consecutive checks, `unresolved:` = resolution tried and failed; landings not reached yet print `pending: N`, not a flag; last line `RESULT: OK` or `RESULT: FLAGS n`) |
| The nightly ledger run | `aeon ledger nightly --root ROOT [--repo DIR]... [--repos-under DIR]... [--budget 1200] [--older-than 14]` (prev.db, build, survival, audit, archive into logs/ledger-survival/<day>/; prints `RESULT: OK|FLAGS n`, or `RESULT: ERROR` and exit 1) |
| List the built-in reports | `aeon report list` |
| The Productivity Monitor (hourly report) as JSON | `aeon report hourly json --root ROOT [--day YYYY-MM-DD]` |
| The ledger report through the reports module | `aeon report ledger json --root ROOT` (the same document as the ledger report command with its JSON flag) |
| UTC daily cost and landed work | `aeon history --json --days 7` (1–30 days, updates local history) |
| Read cached comparison rates | `aeon market show --json` |
| Rebuild rates from saved sources | `aeon market refresh --saved DIR --offline --date YYYY-MM-DD` |
| Record a quota reading | `aeon record probe --agent A --window weekly --used-pct N --resets-at T` |
| Record an account balance | `aeon record balance --agent A --usd-remaining N --note opening` |
| Record a ledger event | `aeon record event JSON` |
| Record an agent from recorded history | `aeon record instance --agent A --client claude [--host subscription\|openrouter] [--model M [--effort E] [--runs N]] [--first-seen T] [--last-seen T]` (into instances.db; widens only, adds no live row) |
| Record a settings or task file | `aeon record file NAME PATH` |
| Write a Pacific day/week snapshot | `aeon export --brief FILE --day YYYY-MM-DD` (exclusive end date, defaults to today) |

ROOT defaults to the state dir (AEON_HISTORY_DIR, else `.aeon` under
LOCALAPPDATA or HOME) wherever a command reads recorded data; for `runs`,
`watch`, `stop` and `signal` it is the run log folder. Session adapters also accept `claude`,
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
signal its tree, with forced cleanup after up to 750 ms. Verify the stopped
end. On ambiguity or no acknowledgement, check root, ID and wrapper status
before escalating. Never signal a PID copied from a log.

## Benchmarks and profiles

- `aeon bench schedule --json --roster FILE --root BENCH` plans jobs without launching them. BENCH defaults to the state dir's bench folder, for `run` and `report` too. Supply a JSON array with one entry per agent. Check readiness and quota before dispatch.
- `aeon bench run --mode benchmark --agent NAME [--model NAME] [--provider NAME] [--suite core] [--template ID] [--trials N] [--timeout S] [--root BENCH] [--resume DIR] [--effort low|medium|high] [--log off|error|warn|info|debug|trace] [-- COMMAND ARGS]` launches trials. `--log` (or `AEON_LOG`; default `error`) sets how much of the pass is told on stderr; stdout is the result alone at every level. Benchmarking runs only in benchmark mode: `bench run` without `--mode benchmark` is refused, and no other command starts a bench pass. The custom command receives the prompt as its last argument. Other suites are calibration, calibration-rust, calibration-t3-py, calibration-t2 and calibration-t1 (multi-file crates). Resume keeps the judged attempts of a stopped pass; effort (Codex only) is passed to the CLI.
- `aeon bench verify --suite NAME` (local compilers only, no model) checks every snapshot fails its hidden checks and visible example and every answer passes both; see json.md for its output. Calibration refuses a suite whose hash is not recorded as verified.
- `aeon bench run --mode benchmark --agent NAME --suite role-reviewer` asks for a JSON array of findings in findings.json. The grader matches each finding to at most one defect with the same file and kind within three lines.
- `aeon bench import RESULT-DIR [--root ROOT] [--json]` backfills tune state from one calibration or reviewer result folder or a directory of them. ROOT defaults to the state dir. Repeating an import counts each run ID once. Import skips void results, preserves placements and records no new spend.
- `aeon bench report --json --root BENCH` compares complete batches by suite, model, provider, measurement and trial count over the week, month and full history.
- `aeon bench failures [--root ROOT] [--ledger FILE|DIR] [--json]` ranks model, role, prompt and task features by failure rate relative to each kind's base rate. ROOT defaults to the state dir. The ledger defaults to ROOT/records. Check counts and Wilson intervals before interpreting lift. The unknown list identifies failures to investigate.
- `aeon profile --json [--agent NAME] [--root ROOT] [--routing FILE] [--brief FILE]` combines published results, local trials and judged work. The optional paths write routing and brief data.

## Queue, prompts and calibration

- `aeon queue tag TASK [--kind K] [--scope S] [--context C] [--checkable X] [--root DIR]`: set validated tags on the task's queue row(s).
- `aeon queue list [--agent X] [--root DIR] --json` prints rows with tags, tier and `split_or_route_up`.
- `aeon prompt compile TASK [--tier T1|T2|T3] [--level 0-10] [--template ID] [--repo DIR] [--root DIR] [--json]` prints the tier prompt (T1 brief, T2 300 words, T3 150 words, file and test inlined); exit 2 with `advice` split or route-up when the task is too big.
- `aeon prompt ab [--agent X] [--root DIR] --json` compares templates per agent·model (landed rate, empty-diff rate, lines per dime, n, 95% intervals) over judged runs (archive included); a winner needs n >= 10 for every candidate and a landed interval wholly above each other's, is kept in tuning-state.json, and is dropped when the intervals overlap again.
- `aeon prompt set --agent X [--model M] [--template ID] [--level N] [--clear] [--root DIR]` is the owner override, honoured over A/B and calibration picks and logged (history and records/prompt-events.jsonl); `--model` limits it (and `--clear`) to that model.
- `aeon prompt select --agent X --model M --json [--run-id ID]`: with no kept winner the template arm is drawn from the run id (a stable hash).
- `aeon prompt tune-step [--agent X] [--metric landed|lpd] [--setpoint V] [--dry-run] [--root DIR] --json` decides the scaffolding level per agent·model on a window of 20-30 judged runs at the current level (20 new since the last decision): one level, only when the Wilson 95% interval of the scope-stratified landed rate (or the ledger's L/10¢ for lpd; unknown cost = unknown) excludes the setpoint, lowering only while the lower level is not known to cost more per landed run; frozen during a tune probation; changes are logged as event=prompt_level. A `aeon prompt set --agent X [--model M] --level N` freezes the level until `--clear`.
- `aeon tune --agent X [--model M] [--setpoint V] [--dry-run | --mode benchmark --approved TOKEN] [--max-usd D] [--effort-sweep | --context-sweep] [--log LEVEL] [--root DIR] [--json]` is a dry run unless `--approved` is given; a real pass also needs `--mode benchmark` (refused without it): it prints `plan` (per agent: attempts, est_tokens, est_usd, max_usd, quota_used_pct, suites and hashes; refused agents: off.json, quota over 50% or unknown) and `approval_token`. A real pass that calibrates needs `--approved TOKEN` from a dry run of the same plan under 24 h old (logged as event=tune_approved); the heartbeat only dry-runs. A preflight (CLI found, login or key, python and rustc; no model call) runs before attempt 1, and a browser or opener in a run's process tree ends the pass. The effort sweep (Codex) also runs each effort over every tier's set and stores the difficulty cut-offs (`tune.effort_cutoffs`) for an effort classifier to read. Calibration uses each tier's own set (bench::tier_suites: T3, T2, T1), the oldest template per tier, 3 trials; the unit is the task (passes on 2 of 3), Wilson 95% on tasks: pass when the low end >= setpoint - 0.10, fail when the high end < setpoint, else unresolved (no move). Void (error, nothing written but spend) when harness errors (`launch`, `tui`, `timeout`, `provider`) pass 10% of attempts, a task has under 2 judged trials, or under 20 tasks are judged. OpenRouter agents stop at the dollar cap (unknown cost = $0.05 an attempt). Spend goes to records/calibration.jsonl on every exit; state is merged per agent under tuning-state.json.lock; a broken state file stops the pass and is kept as `.broken-<secs>`. Gains are the fixed PID constants. Probation as before (10-30 runs, graduate at low end >= setpoint - 0.15, drop a tier at high end < setpoint, `stuck` after two T3 failures). `--context-sweep` (with `--agent`, a tuned agent) runs the CLI's context grid instead of a calibration: aider agents (`*-OR`) 7 settings (map-tokens 1024/0/2048/4096 with the target alone in the chat, the target plus neighbours or all task files with the visible test read-only, chat history capped at 1024), Codex 3 (the model_auto_compact_token_limit config: default/32000/64000), Grok and Gemini-AG none (refused). T3, plus T2 when placed at T2 or above; 3 trials with the trial loop outside and settings rotated each trial; the setting is in each result's harness fingerprint (`context`). The pick, `tune.context_best` (keyed by model), is the cheapest $/pass among settings not shown worse than the top one by a paired per-task comparison; dispatch only prints it (`prompt select`), never applies it.
- `aeon tune show [--agent X] [--root DIR] [--json]` serves the stored tuning parameters per agent (model, effort, temperature, top_p, top_k, seed, tier, template, level, gains, pid, tune, winners) from tuning-state.json; read only, Aeon never applies them (MCP: `tuning`).
- `aeon tune --all --due [--setpoint V] [--dry-run | --mode benchmark --approved TOKEN] [--max-usd D] [--log LEVEL] [--root DIR] [--json]` recalibrates each tuned agent whose weekly quota reset came after its last calibration: it always measures the current tier, demotes only on its fail, promotes only when the tier above passes, else holds; a move reversing last cycle's move needs two cycles (`pending_move`). A tier change starts a 5-run probation; a new model re-tunes in full; untuned agents in the run records get a full calibration. Agents held in `config/off.json` are refused in every path.
- `aeon prompt select --agent X --model M [--task T] [--prompt-out FILE] [--repo DIR] [--root DIR] --json` gives the prompt_class, tier and template_version dispatch records (`--env` prints DISPATCH_PROMPT_CLASS/DISPATCH_TIER/DISPATCH_TEMPLATE_VERSION/DISPATCH_PROMPT_LEVEL/DISPATCH_PROMPT_APPLIED lines). T660: `--prompt-out FILE [--repo DIR]` with `--task` writes the compiled prompt (DISPATCH_PROMPT_FILE, APPLIED=1); otherwise tier, template and level are `advisory`.
