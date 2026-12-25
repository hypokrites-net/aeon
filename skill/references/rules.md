<!-- SPDX-License-Identifier: BSD-3-Clause -->

# Dispatch rules

- Use each plan's own seven-day reset. Target used percent = 100 × elapsed
  hours / 168. Keep spend at or below pace with a five percentage point
  tolerance (eight for Grok). If ahead, defer or route elsewhere. At twelve
  hours to reset, assign queued coding immediately if over 5% remains.
- Respect weekly caps and shorter windows independently. Reserve room for
  in-flight work. For prepaid agents check the deposit balance, approved
  weekly dollar budget and its even pace before dispatch. Measure the debit
  afterward. Pause on missing readings or insufficient headroom. Never top
  up or increase a cap without approval.
- Serialize heavy tests, builds and VMs across the entire machine, including
  acceptance checks. Tests use fixtures, never processes or network.
- Coders work unprivileged in their assigned worktree. No root or elevation.
  Deny network access for no-network agents in the execution environment,
  including child commands. Policy reports evidence only. Baseline collection
  lacks network and file events, so clean flags cannot establish isolation.
- Keep secrets out of arguments, prompts and logs. Restrict log writers,
  sanitize reports, and keep raw logs and ledgers private. Never push a
  code repo without an explicit yes.

## Diagnose failures

Run `aeon run --explain RID` first: it gives the likely cause and whose fault
it is. A run lost to the setup, a permission, a limit or the provider is in no
figure, so correct the setup before you try again. When a run is invalid for a
reason Aeon cannot see, propose `aeon flag RID --reason TEXT --by MODEL`.
Quote a retained line as evidence and describe the fix. Use your own model
name. Self-reports and unsupported claims wait for the owner. Never edit records.
For a live run use `aeon runs --json --root LOGS` and match the unique `run_id`.
Check `state`, `last_progress`, `flags` and `exit_code` before retrying.

- **Quiet or stalled.** Check output, tree CPU, token growth and worktree
  changes. The default watchdog marks quiet after ten idle minutes and
  stops the tree after thirty or at the hard cap. If manual cancellation
  is needed, use `aeon stop RID --root LOGS` for a unique live attempt.
  Confirm shutdown with another snapshot. Preserve the diff and review
  the stall before reassigning or retrying with a fresh ID.
- **Exit 3, 4 or 5.** Identify the wrapper first. OpenRouter dispatch uses
  3 for an API error (inspect the log), 4 for no privacy-compatible endpoint
  (keep the policy and reroute), and 5 for no changes (check the diff and
  rate limits). Gemini-AG can return 4 for an empty report.
- **HTTP 429.** Honor Retry-After, recheck quota and bound retries.
- **Token limits.** Trim context or split an oversized task. If the token
  allowance is exhausted, wait for reset or reassign within budget.
- **Git index lock.** Pause writes and wait for any active Git operation.
  Leave the work in place and report a blocked index if writes remain
  refused. Escalate a suspected stale lock without deleting it.
