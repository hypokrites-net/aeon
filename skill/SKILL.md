---
name: aeon
description: Use Aeon to dispatch, supervise or monitor agents, stop a run, review results, and check quota, costs and landed work.
---
<!-- SPDX-License-Identifier: BSD-3-Clause -->

# Aeon

Use `aeon --help` to check the installed CLI.
Install this directory as `~/.claude/skills/aeon` with its references intact.

1. Check [limits and failure handling](references/rules.md). Workers stay within
   their brief and hand scheduling decisions back to the orchestrator.
2. Pick a [command](references/commands.md). Launch once from the assigned
   worktree. Keep the unique run ID and private log directory together.
3. Read [JSON](references/json.md) from `runs` for one look or `watch`
   for state changes. Check progress and flags before intervening.
   Report bad setups with `aeon flag RID --by MODEL --reason TEXT --evidence LINE --fix TEXT`.
   Leave review of pending flags to the owner.
4. Use the [recipes](references/recipes.md) to dispatch, refill a queue,
   review a run and read pace and value. A zero exit never authorizes landing by itself.
5. After recording, rebuild the transaction database with
   `aeon ledger build --root ROOT` (ROOT/records.db from ROOT/records/*.jsonl;
   tables in [JSON](references/json.md)); it also prices every run. Then run
   `aeon ledger survival --root ROOT --repo DIR [--budget SECS]` to fill landing line splits
   and lines alive at landing, 7, 30 and 90 days. Read each task's true cost
   with `aeon ledger cost --json --root ROOT` (it rebuilds, keeping survival
   rows), and lines per 10 cents and value against the market with
   `aeon ledger report --json --root ROOT`. A row whose `usd` is null has a
   failed run of unknown cost (`cost_unknown`): say the cost is unknown, never $0.
   Run rows carry `finish_reason`, `request_id`, `prompt_class`, `tier` and
   `template_version`.
   Each night `aeon ledger nightly --root ROOT --repos-under DIR [--budget SECS]`
   does build, survival, `aeon ledger audit` and archive in one go and ends with
   `RESULT: OK|FLAGS n`; read the flags (rise, drop over 50%, unresolved = tried and not found) in
   logs/ledger-survival/<day>/audit.txt; `pending: N` is landings the budget
   has not reached yet, not a flag.
   Keep live logs small with `aeon ledger archive --root ROOT --dry-run`,
   then without `--dry-run` (after `aeon ledger build`): closed ledger files whose
   records are all in records.db go to records/archive/*.jsonl.gz, log days
   older than 14 days to logs/archive/<day>.tar.gz with an index; nothing is
   removed before its archive is re-read and matches. Restore a log file with
   `aeon ledger archive --extract logs/<day>/PATH --root ROOT`.
   Records are a chain of hashes: write them only with Aeon's own commands,
   never into the files.
   `aeon ledger verify --root ROOT` says whether it is whole (exit 3 = broken).
   A worker never judges its own run: it reports, and may use
   `aeon flag` or `aeon dispute`. Only the person a task is for, or the
   orchestrator that created it, decides. Never ask for a person's key.
   When a report carries `chain`, tell the user what it says.
6. To give any MCP client (Claude Code, Codex, Gemini CLI, a local model
   through an Ollama or llama.cpp MCP client) access to ledger, run, quota, queue,
   profile and market data and the `stop_run` control,
   register `aeon mcp --root ROOT` as a stdio server. See
   [MCP](references/mcp.md).
7. Check `aeon profile --json --root ROOT` for measured strengths and
   `aeon bench report --json` for local benchmark history.
   Plan trials with `aeon bench schedule --roster FILE --json`.
   Launch approved jobs with `aeon bench run --mode benchmark --agent NAME`. Compare costs
   with `aeon market basket --json` after a market refresh.
8. Before routing a task, `aeon queue list --root ROOT --json`: each row's
   tags (prompt class; `inferred` when nobody tagged it), its agent's tier
   (T1-T3, measured, no data = T3) and `split_or_route_up`. Tag a row with
   `aeon queue tag TASK --kind K --scope S --context C --checkable X`.
   Then `aeon prompt compile TASK --json --repo REPO` gives the tier prompt
   (exit 2 = refused: follow `advice` split or route-up). Templates are
   A/B-tested per agent·model: `aeon prompt ab --json` (winner only at
   n >= 10 each and non-overlapping intervals; arms drawn by `--run-id`);
   `aeon prompt set --agent X [--model M] --template ID` overrides;
   `aeon prompt select --agent X --model M --task T --prompt-out F --repo W --env`
   compiles the prompt dispatch sends (F) and gives what it records; without a
   compiled prompt the tier/template/level read `advisory`.
   `aeon prompt tune-step --json [--dry-run]` moves each agent·model's
   scaffolding level (0-10) when a 20-30 judged-run window's Wilson interval
   excludes the 0.7 floor (one level at most; frozen in probation);
   `aeon prompt set --agent X [--model M] --level N` freezes it.
   A new agent: `aeon tune --agent X --model M --json` plans its calibration
   and prints a token; `--mode benchmark --approved TOKEN` then calibrates it
   (suite at T3 up, tier, template, gains) and starts a probation (10-30
   judged runs, decided on the interval); run it again to graduate or drop
   a tier; two failed at T3 make it `stuck` with an alert. Run
   `aeon tune --all --due --json` regularly to plan what is due (recalibration after each quota reset;
   `retune` lists agents with a new model).
9. For a status picture read the built-in reports: `aeon report list`,
   `aeon report hourly json --root ROOT` (the Productivity Monitor: cover,
   weekly, by_agent, by_agent_7d, value (committed dollars per agent; no ranking), pacing
   (with the weekly pace chart data), git (commits and lines per agent),
   ledger, needs_you; nothing left in `not_ported`; a section with
   `stale_since` set lacks its source) and `aeon report ledger json`
   (same as `aeon ledger report --json`). Shapes in [JSON](references/json.md).
   `aeon report weekly json --root ROOT` summarizes the week and
   `aeon report agent --agent NAME json --root ROOT` focuses on one agent.
   `aeon report NAME build --root ROOT [--day D]` files the day's copy as
   ROOT/reports/NAME/DATE.json. The hourly report also renders DATE.html
   beside it. Over MCP read them with the `report` tool or
   `report://NAME/DATE/json|html`, and `report://NAME/today/json`
   (or `today/html`, today's built page) for now.
