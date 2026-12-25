# Usage and limits

[Manual](README.md)

## Contents

- [`aeon quota`](#aeon-quota---json)
- [Balance and pace on the screen](#balance-and-pace-on-the-screen)
- [Readings that repeat](#readings-that-repeat)
- [Another date than the reset: `aeon target`](#another-date-than-the-reset-aeon-target)
- [Whose account: `aeon tools`](#whose-account-aeon-tools)
- [When a provider's account is read](#when-a-providers-account-is-read)
- [Claude's own figures](#claudes-own-figures)

## `aeon quota [--json]`

Updates `records.db` in the state dir and shows the newest observation per
agent and window from both stores, `records/*.jsonl` and `records.db`: the
readings the live view, `history`, `export`, the reports and the policy caps
use. A reading whose window ended is shown as `unknown` with the last good
figure; in JSON it carries `unavailable_since`. When a later probe failed, the
reading stays until its window ends, with `probe failed` and the time; in JSON
it carries `probe_failed_at`, and what decides on a fresh figure must not take
it for one: `aeon tune` refuses a paid pass on it. JSON is an array with UTC timestamps and a nullable reset.
Both this command and ledger builds sample the last 256 KiB of Grok's unified
log and each of the four most recently modified Codex rollouts. Older readings
survive rebuilds. Check the observation time when logs are quiet or missing.

## Balance and pace on the screen

Balance and pace come from the newest reading Aeon has stored for the
provider's week, in either of its two stores: `records/*.jsonl` (`aeon record
probe`, `aeon record balance`, `aeon scan`) or `records.db` (`aeon run`, `aeon
quota`), or in the session files of Codex and Grok, which the view reads once
a minute as `aeon quota` does. They show `unknown`, with the last good reading on the second line,
when the window has reset since. A later probe that failed hides nothing: the
figures stay, and the second line says how old they are and that the probe
failed, as in `read 2h ago, probe failed`. Any figure older than 20 minutes
has its age there, for Codex as `last run 2h ago`, because Codex notes its share
only while it works. Dollars have no
reset, so the last balance stays the same way. A pay-as-you-go account (OpenRouter)
has no week to keep pace with: its PACE is always a dash. Codex calls its limits `primary` and `secondary`; one that resets more
than six hours after a reading is its week. Weekly pace is the elapsed percentage of the seven days
before the reset.

## Readings that repeat

A reading with the figure and the reset of the last one says nothing new, so it is
no record. Aeon keeps only when it was read, in `last-read.json` in the state dir, and
the screen, `aeon quota` and the reports show that time. The next record, with
another figure, says in `held` until when the last one stood, so the ledger knows it
without that file. `aeon record probe` then prints the reading with `"recorded":false`.
A failed probe, the first answer for the same window after one, the readings a run takes
when it begins and ends, and balances in dollars are always records.

## Another date than the reset: `aeon target`

Pace counts to the provider's reset. When you want an agent's share used by
another date, say so. You know, for example, that a reset of Claude's week will
be pressed on Thursday at 23:00, so what is left then is lost:

```sh
aeon target Claude 100 --by "2026-12-24 23:00" --why "the reset is pressed then"
```

It answers `Claude: 100% until Thu 2026-12-24 23:00 PST (UTC-08:00), set by
machine: the reset is pressed then`. **Aeon presses nothing at a provider.** A
target only moves the date that Aeon counts to; the provider's own reset and
share stay as they are read.

- `aeon target Claude --clear --why "not pressed after all"` takes it back.
  `aeon target` shows what holds now, with `--json` for programs.
- The percent is what is to be used by then, from 1 to 100, and 100 when it is
  left out. The agent is one that Aeon knows, or its provider.
- The time is the computer's own unless it names a zone: `2026-12-24 23:00`,
  `23:00` (the next one), `Thu 23:00` or `2026-12-25T07:00:00Z`. It is later than
  now and at most 60 days ahead.
- Pace, the mark in the balance bar and the time the balance lasts count to the
  target or to the reset, whichever is earlier. `aeon quota` names the target, and
  `aeon quota --json` and the hourly report have it as `target`: `ends`, `use`, `by`,
  `why`, and `ends_effective`, the earlier of the two. The week's chart in that report keeps its
  even line to the reset. The provider's details on the screen say `100% until Thu 23:00 PST, set by NAME: WHY`.
- One for OpenRouter is for every agent that is paid from that account and has none
  of its own.
- It is over by itself at its time, or when a reading shows that the provider's
  week began anew since. Of several for one agent the newest counts.

### From another computer or program

The account that the state dir belongs to needs no signature. Its target is
signed with this computer's key when there is one, as other records are; without
one it counts all the same and says `unsigned`. From anywhere else a message
counts only in a signed envelope:

```sh
echo '{"kind":"target","agent":"Claude","ends":"2026-12-25T07:00:00Z","use":100,"why":"the reset is pressed then"}' > message.json
aeon sign message.json --as planner > envelope.json
aeon apply envelope.json
```

`{"kind":"target","agent":"Claude","clear":true,"why":"not pressed after all"}`
takes it back. A message has at most 4 KB and no other fields, and `why`, which it
needs, at most 200 characters.

- `aeon sign` puts the message, from a file or from standard input, into an
  envelope signed by a person or an orchestrator with an
  [identity](identities.md). `--as NAME` says which when this account has several. It
  counts for an hour, or as long as `--for 12h` says, a week at most. On a computer
  with a state dir of its own `--ledger ID` names the ledger it is for: `chain` in
  `aeon ledger head --json` there. That ledger must know the key
  (`aeon identity add NAME --public-key FILE`).
- `aeon apply` takes an envelope, or from the owner's account a plain message, from
  a file or from standard input. `--dry-run` says what it would do and changes
  nothing.
- A refused one changes nothing. The checks and their exit codes, in this order:
  10 form and size, 11 made for another ledger, 12 a time that is over or too far,
  13 the key (not known here, retired, or without the right), 14 the signature, 15
  carried out before. 4 is a command without the right: not from the owner's account,
  or from inside a run. 2 is a wrong command line, 1 anything else.
- An agent that `aeon run` started can neither set, sign nor apply one. Aeon sees
  that by the processes above it and by what holds the run together, not by a
  variable. A program that gets itself started by another one, such as the
  system's scheduler, is not seen, nor on Linux without cgroups one that left both
  its parent and its process group; only an account of its own for agents stops that.

## Whose account: `aeon tools`

```
aeon tools [--json]
aeon tools name TOOL NICKNAME|--clear
aeon tools pair SYSTEM-ACCOUNT
aeon tools unpair SYSTEM-ACCOUNT
```

```
TOOL    VERSION  SYSTEM ACCOUNT  PROVIDER ACCOUNT  SIGNED IN  SINCE
claude  2.1.286  a-3fa9c1 (this)  team-main         yes        2026-12-24 08:00 UTC
codex   0.98.0   a-3fa9c1 (this)  no nickname       yes        2026-12-24 08:00 UTC
```

The ledger knows each agent tool of this computer: its version, for which account
of the system it is there, whether it is signed in and to which account. `aeon
scan` and the live view, every ten minutes, look. They write a record when
something is other than before (a new tool, another version, signed in or out,
another account, gone), and none when nothing is.

- **No record says who you are.** An account of the system is a mark such as
  `a-3fa9c1`. An account at a provider is the nickname you give it, and a mark such
  as `p-1b2c3d` when the tool says by itself which one it uses. No address, name, ID,
  key or token is kept or shown, and Aeon opens no file with sign-in data.
- **What Aeon asks:** `claude auth status --json` and `codex login status`, from the
  versions on that have them. Neither sends a prompt. Of the answer it keeps
  yes or no and the mark. Claude Code states its organisation, so two people of one
  organisation have the same mark. Other tools count as signed in once they tell their
  usage, else as `unknown`; that somebody signed out of one of them is not seen. Nor
  is a sign-in with the environment of a single run, such as another `CODEX_HOME`.
- **What a mark gives away:** that two records are of one account, how many
  accounts there are, and when somebody changed theirs. It is made with a random
  number in the file `account-salt` in the state dir, which is in no record. With
  the records alone nobody can try out names; who can read the state dir can. So
  leave `account-salt` out when you hand the ledger on. When it is lost, every account gets a new
  mark.
- **`aeon tools name codex plus-main`** names the account that Codex uses now. A
  nickname is up to 24 letters, digits, `-`, `_` and `.`; what looks like an address, a
  number, a key or the account's ID is refused, and so is one that another account at the
  same provider has. If the tool says which account it uses, the
  nickname stays with that account: after a sign-in to another one the new one has no
  name, and it is back when you go back. Codex does not say it: name it again after you
  change. `openrouter` names the account that pays for agents on OpenRouter.
- **Runs and readings** carry the two marks from then on, as `os_account` and `account`.
  Older records stay as they are.
- **Windows and WSL** have an account each. Where both use one state dir, `aeon tools
  pair a-0a1b2c`, with the mark that the list shows, counts them as one in reports.
  It joins figures and gives nobody a right.
- Inside a run only the list works: a worker names no accounts.

Who used how much of an account is in [`aeon report usage`](reports.md#usage).

## When a provider's account is read

Each provider has a countdown of its own in the REFRESH column, 30 minutes
long at first:

- `27:42`: that long until its figures are read again. `reading`: under way.
  `failed 12:05`: the last try brought nothing, and the next one is in that time;
  the figures that stand are the older ones.
- `<` and `>` (or `,` and `.`, without Shift) make the time between two readings
  of the provider under the cursor a minute shorter or longer, from 1 to 90
  minutes. The countdown changes at once, and the choice is kept in `view.json`
  in the state dir, or as `minutes-codex` and so on in the
  [settings](settings.md#every-setting) where those say something of minutes. `-` and `+` are something else: how often the screen's
  figures are read, in milliseconds.
- F5 reads all of them now and starts every countdown again. Grok and Gemini are
  asked over their own command line tools (`grok usage`, `agy usage`), and not
  twice within 15 seconds, because providers limit how often they may be asked; the
  view then says so. Codex's figures are in its own session files.
- `by hand 12m`: Aeon can't ask by itself, and the last recorded figure is that
  old. That is so for Claude and OpenRouter, and for a tool that is not
  installed. `aeon record probe` and `aeon record balance` record one.
- `sent 12m`: the figure comes by itself while the agent works, and is that old.
  That is so for Claude once Claude Code hands its share on
  ([Claude's own figures](#claudes-own-figures)), and after a run of `aeon run`. It has no countdown: when nobody works with Claude,
  nothing comes and the age grows.
- A newer figure that turns up in between, in the files of Codex or Grok or in
  the records, shows at once and leaves the countdown alone. A countdown that
  ran says nothing about the age of a figure: the second line does.
- Below 94 columns LOAD and PROCS give way to this column (they are in the
  details); below 80 it is on the second line, as `refresh 27:42`.

## Claude's own figures

Aeon can't ask for Claude's share of its plan, but Claude Code gets it with every
answer and hands it on in two ways. Both only pass on what is already there: no
question to Anthropic, no sign-in data, no use of the plan. Aeon sets up neither;
add the one you want yourself.

The desktop app (Code tab), the terminal and VS Code: the mod in
`mods/aeon-usage`, a plugin of one small file. After Claude's turns, at most every
10 minutes over all sessions, it starts `aeon record statusline` with the figures.
In a terminal, from this folder:

```sh
claude plugin validate mods/aeon-usage
claude plugin install aeon-usage --marketplace ./mods
```

The first line only lists what it does; the second one installs it for all your
projects, for sessions started from then on. If `aeon` is not on the PATH, give its
full path with the install: `--config aeon=PATH-TO-AEON`. The mod is used
from this folder, so leave it where it is. `claude plugin uninstall aeon-usage@aeon` takes it out again.
Mods need Claude Code 2.1.287 in the terminal, 2.1.286 in the desktop app. They
don't run in the desktop app's WSL and SSH sessions.

The terminal alone: a status line. In `~/.claude/settings.json`:

```json
{ "statusLine": { "type": "command", "command": "aeon record statusline" } }
```

It shows `Claude week 41%, 5h 23.5%` below the prompt. Write a path with forward
slashes. A status line of your own can stay: let it pass its input on to
`aeon record statusline` as well. Claude Code's documentation describes the status
line for the terminal and names no other place; for the desktop app use the mod.

Aeon stores the week and the five hours with the time of Claude's last answer in
that session, so an idle session never makes an old figure look fresh; where Claude
Code does not say that time, only a higher figure or one of the next week counts.
The same figure is looked at once a minute at most, and
[is no record of its own](#readings-that-repeat). Input without `rate_limits`, as
with an API key or before the first answer, is ignored. Work with Claude elsewhere,
on the web, a phone or another computer, shows with the next answer here.
