# Offline benchmark, core v2

Run from a trusted, disposable environment with Rust 2024,
Node.js, Python 3 (python on Windows, python3 elsewhere), Go, a C11 compiler
(cc) and Bash 4+ on PATH. Use native Bash on Windows.
The wrapper supervises the agent process tree. The grader executes submitted
code locally with your permissions. Use an externally isolated account or VM
with networking disabled and no secrets for untrusted submissions. Temporary
directories separate the inputs but do not prevent host filesystem access.
The suite source and binary contain answers in the form of assertions. Keep
the Aeon checkout and logs outside the agent's accessible workspace.

```sh
aeon bench run --agent fixture --model solve --suite core --trials 3 -- node "$PWD/bench/fixture.cjs" solve
aeon bench run --agent fixture --model fail -- node "$PWD/bench/fixture.cjs" fail
aeon bench report --json
```

These manual checks should give 1 and 0 respectively for both pass rates.
Cargo tests use in-process fakes. No provider or package downloads are needed.
Results go to `bench/` in the state dir; use `--root DIR` on both commands to
keep them elsewhere.
The executable defaults to the agent name. After `--`, supply a program
and fixed arguments instead. Use absolute paths for scripts. Each launch
gets the task prompt as one final argument in a new temporary directory.
Supply the model label explicitly to separate models, otherwise it is
`unknown`. This label does not configure the executable.

Each batch runs every task in order, with 1–10 independent trials each
(default 3). Each attempt uses the same code/small limits and action logs
as `aeon run`, plus a 900-second timeout. Create `STOP` in the root to
cancel before the next trial. A stopped or incomplete batch retains logs
but has no published result. The final stdout line of a complete batch
is also saved as `<root>/<batch>/result.json` alongside per-run log folders.

## Suite format

`core.json` is embedded at build time. Increment the integer version whenever
tasks or scoring change. Each task has a unique id, language, prompt text
(`task`), one UTF-8 file (`snapshot`), and ordered hidden assertion lines
(`checks`). JS ids are exported function names in solution.mjs. Rust
functions live in solution.rs. The five original Aider-style JS exercises
are MIT licensed under [LICENSE](LICENSE). No upstream text or code was copied.

The five 0BSD replays are function-level extracts. Each records the landed
commit, parent and source file under src (append .rs). Recognition starts
with the parent file. The other four commits added new files absent in
their parents, so their snapshots expose the required function signatures
with unimplemented bodies. Assertions are adapted from recognition,
terminal, git/parse, history and market/pages regression tests respectively
(4fd10f1, 4c3debb, 8ff4d39, 8adfe4a, da920d1), with extra Unicode coverage.

## Reviewer suite

Each suite measures one `role`, defaulting to `coder` for existing suites.
Tasks inherit the suite role and may state it explicitly. A mismatch is
rejected before launch. Run `aeon bench run --suite role-reviewer` with
the usual agent and model options. The suite provides its own prompt.

The 24 original 0BSD tasks each present a requirement and a unified diff.
The hidden `defects` array has zero to three entries. Write a JSON array
to the initially empty `findings.json`, using the new path without the
`b/` prefix and one-based new-file line numbers. For example,

```json
[{"file":"src/items.rs","line":81,"kind":"bounds"}]
```

Kinds are `logic`, `bounds`, `error_handling` and `security`. Submit `[]`
for a clean diff. The grader runs in process. It maximizes one-to-one
matches with equal file and kind within three lines in either direction.
Unmatched findings, including duplicates, count as false alarms. A pass
requires valid output, all defects found and no false alarms, subject to
the usual workspace and harness checks.

Each judged attempt and batch records `review` with `planted`, `matched`,
`false_alarms`, `invalid`, `recall` (matched / planted) and `precision`
(matched / reported). With no defects, recall is one. With no reports,
precision is one only for a valid clean review. Malformed output fails
and gets no matches. Batch rates use summed counts over judged attempts.
Report windows summarize these batch metrics separately by role.
Use `aeon bench import RESULT-DIR --root ROOT` to retain reviewer
measurements in tune state without changing an existing coder placement.

## UI and docs checker suite

Run `aeon bench run --suite role-docs` with the usual agent and model
options. The `ui-docs` role uses the fixed `docs-v1` prompt. Each of the
10 HTML pages and 10 Markdown documents comes with numbered lines and
a checklist. All link targets can be checked against the supplied text
without fetching resources. The 35 planted violations stay hidden.

Write findings to `findings.json` as in the reviewer suite. Use the
displayed filename and the checklist key (`missing_section`, `wrong_value`,
`inconsistent_label`, `broken_link` or `accessibility_label`). For a
missing section, cite the heading it should follow. For example, if
the required Pricing section should follow Overview on line 12, report

```json
[{"file":"plans.md","line":12,"kind":"missing_section"}]
```

The reviewer matching rules, three-line tolerance and precision and
recall calculations above apply. Run `aeon bench verify --suite role-docs`
to grade the blank and reference submissions offline. Use `bench report --json`
and `bench import RESULT-DIR --root ROOT` for role-specific results and
tune evidence.

## Tester suite

Run `aeon bench run --suite role-tester` with the usual agent and model
options. The 20 original Rust tasks use the fixed `tester-v1` prompt.
Each presents a contract and the correct `solution.rs`. Only
`test_solution.rs` is editable. It starts with the module declaration and
import. Add standard Rust `#[test]` functions that check behavior. The
seeded defect and a reference test stay hidden.

The grader builds the same submission against each implementation with
`rustc --edition=2024 --test -Funsafe-code`. Each binary runs three times
in fresh working directories. The same tests must run every time. All
must pass on the correct function, and the same nonempty set must fail
on every run against the defect. A compilation failure, empty test run,
inconsistent outcome, crash or test timeout earns no credit. Repetition
detects observed flakiness and cannot rule out intermittent failures.

`aeon bench verify --suite role-tester` checks each reference test with
the same grader. Use `bench report --json` for role-specific pass rates
and `bench import RESULT-DIR --root ROOT` to retain tester evidence in tune
state. The isolation precautions above apply to test submissions too.

## Grading and statistics

Only the candidate file (regular UTF-8, at most 1 MiB) moves into a fresh
grader directory after the agent exits. Extra workspace entries except
optional usage.json and common test-only patterns fail review. These checks
are heuristics and cover the final workspace only. Rust coding tasks use a normal build
without test configuration. Compilation and execution each have a 30-second
limit. Passing requires the hidden assertions to finish and exit successfully.
Agent exit status is recorded separately.

A trusted adapter can write `usage.json` with numeric `usd` (metered or
price equivalent), `tokens` (total) and `output_tokens`. Missing values
remain unknown. Output rate uses agent wall time. First output measures
time to the first stdout or stderr bytes. Batch rates are fractions of
tasks solved on the first or within the first three attempts. Pass@3 is
unknown below three trials. Cost and total tokens include failed attempts
and divide by unique tasks solved across all trials. Zero solves or missing
usage yield null. Timings and throughput use attempt medians per batch.

Reports separate suite, version, agent, model, provider and trial count. Windows span
7 days, 30 days and all history by batch start. Each metric gives the median
of available batch values, sample count n and a two-sided 95% sign-test
interval. Fewer than six samples cannot give finite bounds, so ci95 is null.

## Core v2 and action logs

The ten v1 tasks retain their snapshots and checks. The 30 new original
0BSD exercises cover Python (8), Go (8), C (7) and Bash (7). Each task
carries skill and size tags. Python uses solution.py, Go uses solution.go
(package main), C uses solution.c and Bash sources solution.sh. Use LF
line endings for Bash. Go module and toolchain downloads are disabled.
A missing executable aborts the batch.

The wrapper emits an output event after draining both streams. Its
first_output_ms uses monotonic elapsed time. The benchmark adapter adds
output_tokens from usage.json if present. The reader checks the run id
on the final output, resources and end events in actions.jsonl. It uses
1000 times output_tokens divided by end.duration_ms. Missing fields,
incomplete logs and zero durations give null for affected measurements.

Each window also has task_rates for available pass rates, with counts
and Wilson 95% bounds across task-batch observations. These are descriptive
when repeated tasks are correlated. They do not replace median intervals.
Exact model labels gpt-4.1 and gpt-4.1-mini get a calibration reference
and all-history median pass@1 minus public first-pass fraction. The values
come from the 2026-12-17 copy of the [Aider Polyglot leaderboard](https://github.com/Aider-AI/aider/blob/main/aider/website/_data/polyglot_leaderboard.yml).
Compare direction and magnitude with care given different task sets and
edit formats. No model is contacted automatically.

## Failure ranking

```sh
aeon bench failures --root ROOT
aeon bench failures --root RESULTS --ledger PATH --json
```

The read-only report looks for result.json in ROOT and its batch folders,
including bench and calibration. ROOT defaults
to the state dir. PATH overrides ROOT/records with a JSONL file or a
ledger directory including its archives. Ledger corrections apply before
counting. Each ended run and each recorded trial counts once, including
partial batches, harness failures and void measurements. A repeated run ID
counts once, with bench evidence first. This report measures attempts and
does not change grading, calibration or routing.

For each observed kind, the base rate is failures of that kind divided by
all attempts. Each feature row uses all attempts with that value, including
passes and other failures. Lift is the row rate divided by the base rate.
Rows with a failure sort by decreasing lift, then larger sample, then
feature and value. The 95% Wilson intervals describe individual rates.
Repeated tasks and overlapping tags can correlate. A high lift on one
trial is weak evidence and does not establish a cause.

The JSON object has totals `attempts` and `failures`, a `kinds` array
with `kind`, `base` and ranked `features`, and an `unknown` list with source,
run ID, task and model. Rates and `ci95` bounds are fractions.
Kinds are `cli`, `provider` (including HTTP 429), `timeout`, `edit_format`,
`grader`, `test_cmd`, `empty_diff`, `undo_survived` and `unknown`.
Undo survivors count as failures even after landing. Explicit diagnoses
take precedence over symptoms such as an empty submission.

Prompt types include the sweep's visible-test toggle. Sweep sizes are
token budgets. When only a prompt byte length is available, a tilde
marks a size range estimated at three bytes per token. Missing sizes
remain unknown. Task tags include language, skill, task size, prompt
class, supplied tags and skills inferred from the task and branch.

## Weekly heartbeat

The heartbeat can read [schedule.json](schedule.json) directly or call
the read-only planner using the embedded copy. Rebuild after policy edits.

```sh
aeon bench schedule --json --roster roster.json --root results
```

Supply one current configuration per enrolled agent. For example

```json
[{"agent":"fixture","model":"solve","provider":"local","tier":"free","pace_ok":true}]
```

The heartbeat calculates pace_ok from remaining quota and the cost of a
full batch. Require subscription use below the pace line and deposits
within weekly spend pace. Missing approval or STOP blocks readiness.
Process ready jobs serially in returned order, free first. Pass --agent,
--model and --provider from the job plus --suite and --trials from policy
to bench run with the same root and a trusted adapter. The heartbeat owns
locking and dispatch. Recheck before dispatch. Only completed batches of
the pinned version and trial count qualify for the seven-day period.
An initial configuration or model/provider switch is due immediately.
Wait for that run before scoring a new trial.
