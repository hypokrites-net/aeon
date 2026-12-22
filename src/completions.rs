// SPDX-License-Identifier: BSD-3-Clause
//! Public CLI vocabulary shared by the parser and Zeta/zsh.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write;

pub const USAGE: &str = "\
Aeon\n\naeon [top]
aeon --version
aeon --installed [--json]
aeon deep status|start|stop
aeon completions zsh
aeon bench run --mode benchmark --agent NAME [--model NAME] [--provider NAME] [--suite core|calibration|calibration-rust] [--template ID] [--trials N] [--timeout S] [--root DIR] [--resume DIR] [--effort low|medium|high] [--price IN,OUT] [--pace RPM] [--model-settings FILE] [--max-usd D] [--log off|error|warn|info|debug|trace] [-- COMMAND [ARGS...]]
aeon bench import RESULT-DIR [--root DIR] [--json]
aeon bench report --json [--root DIR]
aeon bench failures [--root DIR] [--ledger FILE|DIR] [--json]
aeon bench schedule --json --roster FILE [--root DIR]
aeon bench verify --suite NAME
aeon run --agent NAME --task ID::PROJECT --run-id ID --log DIR [--prompt FILE] [--accept COMMAND] [--role code|review] [--size small|medium|large] [--timeout SECS] [--error-pattern TEXT]... -- COMMAND [ARGS...]
aeon run --a2a FILE|- [--agent NAME] [--run-id ID] [--log DIR] [--prompt FILE] [--accept COMMAND] [--role code|review] [--size small|medium|large] [--timeout SECS] [--error-pattern TEXT]... [-- COMMAND [ARGS...]]
aeon run --summary DIR [--error-pattern TEXT]...
aeon event EVENT --task ID::PROJECT [--subject S] [--repo R] [--outcome success|failure|cancel|error] [--reason rejected|superseded] [--agent A] [--model M] [--effort E] [--run-id ID] [--commit SHA] [--added N] [--removed N] [--test-lines N] [--code-lines N] [--cost USD]
aeon dispatch --agent NAME --task ID::PROJECT --brief PATH --base REF [--dry-run]
aeon card
aeon scan [--root DIR]
aeon protocols
aeon runs|watch --json [--root DIR] [--policy FILE]
aeon stop RUN-ID [--root DIR]
aeon signal RUN-ID TERM|INT|HUP|QUIT|KILL|USR1|USR2|STOP|TSTP|CONT [--root DIR]
aeon quota [--json]
aeon ledger --json FILE
aeon ledger build [--root DIR]
aeon ledger survival [--root DIR] [--repo DIR]... [--budget SECS]
aeon ledger audit [--root DIR] [--prev DB] [--out FILE]
aeon ledger nightly [--root DIR] [--repo DIR]... [--repos-under DIR]... [--budget SECS] [--older-than DAYS]
aeon ledger cost --json [--root DIR]
aeon ledger report [--json] [--root DIR]
aeon report list
aeon report NAME [json|--json|text|build] [--root DIR] [--day YYYY-MM-DD]
aeon report agent --agent NAME [json|--json|build] [--root DIR] [--day YYYY-MM-DD]
aeon ledger archive [--root DIR] [--older-than DAYS] [--dry-run]
aeon ledger archive --extract LOG-PATH [--root DIR]
aeon sessions --agent <codex|claude|grok|deepseek|gemini-ag|gemini-cli> --json [--since RFC3339]
aeon export --brief FILE [--day YYYY-MM-DD]
aeon history --json [--days N]
aeon market refresh [--root DIR] [--date YYYY-MM-DD] [--saved DIR] [--offline]
aeon market basket --json [--root DIR]
aeon market show --json [--root DIR]
aeon record probe --agent A --window W --used-pct N --resets-at T [--at T] [--root DIR]
aeon record balance --agent A --usd-remaining N [--note TEXT] [--at T] [--root DIR]
aeon record event JSON [--root DIR]
aeon record instance --agent A --client C [--host subscription|openrouter] [--model M [--effort E] [--runs N]] [--first-seen T] [--last-seen T] [--root DIR]
aeon record file NAME PATH [--root DIR]
aeon profile [--agent X] [--root DIR] [--routing FILE] [--brief FILE] --json
aeon queue tag TASK [--kind K] [--scope S] [--context C] [--checkable X] [--root DIR]
aeon queue list [--agent X] [--root DIR] --json
aeon prompt compile TASK [--tier T1|T2|T3] [--level 0-10] [--template ID] [--repo DIR] [--root DIR] [--json]
aeon prompt ab [--agent X] [--root DIR] --json
aeon prompt set --agent X [--model M] [--template ID] [--level N] [--clear] [--root DIR]
aeon prompt select --agent X --model M [--task T] [--run-id ID] [--prompt-out FILE] [--repo DIR] [--root DIR] [--env] [--json]
aeon prompt tune-step [--agent X] [--metric landed|lpd] [--setpoint V] [--dry-run] [--root DIR] --json
aeon tune show [--agent X] [--root DIR] [--json]
aeon tune --agent X [--model M] [--setpoint V] [--dry-run | --mode benchmark --approved TOKEN] [--max-usd D] [--effort-sweep | --context-sweep | --prompt-sweep [--role ROLE]] [--ignore-off] [--pace RPM] [--log LEVEL] [--root DIR] [--json]
aeon tune --all --due [--setpoint V] [--dry-run | --mode benchmark --approved TOKEN] [--max-usd D] [--effort-sweep] [--log LEVEL] [--root DIR] [--json]
aeon mcp [--root DIR]
aeon agents list [--json] [--root DIR]
aeon agents add NAME --host subscription|openrouter|local [--cli C] [--model M]... [--pair MODEL=E1,E2]... [--default M] [--effort E] [--root DIR]
aeon agents set NAME [--host H] [--cli C] [--model M]... [--pair MODEL=E1,E2]... [--default M] [--effort E] [--root DIR]
aeon agents remove NAME [--root DIR]
aeon agents import FILE [--root DIR]";

pub(super) struct Command {
    pub(super) name: &'static str,
    pub(super) action: &'static str,
    values: &'static str,
    switches: &'static str,
}

impl Command {
    fn report(action: &'static str) -> Self {
        Self {
            name: "report",
            action,
            values: if action == "agent" {
                "--agent --root --day"
            } else {
                "--root --day"
            },
            switches: "--json",
        }
    }

    pub(super) fn flags(&self) -> impl Iterator<Item = &'static str> {
        self.values
            .split_whitespace()
            .chain(self.switches.split_whitespace())
    }
}

pub(super) fn commands() -> Vec<Command> {
    let cmd = |name, action, values, switches| Command {
        name,
        action,
        values,
        switches,
    };
    let mut rows = vec![
        cmd("-h", "", "", ""),
        cmd("--help", "", "", ""),
        cmd("--version", "", "", ""),
        cmd("--installed", "", "", "--json"),
        cmd("top", "", "", ""),
        cmd("completions", "zsh", "", ""),
        cmd("deep", "status", "", ""),
        cmd("deep", "start", "", ""),
        cmd("deep", "stop", "", ""),
        cmd(
            "bench",
            "run",
            "--mode --agent --model --provider --suite --template --trials --timeout --root --resume --effort --price --pace --model-settings --max-usd --log",
            "--",
        ),
        cmd("bench", "import", "--root", "--json"),
        cmd("bench", "report", "--root", "--json"),
        cmd("bench", "failures", "--root --ledger", "--json"),
        cmd("bench", "schedule", "--root --roster", "--json"),
        cmd("bench", "verify", "--suite", ""),
        cmd(
            "run",
            "",
            "--agent --task --run-id --log --prompt --accept --role --size --timeout --error-pattern --summary --a2a",
            "--",
        ),
        cmd("runs", "", "--root --policy", "--json"),
        cmd("watch", "", "--root --policy", "--json"),
        cmd("stop", "", "--root", ""),
        cmd("signal", "", "--root", ""),
        cmd("quota", "", "", "--json"),
        cmd("agents", "list", "--root", "--json"),
        cmd(
            "agents",
            "add",
            "--root --host --cli --model --pair --default --effort",
            "",
        ),
        cmd(
            "agents",
            "set",
            "--root --host --cli --model --pair --default --effort",
            "",
        ),
        cmd("agents", "remove", "--root", ""),
        cmd("agents", "import", "--root", ""),
        cmd("ledger", "", "--json", ""),
        cmd("ledger", "build", "--root", ""),
        cmd("ledger", "survival", "--root --repo --budget", ""),
        cmd("ledger", "audit", "--root --prev --out", ""),
        cmd(
            "ledger",
            "nightly",
            "--root --repo --repos-under --budget --older-than",
            "",
        ),
        cmd("ledger", "cost", "--root", "--json"),
        cmd("ledger", "report", "--root", "--json"),
        cmd(
            "ledger",
            "archive",
            "--root --older-than --extract",
            "--dry-run",
        ),
        cmd("report", "list", "", ""),
        cmd("sessions", "", "--agent --since", "--json"),
        cmd("export", "", "--brief --day", ""),
        cmd("history", "", "--days", "--json"),
        cmd("market", "refresh", "--root --date --saved", "--offline"),
        cmd("market", "basket", "--root", "--json"),
        cmd("market", "show", "--root", "--json"),
        cmd(
            "record",
            "probe",
            "--root --agent --window --used-pct --resets-at --at",
            "",
        ),
        cmd(
            "record",
            "balance",
            "--root --agent --usd-remaining --note --at",
            "",
        ),
        cmd("record", "event", "--root", ""),
        cmd(
            "record",
            "instance",
            "--root --agent --client --host --model --effort --first-seen --last-seen --runs",
            "",
        ),
        cmd("record", "file", "--root", ""),
        cmd("profile", "", "--agent --root --routing --brief", "--json"),
        cmd(
            "queue",
            "tag",
            "--kind --scope --context --checkable --root",
            "",
        ),
        cmd("queue", "list", "--agent --root", "--json"),
        cmd(
            "prompt",
            "compile",
            "--tier --level --template --repo --root",
            "--json",
        ),
        cmd("prompt", "ab", "--agent --root", "--json"),
        cmd(
            "prompt",
            "set",
            "--agent --model --template --level --root",
            "--clear",
        ),
        cmd(
            "prompt",
            "select",
            "--agent --model --task --run-id --prompt-out --repo --root",
            "--env --json",
        ),
        cmd(
            "prompt",
            "tune-step",
            "--agent --metric --setpoint --root",
            "--dry-run --json",
        ),
        cmd(
            "tune",
            "",
            "--mode --agent --model --setpoint --root --approved --max-usd --pace --role --log",
            "--all --due --dry-run --effort-sweep --context-sweep --prompt-sweep --ignore-off --json",
        ),
        cmd("tune", "show", "--agent --root", "--json"),
        cmd("mcp", "", "--root", ""),
        cmd(
            "event",
            "",
            "--task --subject --repo --outcome --reason --agent --model --effort --run-id --commit --added --removed --test-lines --code-lines --cost",
            "",
        ),
        cmd("dispatch", "", "--agent --task --brief --base", "--dry-run"),
        cmd("card", "", "", ""),
        cmd("scan", "", "--root", ""),
        cmd("protocols", "", "", ""),
    ];
    for report in aeon::report::registry() {
        rows.push(Command::report(report.name()));
    }
    rows
}

// Leave required arguments, types and combinations to each command's parser.
// Skip option operands verbatim, including non-UTF8 paths and dash-prefixed values.
pub fn validate(name: &str, args: &[OsString]) -> Result<(), String> {
    let rows = commands();
    let first = args.first().and_then(|a| a.to_str()).unwrap_or_default();
    let mut choices = rows.iter().filter(|c| c.name == name);
    // Qualified agent names and unknown reports go through report::parse too.
    let generic_report = Command::report("NAME");
    let row = choices
        .clone()
        .find(|c| c.action == first)
        .or_else(|| choices.find(|c| c.action.is_empty()))
        .or((name == "report").then_some(&generic_report))
        .ok_or_else(|| format!("unknown command or action: {name} {first}"))?;
    let mut rest = args.iter().skip(usize::from(!row.action.is_empty()));
    while let Some(arg) = rest.next() {
        let Some(flag) = arg.to_str().filter(|s| s.starts_with("--")) else {
            continue;
        };
        if row.values.split_whitespace().any(|v| v == flag) {
            rest.next();
        } else if !row.switches.split_whitespace().any(|v| v == flag) {
            return Err(format!("unexpected option for {name}: {flag}"));
        } else if flag == "--" {
            break;
        }
    }
    Ok(())
}

pub fn zsh() -> String {
    let rows = commands();
    let names: BTreeSet<_> = rows.iter().map(|c| c.name).collect();
    let mut out =
        String::from("#compdef aeon\n\n_aeon() {\n  if (( CURRENT == 2 )); then\n    compadd --");
    for name in &names {
        write!(out, " {name}").unwrap();
    }
    out.push_str("\n    return\n  fi\n  case $words[2] in\n");
    for name in names {
        let group = rows.iter().filter(|c| c.name == name);
        let actions: Vec<_> = group
            .clone()
            .map(|c| c.action)
            .filter(|s| !s.is_empty())
            .collect();
        if actions.is_empty() {
            continue;
        }
        write!(
            out,
            "    {name})\n      if (( CURRENT == 3 )); then\n        compadd -- {}",
            actions.join(" ")
        )
        .unwrap();
        for flag in group
            .filter(|c| c.action.is_empty())
            .flat_map(Command::flags)
        {
            write!(out, " {flag}").unwrap();
        }
        out.push_str("\n        return\n      fi ;;\n");
    }
    out.push_str("  esac\n  case \"$words[2] $words[3]\" in\n");
    // Specific actions precede the single-command wildcard (ledger --json FILE).
    for row in rows
        .iter()
        .filter(|r| !r.action.is_empty())
        .chain(rows.iter().filter(|r| r.action.is_empty()))
    {
        if row.flags().next().is_none() {
            continue;
        }
        let action = if row.action.is_empty() {
            "*"
        } else {
            row.action
        };
        writeln!(out, "    {}\\ {action})", row.name).unwrap();
        if row.switches == "--" {
            out.push_str("      if (( ${words[(i)--]} < CURRENT )); then return 1; fi\n");
        }
        if !row.values.is_empty() {
            writeln!(
                out,
                "      case $words[CURRENT-1] in\n        {}) _files; return ;;\n      esac",
                row.values.replace(' ', "|")
            )
            .unwrap();
        }
        out.push_str("      compadd --");
        for flag in row.flags() {
            write!(out, " {flag}").unwrap();
        }
        if row.name == "report" {
            out.push_str(" json text build");
        }
        out.push_str(" ;;\n");
    }
    out.push_str("    *) return 1 ;;\n  esac\n}\n\nif [[ $funcstack[1] != _aeon ]]; then\n  compdef _aeon aeon\nelse\n  _aeon \"$@\"\nfi\n");
    out
}
