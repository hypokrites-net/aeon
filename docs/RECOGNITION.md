# Recognition and classify()

Aeon reads nothing under planning or other tools' state. Agent strings
come from OS events only: process start/exit, command line, cwd, title and
network destinations (`recognition::Event`: Start, Exit, Connect; scans feed
the same shape through `from_snapshot`).

Collected for candidate images only (python*, py, uv, uvx, pipx, node, aider,
aeon and the agent CLIs): full argv, cwd and title. Linux: /proc cmdline,
cwd link and comm. Windows: the command line, then the PEB
ProcessParameters CurrentDirectory and WindowTitle via ReadProcessMemory;
a failed read is skipped. A process that exits before its command line is
read records nothing.

Recognition order for `classify(process, ancestors, remotes)`:
1. an `aeon run --agent X [--task T]` ancestor names the agent;
2. the executable or script (claude, codex, grok, agy, gemini, node
   launchers, aider, `python -m aider`, `uv run`/`uvx`/`pipx run` aider,
   or-capture.py);
3. `--model`/`-m openrouter/<vendor>/<model>` gives `<Model>-OR`;
4. network destinations are corroborating evidence only.

Model and effort come from flags only (`--model`, `-m`, `-c model=...`,
`-c model_reasoning_effort=...`, `--effort`, `--reasoning-effort`), on the
process or a shim between it and the run. Unknown shows `?`, and no
model·effort pair is recorded without a model.

Task: `--task` on the aeon-run ancestor, then `T` + 3..5 digits + an
optional lowercase letter in argv, then cwd components, then the parent's
command line. Two different ids at one level give no task; none found is
no task, never a guess.

Display follows the orchestration profile (draft 0.2): A2A task ids and
states, CDEvents stage types, CloudEvents envelopes, OpenTelemetry GenAI
usage names; a field is shown only when recognised, unknown items are kept
but not shown. An agent row appears once an instance is recorded and then
stays; task and run details drop when the work ends.
