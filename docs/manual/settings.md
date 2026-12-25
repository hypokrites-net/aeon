# Settings

[Manual](README.md)

## Contents

- [`aeon setup`](#aeon-setup)
- [The settings file, `.aeonrc`](#the-settings-file-aeonrc)
  - [`aeon config`](#aeon-config)
  - [Every setting](#every-setting)
  - [What stands elsewhere](#what-stands-elsewhere)
- [State dir and `aeon record`](#state-dir-and-aeon-record)
- [Projects](#projects)

## `aeon setup`

```sh
aeon setup                    # look, then ask for what is missing
aeon setup --check [--json]   # only look
```

It first looks and changes nothing: which Aeon this is and whether `aeon` starts
it, the settings file, the folder of the ledger and whether its records are
whole, who else can write there, what the ledger calls this computer, who signs
here, the recovery key, the security chip, the notes outside, the screen, and
the providers' programs with what shows that they are signed in. Each is
`good`, `missing`, `wrong`, or a `note` that asks for nothing. An older folder
with records is named and never moved or removed.

Then it asks for what is missing, a step at a time. On a terminal with at least 80
columns and 22 rows that is a window for each question, on any other one lines of
text; both ask the same.

| Step | What it sets | The same without questions |
| --- | --- | --- |
| where Aeon records | the folder of the ledger, in your settings | `aeon config set ledger.folder FOLDER` |
| aeon in every terminal | a copy of the program in your own folder of programs, only when you say yes | `aeon install` |
| your key | your name and the key that signs what you decide: in the security chip, in a file with a passphrase, or a key for SSH that you have | `aeon identity create NAME --kind person` |
| when your key is lost | the file of the [recovery key](identities.md#who-decides-identities-and-signatures) | `aeon identity recovery --file FILE` |
| the screen | what `aeon` opens with, how often it reads its figures and the providers' accounts | `aeon config set screen.look panels` and so on |
| a note outside | folders that show [how far the ledger is](ledger.md#aeon-ledger-anchor) | `aeon config set ledger.notes FOLDER` |
| names for your accounts | what you call the account of each provider that is here | `aeon config set providers.account-claude NAME` |

- **In a window** Enter takes what is chosen or what stands in the line, and the
  first letter you type takes its place. The arrows or a click choose a row, and a
  click on the chosen one takes it. Tab skips the step, F10 stops. Esc and a click
  beside the window go back a question or a step, and ask first when something you
  typed would be lost. What you type before a window shows is not for it. A step
  that is done says what came of it. The first window is the look, the last one the
  list of what was set, which stays on the terminal afterwards.
- **In lines** Enter takes the answer in brackets, `s` skips the step, `q` stops. An
  answer that is only one of these letters goes in quotes: `"s"`.
- **Folders and files** are typed whole, or from your home folder on with `~/`.
- **Nothing is written before you answered** all questions of a step, and each
  step is done before the next one begins. Stop where you like: what was done
  stays, and the next run asks for the rest. At the end stands what was set,
  what was skipped and the command for it, and what is left to you, each command
  on one line to copy. When nothing is missing it says `everything is set`.
- **`--check`** ends with 0 when everything is set and with 4 when something is
  missing or wrong. It lists every setting with its value and where it comes from.
- **Without a terminal** it does the same as `--check`, and inside a run of Aeon it
  asks nothing.
- It signs in to no provider and asks for none of their passwords or keys, uses
  no network and needs no rights of an administrator. Aeon asks for the passphrase
  of your own key as it always does, and shows and records none: never in a window,
  but on the terminal itself, and the windows come back after it.
- A settings file with a line that is not understood comes first: mend it, then
  start again.

`aeon install [--to DIR] [--replace]` copies the running program to
`~/.local/bin`, on Windows to `%LOCALAPPDATA%\Programs\Aeon`, or to another of the
usual places that is on your path already. It changes no path: when the folder is
not on it, it prints the line that puts it there. Another program of that name
stays, unless you say `--replace`.

## The settings file, `.aeonrc`

One text file in your home folder holds the settings of your account:
`~/.aeonrc`, on Windows `%USERPROFILE%\.aeonrc`. There is none until you set
something, and without one everything is as it always was. You may write it by
hand or with `aeon config`:

```ini
[ledger]
# On the big disk.
folder = /data/aeon

[screen]
look = panels
theme = high contrast      # easy on the eyes
```

- **What goes first:** what the command line says, then a variable such as
  `AEON_HISTORY_DIR`, then this file, then what is usual. `aeon config list`
  shows for every setting what holds and which of these it comes from.
- **One ledger.** Every command and every program that Aeon starts records in
  the folder that `[ledger] folder` names. When `AEON_HISTORY_DIR` names another
  one, the variable goes first and every command says so in one line. Aeon sets
  that variable for the programs it starts, so that they stay with its ledger.
- **Form.** `[section]`, then `name = value` lines. A `#` at the start of a line,
  or after a space, begins a comment. Quotes keep a value that has a ` #` in it, or
  a comma in a list. `~/` is your home folder; other paths are whole ones.
- **Your comments stay.** `aeon config` and the screen change one line in its
  place. A setting that is not set stands as `#name = value`, without a space
  behind the `#`, and is not read.
- **What Aeon can't understand stops it.** A name or value that it does not know
  is told with its line and the nearest name, and no command is carried out until
  you correct that line or put a `#` before it: a mistyped `folder` would otherwise
  send your records to another ledger. `aeon config` still works. `aeon top` still opens and shows a warning;
  it shows no ledger when the wrong line may be the ledger's folder. The same is
  true of a file that can't be read or belongs to another account, and of a folder
  that is not there, as on a disk that is away.
- **Rights.** Aeon writes it for your account alone, as a new file that takes the
  old one's place. A link stays a link. `.aeonrc.lock` beside it is empty and keeps
  two programs from changing it at once.
- **No secrets.** What looks like a key or a password is refused.
- **Windows and WSL** have a home folder each, and so a file and a ledger each.
  Let them not record in one folder at the same time: there is [no lock that both
  see](ledger.md), and the ledger forks.

### In the live view

F4, then F9 or a click on `settings`, opens the same settings as
[windows](screen.md#settings): a section, a setting, its new value.

### `aeon config`

```sh
aeon config list                    # every setting, its value and where it comes from
aeon config get screen.theme        # what holds, alone on a line
aeon config set screen.theme dark
aeon config set ledger.notes "/mnt/usb/aeon, /mnt/server/aeon"
aeon config unset screen.theme      # back to what is usual; the line stays as a comment
aeon config path                    # where the file is
```

`list --json` gives the same for programs: `settings` with `name`, `value`,
`from` (`variable`, `file`, `screen` or `default`), `line` and `about`, and
`wrong` with the lines that can't be used. It ends with 1 when there are any, as
`get` does. A name that is not known ends with 2 and names the nearest. Inside a run
nothing can be changed: only the owner changes the settings.

### Every setting

| `[ledger]` | |
| --- | --- |
| `folder` | the folder that Aeon records everything in, the [state dir](#state-dir-and-aeon-record). `config set` makes it when it is not there, and moves nothing. `AEON_HISTORY_DIR` goes first |
| `host` | what the ledger calls this computer, see [`aeon host`](hosts.md#aeon-host). `config set` names it in the ledger, too; a name that you write by hand counts for a ledger that has none for this computer yet. The name that the computer or your account has is refused, as Aeon keeps neither |
| `notes` | folders on another disk or computer where Aeon [notes every hour](ledger.md) how far the ledger is, in a file `aeon-ledger-1a2b3c4d.jsonl` in each |
| `keyrings` | files with public keys that Aeon looks in for the name of an unknown key, beside the [attached ones](identities.md#whose-key-is-this-lookup-and-keyrings) |
| `encryption` | reserved: only `off` |

| `[screen]` | |
| --- | --- |
| `look` | `classic` or `panels`: what `aeon` and `aeon top` open with. `--look` and `--classic` go first |
| `theme` | the [colours of the panels](screen.md#panels) |
| `delay` | how often the figures are read, from `100ms` to `10s`. `--refresh` goes first |
| `panels` | those that show: `computer`, `providers`, `agents`, `events`, `ledger` |
| `minutes` | minutes between two readings of a provider's account, 1 to 90 |
| `minutes-codex`, `minutes-gemini`, `minutes-grok` | the same for one provider |
| `actions` | `on` to use freeze, hibernate, halt, slow and priority, which are not tested enough yet. `AEON_UNTESTED_ACTIONS` goes first |
| `background` | `stay` or `never`: whether `aeon top` [goes on in the background](screen.md#in-the-background) when its window closes. With `never` it ends with its window, as before |

What you choose on the screen (`+`, `-`, `m`, `1` to `5`, `<`, `>`) is remembered.
It changes the line in this file where there is one, else it goes into
`view.json` in the state dir, as before. The sizes of the panels are always there.

| `[identity]` | |
| --- | --- |
| `name` | whose key signs what is decided here, when this account has the keys of several persons |
| `keep` | where a new key of a person is made: `chip`, `software` or `own`. `--keep` goes first |

| `[log]` | |
| --- | --- |
| `level` | how much benchmarks and tuning tell: `off`, `error`, `warn`, `info`, `debug`, `trace`. `--log`, then `AEON_LOG` go first |
| `folder` | the folder with the logs of the runs: `aeon run` without `--log` makes one there with the run's name, and `aeon runs`, `watch`, `stop` and `signal` look there |

| `[providers]` | |
| --- | --- |
| `show` | the providers with a line on the screen: `claude`, `codex`, `gemini`, `grok`, `openrouter`, `others`. One that is left out still shows while something of it runs |
| `folders` | folders where Aeon looks for the providers' programs, beside the path |
| `registry` | the folder of `agents.json`, the list of agents. `AEON_HOME` goes first |
| `account-claude`, `account-codex`, `account-gemini`, `account-grok`, `account-openrouter` | what you call the account that a tool is signed in to. The screen shows it in the provider's details. It is a name of your own, never an address, or `none` |

### What stands elsewhere

Some things last and are not in this file, as they belong to a ledger and go
with its folder, whichever account opens it:

| What | Where | Why |
| --- | --- | --- |
| Whether runs count only with signatures | in the ledger, `aeon identity require on` | it is a signed record that says from when on; no line in a file may undo it |
| Attached keyrings, places of `aeon ledger anchor add` | `keyrings.json`, `anchors.json` | Aeon remembers a hash or the last note of each |
| Whether `aeon machine` measures | `machine.json` | it ends the measuring of every Aeon that uses the folder, at once |
| Plans, models, projects, prices, git trees | `config/`, `history.json` | they say how the records of this ledger are counted |
| Tuning, prompts, benchmarks | `tuning-state.json`, `bench/` | results, not wishes |
| The agents themselves | `agents.json` in the registry's folder | a list with commands of its own, `aeon agents` |
| The sizes of the panels | `view.json` | only the screen has a use for them |

Variables that Aeon sets for a run (`AEON_TASK`, `AEON_FEEDBACK_AGENT`,
`AEON_FEEDBACK_MODEL`, `AEON_STOP_FILE`) are for that run alone.

## State dir and `aeon record`

Every command that reads recorded data reads the state dir (`AEON_HISTORY_DIR`,
else `folder` in the [settings](#the-settings-file-aeonrc), else
`%LOCALAPPDATA%\.aeon` or `~/.aeon`), never the current directory, unless
`--root DIR` names another one. For three kinds of
command `--root` is a narrower folder: the market folder for the `market`
commands (default `market/` in the state dir), the bench folder for `bench
run`, `report` and `schedule` (default `bench/` in the state dir), and the run
log folder for `runs`, `watch`, `stop` and `signal` (default: `folder` in
`[log]` of the settings, else `logs` in the
current directory, where the runs were given their `--log`) and for `freeze`,
`resume`, `halt`, `slow` and `priority` (default: wherever the event log knows runs). The agent
registry has a home of its own: `AEON_HOME` moves `agents.json` and nothing
else, so records stay where they are when it is set. Set both variables to
keep a trial apart from your own data.

On Windows a program that a packaged app started, such as the Claude desktop
app, gets a private copy of some files it changes under `%LOCALAPPDATA%`, so
an Aeon started there and one in your own terminal may each have a
`records.db` of their own.

| Path under the state dir | Holds |
| --- | --- |
| `events.jsonl` | the protocol event log (`aeon run`, `aeon event`), the main source |
| `records/*.jsonl`, `records.db`, `records.lock` | ledger events, the SQLite build of them and of the event log, and its writer's lock |
| `keys/` | the software keys of this account, what belongs to those in the security chip, and where the public half of your own key is ([who decides](identities.md#who-decides-identities-and-signatures)) |
| `keyrings.json`, `found-keys`, `key-sources.json` | which files of public keys are attached, the keys that [`lookup --online --save`](identities.md#asking-key-servers-and-lists-online) kept, and the addresses it may ask |
| `chain.json` | how far the ledger's chain went, a note for the next writer; made again when it is gone |
| `anchors.json` | the places of `aeon ledger anchor`, and what each got last |
| `config/` | `accounts.json` (nicknames and pairs of `aeon tools`), `plans.md`, `models.json`, `off.json`, `capabilities.json`, `effort-features.json`, `projects` |
| `market/prices.json`, `market/archive/`, `market/data/` | market prices, daily archive, fetched pages |
| `benchmarks/`, `bench/`, `calibration/`, `tuning-state.json` | benchmarking, profiling and tuning |
| `tasks/` | task rows for prompt compiling (`<Agent>[.started].json`, `brief_text` inline) |
| `reports/` | built reports and `notes.md` |
| `statusline.json` | the last reading that `aeon record statusline` stored |
| `last-read.json` | when each figure of a plan was [read last](usage.md#readings-that-repeat) |
| `account-salt` | the random number in the [marks of accounts](usage.md#whose-account-aeon-tools); keep it, and give it to nobody |
| `host.json`, `host.lock` | which revision of its [host](hosts.md#aeon-host) this computer is and when it looked last, a note made again when it is gone, and who looks now |
| `machine.jsonl`, `machine.json`, `machine.lock` | the records of `aeon machine`, whether it is on, and which Aeon writes |
| `view.json` | how often the live view reads its figures (`refresh_ms`), and each provider's account (`account_minutes`) |
| `history.json`, `history.jsonl` | settings (prices, git trees) and journal of `aeon history` |
| `instances.db`, `installed.json` | agents seen and agent CLIs found |

Data arrives through the CLI (every line written is canonical JSON with its
place in the [ledger's chain](ledger.md#aeon-ledger-verify---json---root-dir---head-numberhash---anchors-file-)):

- `aeon record probe --agent A --window 5h|weekly|monthly --used-pct N --resets-at T [--at T]`
- `aeon record statusline` (Claude's week and five hours, from standard input; prints one short line)
- `aeon record balance --agent A --usd-remaining N [--note TEXT] [--at T]`
- `aeon record created --run-id RUN-ID --orchestrator NAME` (whose task a run is, signed by its orchestrator before the run starts; optional `--for PERSON`, `--task`, `--agent`, `--model`)
- `aeon record event JSON` (start, end, task-start, task-end, verdict, outcome, progress, note, probe, balance, correction, orch, flag or dispatch; any other kind is refused; a strike is written by `aeon strike`, a host by `aeon host`, a tool by `aeon scan`)
- `aeon record instance --agent A --client C [--host subscription|openrouter] [--model M [--effort E] [--runs N]] [--first-seen T] [--last-seen T]`
  (an agent seen in recorded history, into `instances.db`; it only widens what is there and adds no live row;
  `--host` is needed when the client does not tell it)
- `aeon record file NAME PATH` (the settings and task files above)

The live view's BALANCE and PACE come from these readings and show
`unknown` until something records one, and again once the window it belongs
to has reset. A failed probe in between is only noted beside them. `aeon scan` (and the live view, when the provider's countdown ends) records Grok's and
Gemini's; `aeon run` and `aeon quota` store Codex's from its own logs, and
`aeon run` the ones Claude reports, `aeon record statusline` the ones Claude
Code hands on; else use `aeon record probe`.

## Projects

A project is any name of 1 to 64 letters, digits, spaces and `_ - &`, with
sub-projects after a dot: `T12::Website`, `"T12::R&D"`,
`T12::Website.Shop`. A shell needs quotes around a name with a space or `&`.
A task without a project is refused.

To have misspelt names refused, keep a list: a text file with one project a
line (lines that begin with `#` are comments), recorded with

```sh
aeon record file projects projects.txt
```

From then on `aeon run`, `aeon event`, `aeon dispatch` and the MCP tools take
only these and their sub-projects, in any case, and record the name as the
list spells it. Recording a new file replaces the list; one without names
lets every name pass again. What was recorded before is read as it is.
