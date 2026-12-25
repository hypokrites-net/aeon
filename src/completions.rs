// SPDX-License-Identifier: BSD-3-Clause
//! Public CLI vocabulary shared by the parser and zsh.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write;

pub const USAGE: &str = "\
Aeon\n\naeon [top]
aeon top --refresh 100ms..10s
aeon top --look|--classic
aeon top --quit
aeon serve
aeon service print [--system [--user NAME]] [--sign-in]
aeon service install [--system [--user NAME]] [--sign-in] [--dry-run]
aeon service remove [--system] [--dry-run]
aeon service status [--system]
aeon help [COMMAND [ACTION]]
aeon --version
aeon setup|--setup [--check [--json]]
aeon install [--to DIR] [--replace]
aeon --installed [--json]
aeon deep status|start|stop
aeon completions zsh
aeon chat PROVIDER [--model MODEL] [--effort EFFORT] [--new]
aeon chat --list
aeon bench run --mode benchmark --agent NAME [--model NAME] [--provider NAME] [--suite core|calibration|calibration-rust] [--book DIR] [--template ID] [--trials 1..10] [--context SPEC] [--trial-index N] [--timeout S] [--root DIR] [--resume DIR] [--effort low|medium|high] [--price IN,OUT] [--answer-limit TOKENS] [--pace RPM] [--model-settings FILE] [--max-usd D] [--log off|error|warn|info|debug|trace] [-- COMMAND [ARGS...]]
aeon bench rate --mode benchmark --agent NAME [--model NAME] [--effort low|medium|high] [--role coder|reviewer|tester|ui-docs] [--minutes N] [--parallel N] [--max-usd D] [--seed S] [--json]
aeon rating [--agent NAME] [--role R] [--history] [--host ID|--by-host] [--json]
aeon bench import RESULT-DIR [--book DIR] [--root DIR] [--json]
aeon bench report --json [--root DIR]
aeon bench failures [--root DIR] [--ledger FILE|DIR] [--json]
aeon bench schedule --json --roster FILE [--root DIR]
aeon bench verify --suite NAME [--book DIR]
aeon bench book add --from FILE.jsonl --out DIR
aeon bench book pilot RESULTS
aeon bench book import --cache DIR [--out DIR] [--plan FILE]
aeon bench book difficulty [--root DIR] [--out DIR] [--work-db FILE]
aeon run --agent NAME --task ID::PROJECT --run-id ID --log DIR [--title TEXT] [--prompt FILE] [--accept COMMAND] [--role code|review] [--size small|medium|large] [--orchestrator NAME [--for PERSON]] [--timeout SECS] [--error-pattern TEXT]... [--background] -- COMMAND [ARGS...]
aeon run --a2a FILE|- [--agent NAME] [--run-id ID] [--log DIR] [--background] [--title TEXT] [--prompt FILE] [--accept COMMAND] [--role code|review] [--size small|medium|large] [--orchestrator NAME [--for PERSON]] [--timeout SECS] [--error-pattern TEXT]... [-- COMMAND [ARGS...]]
aeon run --summary DIR [--error-pattern TEXT]...
aeon run --explain RUN-ID [--root DIR] [--json]
aeon run --wake RUN-ID [--when-due]
aeon log --follow RUN-ID [--root DIR]
aeon log --scrub RUN-ID|--all [--yes] [--root DIR] [--json]
aeon validate RUN-ID... [--reason TEXT] [--by NAME] [--root DIR] [--json]
aeon dispute RUN-ID --reason TEXT [--evidence TEXT] [--by NAME] [--root DIR] [--json]
aeon dispute RUN-ID --settle valid|invalid --reason TEXT [--fault setup|provider|record] [--root DIR] [--json]
aeon dispute --list [--root DIR] [--json]
aeon identity create NAME --kind person|orchestrator|machine [--model MODEL] [--keep chip|software] [--passphrase] [--recovery FILE] [--root DIR] [--json]
aeon identity create NAME --kind person|orchestrator|machine --keep own --public-key FILE [--model MODEL] [--root DIR] [--json]
aeon identity add NAME --public-key FILE [--kind person|orchestrator|machine] [--model MODEL] [--root DIR] [--json]
aeon identity list [--root DIR] [--json]
aeon identity vouch NAME [--root DIR] [--json]
aeon identity retire NAME [--reason TEXT] [--root DIR] [--json]
aeon identity rotate NAME [--public-key FILE] [--model MODEL] [--keep chip|software] [--passphrase] [--root DIR] [--json]
aeon identity recovery --file FILE [--root DIR] [--json]
aeon identity recover --file FILE [--public-key FILE] [--keep chip|software] [--passphrase] [--root DIR] [--json]
aeon identity require on|off [--root DIR] [--json]
aeon identity lookup FINGERPRINT|PART [--root DIR] [--json]
aeon identity lookup --key FILE [--root DIR] [--json]
aeon identity lookup FINGERPRINT --online [--source NAME] [--save NAME] [--root DIR] [--json]
aeon identity source add NAME URL [--kind ssh|pgp] [--root DIR] [--json]
aeon identity source list [--root DIR] [--json]
aeon identity source remove NAME [--root DIR] [--json]
aeon identity keyring attach FILE [--name NAME] [--root DIR] [--json]
aeon identity keyring list [--root DIR] [--json]
aeon identity keyring detach NAME [--root DIR] [--json]
aeon host list [--root DIR] [--json]
aeon host show [ID] [--root DIR] [--json]
aeon host name ID [--same] [--root DIR] [--json]
aeon host claims-earlier [--root DIR] [--json]
aeon host import FILE [--root DIR] [--json]
aeon doctor [--json]
aeon config get NAME
aeon config set NAME VALUE
aeon config unset NAME
aeon config list [--json]
aeon config path
aeon strike|invalidate RUN-ID... --reason TEXT [--fault setup|provider|record] [--include-landed] [--by NAME] [--evidence TEXT] [--fix TEXT] [--root DIR] [--json]
aeon strike|invalidate --undo RUN-ID...|BATCH [--root DIR] [--json]
aeon strike|invalidate --list [BATCH] [--root DIR] [--json]
aeon strike|invalidate --where [--agent NAME] [--model MODEL] [--effort LEVEL] [--task ID] [--since DATE] [--until DATE] [--cause CAUSE] [--match TEXT] --reason TEXT [--fault setup|provider|record] [--include-landed] [--by NAME] [--evidence TEXT] [--fix TEXT] [--yes] [--root DIR] [--json]
aeon flag RUN-ID... --reason TEXT --by NAME [--fault setup|provider|record] [--evidence TEXT] [--fix TEXT] [--root DIR] [--json]
aeon flag --where [--agent NAME] [--model MODEL] [--effort LEVEL] [--task ID] [--since DATE] [--until DATE] [--cause CAUSE] [--match TEXT] --reason TEXT --by NAME [--fault setup|provider|record] [--evidence TEXT] [--fix TEXT] [--yes] [--include-landed] [--root DIR] [--json]
aeon flag --accept ID | --refuse ID | --list [--by NAME] [--root DIR] [--json]
aeon event EVENT --task ID::PROJECT [--subject S] [--repo R] [--outcome success|failure|cancel|error] [--reason rejected|superseded] [--agent A] [--model M] [--effort E] [--run-id ID] [--title TEXT] [--reviewer NAME] [--at TIME] [--commit SHA] [--added N] [--removed N] [--test-lines N] [--code-lines N] [--cost USD]
aeon dispatch --agent NAME --task ID::PROJECT --brief PATH --base REF [--dry-run]
aeon card
aeon scan [--root DIR]
aeon tools [--root DIR] [--json]
aeon tools name TOOL NICKNAME [--root DIR] [--json]
aeon tools name TOOL --clear [--root DIR] [--json]
aeon tools pair SYSTEM-ACCOUNT [--root DIR] [--json]
aeon tools unpair SYSTEM-ACCOUNT [--root DIR] [--json]
aeon protocols
aeon runs|watch --json [--root DIR] [--policy FILE]
aeon stop RUN-ID [--root DIR]
aeon signal RUN-ID TERM|INT|HUP|QUIT|KILL|USR1|USR2|STOP|TSTP|CONT [--root DIR]
aeon freeze RUN-ID|TASK [--root DIR]
aeon hibernate RUN-ID|TASK|--agent NAME|--all [DURATION] [--dry-run] [--json]
aeon hibernate RUN-ID|TASK --trim [--json]
aeon hibernate --list [--json]
aeon hibernate --tools [--json]
aeon wake RUN-ID|TASK|--agent NAME|--all [--json]
aeon pause [DURATION] [--agent NAME | --task ID | RUN-ID] [--json]
aeon resume [--agent NAME | --task ID | RUN-ID] [--json]
aeon resume RUN-ID|TASK --root DIR
aeon halt RUN-ID|TASK [--root DIR]
aeon priority RUN-ID|TASK high|normal|low|idle [--root DIR]
aeon slow RUN-ID|TASK [--cpu PERCENT] [--root DIR]
aeon slow --off RUN-ID|TASK [--root DIR]
aeon quota [--json]
aeon target [--json] [--root DIR]
aeon target AGENT [PERCENT] --by WHEN --why TEXT [--root DIR] [--json]
aeon target AGENT --clear --why TEXT [--root DIR] [--json]
aeon sign [FILE|-] [--as NAME] [--for TIME] [--ledger ID] [--root DIR]
aeon apply [FILE|-] [--dry-run] [--root DIR] [--json]
aeon ledger --json FILE
aeon ledger build [--root DIR]
aeon ledger survival [--root DIR] [--repo DIR]... [--budget SECS]
aeon ledger audit [--root DIR] [--prev DB] [--out FILE]
aeon ledger nightly [--root DIR] [--repo DIR]... [--repos-under DIR]... [--budget SECS] [--older-than DAYS]
aeon ledger cost --json [--root DIR]
aeon ledger report [--json] [--root DIR]
aeon report list
aeon report NAME [json|--json|text|build] [--root DIR] [--day YYYY-MM-DD] [--host ID|--by-host]
aeon report agent --agent NAME [json|--json|build] [--root DIR] [--day YYYY-MM-DD] [--host ID|--by-host]
aeon ledger archive [--root DIR] [--older-than DAYS] [--dry-run]
aeon ledger archive --extract LOG-PATH [--root DIR]
aeon ledger verify [--json] [--root DIR] [--head NUMBER:HASH] [--anchors FILE|-]...
aeon ledger head [--json] [--root DIR]
aeon ledger anchor add NAME FILE [--every 10m|1h|1d] [--root DIR]
aeon ledger anchor list [--json] [--root DIR]
aeon ledger anchor remove NAME [--root DIR]
aeon ledger anchor now [NAME] [--root DIR]
aeon ledger anchor print [--root DIR]
aeon sessions --agent <codex|claude|grok|deepseek|gemini-ag|gemini-cli> --json [--since RFC3339]
aeon export --brief FILE [--day YYYY-MM-DD]
aeon history --json [--days N]
aeon machine [--json]
aeon machine record [--minutes N] [--json]
aeon machine on|off
aeon market refresh [--root DIR] [--date YYYY-MM-DD] [--saved DIR] [--offline]
aeon market basket --json [--root DIR]
aeon market show --json [--root DIR]
aeon record probe --agent A --window W --used-pct N --resets-at T [--at T] [--root DIR]
aeon record statusline [--root DIR]
aeon record balance --agent A --usd-remaining N [--note TEXT] [--at T] [--root DIR]
aeon record event JSON [--root DIR]
aeon record created --run-id ID --orchestrator NAME [--for PERSON] [--task T] [--agent A] [--model M] [--root DIR]
aeon record instance --agent A --client C [--host subscription|openrouter] [--model M [--effort E] [--runs N]] [--first-seen T] [--last-seen T] [--root DIR]
aeon record file NAME PATH [--root DIR]
aeon profile [--agent X] [--root DIR] [--host ID|--by-host] [--routing FILE] [--brief FILE] --json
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
aeon agents add NAME --host subscription|openrouter|local [--cli C] [--model M]... [--pair MODEL=E1,E2]... [--default M] [--effort E] [--retired yes|no] [--root DIR]
aeon agents set NAME [--host H] [--cli C] [--model M]... [--pair MODEL=E1,E2]... [--default M] [--effort E] [--retired yes|no] [--root DIR]
aeon agents remove NAME [--root DIR]
aeon agents import FILE [--root DIR]";

/// A command with the options of all its lines in the help.
pub(super) struct Command {
    pub(super) name: &'static str,
    /// Empty where the command has none.
    pub(super) action: &'static str,
    values: Vec<&'static str>,
    switches: Vec<&'static str>,
}

impl Command {
    pub(super) fn flags(&self) -> impl Iterator<Item = &'static str> {
        self.values.iter().chain(&self.switches).copied()
    }
}

/// The options in a line of the help, and whether a value follows. It does in
/// `--x WORD`; a run is a word of its own, so none does in `--undo RUN-ID`.
fn options(line: &'static str) -> Vec<(&'static str, bool)> {
    let mut found = Vec::new();
    let mut words = line.split_whitespace().peekable();
    while let Some(word) = words.next() {
        if word.trim_start_matches('[') == "--" {
            found.push(("--", false));
            break;
        }
        let next = words.peek().copied().unwrap_or("[");
        let value = !next.starts_with(['[', '-', '|']) && !next.starts_with("RUN-ID");
        let parts = word.split('|').map(|w| w.trim_matches(['[', ']', '.']));
        found.extend(parts.filter(|w| w.starts_with("--")).map(|w| (w, value)));
    }
    found
}

/// Every command of the help: the parser and zsh know no other.
pub(super) fn commands() -> Vec<Command> {
    let mut rows: Vec<Command> = Vec::new();
    let reports: Vec<_> = aeon::report::registry().iter().map(|r| r.name()).collect();
    let lines = USAGE.lines().filter_map(|l| l.strip_prefix("aeon "));
    for line in ["-h", "--help"].into_iter().chain(lines) {
        let (names, rest) = line.split_once(' ').unwrap_or((line, ""));
        let actions = match rest.split(' ').next().unwrap_or_default() {
            "NAME" => reports.clone(),
            word if word.starts_with(|c: char| c.is_ascii_lowercase()) => word.split('|').collect(),
            _ => vec![""],
        };
        for name in names.trim_matches(['[', ']']).split('|') {
            for &action in &actions {
                let known = rows
                    .iter()
                    .position(|c| (c.name, c.action) == (name, action));
                let at = known.unwrap_or_else(|| {
                    rows.push(Command {
                        name,
                        action,
                        values: Vec::new(),
                        switches: Vec::new(),
                    });
                    rows.len() - 1
                });
                for (flag, value) in options(rest) {
                    let list = match value {
                        true => &mut rows[at].values,
                        false => &mut rows[at].switches,
                    };
                    if !list.contains(&flag) {
                        list.push(flag);
                    }
                }
            }
        }
    }
    rows
}

/// The words of a command: those that are no option, the options with their
/// values, and the command after `--`.
pub type Words = (
    Vec<OsString>,
    Vec<(&'static str, Option<OsString>)>,
    Option<Vec<OsString>>,
);

fn asks_for_help(word: &OsString) -> bool {
    word == "--help" || word == "-h"
}

/// Take the words after the name of a command apart. What a command needs,
/// and which of its options go together, is for the command to say. A value
/// is taken as it is, also when it looks like an option.
pub fn read(name: &str, args: &[OsString]) -> Result<Words, String> {
    let rows = commands();
    let first = args.first().and_then(|a| a.to_str()).unwrap_or_default();
    let of = |action: &str| rows.iter().find(|c| c.name == name && c.action == action);
    let row = of(first)
        .or_else(|| of(""))
        // The report of an agent by its full name.
        .or_else(|| of("hourly"))
        .or_else(|| {
            let help = args.first().is_some_and(asks_for_help);
            rows.iter().find(|c| c.name == name && help)
        })
        .ok_or_else(|| {
            let known = rows.iter().any(|c| c.name == name);
            match (known, first) {
                (true, "") => aeon::WRONG_WORDS.into(),
                (true, _) => format!("unknown action: {name} {first}"),
                _ => format!("unknown command: {name}"),
            }
        })?;
    let (mut plain, mut options, mut child) = (Vec::new(), Vec::new(), None);
    let mut rest = args
        .iter()
        .skip(usize::from(row.action == first && !first.is_empty()));
    while let Some(arg) = rest.next() {
        let word = arg.to_str().unwrap_or_default();
        let of = |list: &[&'static str]| list.iter().copied().find(|flag| *flag == word);
        if let Some(flag) = of(&row.values) {
            let value = rest.next().filter(|value| *value != "--");
            let value = value.ok_or_else(|| format!("{flag} needs a value"))?;
            options.push((flag, Some(value.clone())));
        } else if asks_for_help(arg) {
            options.push(("--help", None));
        } else if let Some(flag) = of(&row.switches) {
            if flag == "--" {
                child = Some(rest.cloned().collect());
                break;
            }
            options.push((flag, None));
        } else if word.starts_with("--") {
            return Err(format!("unexpected option for {name}: {word}"));
        } else {
            plain.push(arg.clone());
        }
    }
    Ok((plain, options, child))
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
        if row.flags().any(|f| f == "--") {
            out.push_str("      if (( ${words[(i)--]} < CURRENT )); then return 1; fi\n");
        }
        if !row.values.is_empty() {
            writeln!(
                out,
                "      case $words[CURRENT-1] in\n        {}) _files; return ;;\n      esac",
                row.values.join("|")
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
        if row.action == "anchor" {
            out.push_str(" add list remove now print");
        }
        out.push_str(" ;;\n");
    }
    out.push_str("    *) return 1 ;;\n  esac\n}\n\nif [[ $funcstack[1] != _aeon ]]; then\n  compdef _aeon aeon\nelse\n  _aeon \"$@\"\nfi\n");
    out
}
