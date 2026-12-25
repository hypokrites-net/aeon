# The screen and its keys

[Manual](README.md)

## Contents

- [Panels](#panels)
- [Live view](#live-view)
  - [The runs behind a count](#the-runs-behind-a-count)
  - [Settings](#settings)
  - [Keys and menus](#keys-and-menus)

## Panels

`aeon top --look` shows the figures of the [live view](#live-view) in five
panels; `aeon` and `aeon top` stay the classic view, unless `look = panels` in
the [settings](settings.md#the-settings-file-aeonrc) says otherwise: `aeon top
--classic` then shows the classic view once. The panels need at least
80 columns and 22 rows. On a smaller terminal or a Linux console `--look` says
so and shows the classic view. `--refresh` goes with it.

| Key | Panel | Shows |
| --- | --- | --- |
| 1, c | computer | its grade for the agents' work, and processor, memory, disks and network now and before |
| 2, o | providers | a line each: a bar of what is left with a mark where an even pace would be, how far that is off, and what is left. For one that is paid as it is used, the bar is what is left of the money last paid in, without a mark |
| 3, a | agents and tasks | each provider with what runs, its state, processor, memory and time |
| 4, e | events | what ended, was struck or waits for a decision |
| 5, d | ledger | each host that writes to the ledger, and the agents that write from it |

The number shows or hides a panel, and `view.json` keeps the choice, or
`panels` in the [settings](settings.md#every-setting) where that is set. The lit
letter of its name selects it: the arrows then go through its rows. Tab goes
from the agents to the events, the ledger and back. Its colour is that of the
other keys, or another one of the theme where that would hardly stand out;
without colours it is underlined.

The first line has the date, the time in UTC, the [counts of that
day](#the-runs-behind-a-count) and the name of the colours.

- **Inspector.** Enter, or a click on a row, opens all that is known of it over
  the providers, with the lists still in sight; the arrows go on to the next
  row. Esc closes it, J and K scroll. For a task or chat of Claude or Codex it
  shows the last message and the newest steps. Aeon reads these from the
  agent's own session log only while the inspector is open, blanks secrets in
  them, shows no command lines and keeps nothing of them.
- **Graphs.** Above the middle (▲) is what the agents take, below it (▼) all
  else. For the network it is received above and sent below: what each program
  sends can't be read without administrator rights. The agents' part of the
  disks is worked out from the bytes that programs read and write, some of
  which never reach a disk, so it has a `≈`.
- **Sorting.** Left and Right change what the selected panel is sorted by, which
  stands in its frame (`< cpu >`); `r` reverses it. In the table they fold; here
  Space does.
- **Events.** What has a record says how it ended. `ended` is a task or chat that
  left while this view ran and that no record tells of. `failed` and `lost` mean
  what they mean in [the first line](#the-runs-behind-a-count). A run whose work
  was turned down is `rejected`, and one that `finished` without a change says so
  behind its name.
- **Ledger.** `/min` counts the records of the last ten minutes. An agent is
  `writing` when one of its records is not older than that. Records from before
  hosts had a name count for the only host that the others name, and its details
  say how many they are; with several hosts they stand under `unknown host`.
  `Signed` counts among the records of the chain: ends of runs, decisions and
  identities are signed, readings are not, and a signature covers all records
  before it, as each holds the hash of the last. The details name each key that
  signed there, as in `machine · host-6eab64dd · SHA256:V8ZQYu3d…`, with how
  many records it signed, the last one and the whole fingerprint. The key of a
  machine is just called `machine`, so its host always stands with it. Each
  record says `signed by NAME` behind it or on the next line; one without a
  signature says nothing, and one whose signature is not good says
  `signature refused` and why. `no name known` is a key that no identity here
  has, so its signature can't be checked. A host's details also count the older
  lines that are not from the chain and that it
  [has sealed](ledger.md#lines-from-outside-the-chain). The ledger tells who writes to
  it, not who reads it. A screen under 116 columns and 42 rows opens without
  this panel: 5 shows it, in the place of the computer where there is no other.
- The right line of a frame opens to a thin box that shows where in a longer list
  you are.
- **Mouse.** A click on a row inspects it, on a panel's name selects it, on
  `<` and `>` sorts it, on the theme's name opens the colours. The wheel scrolls
  what is under the mouse, and the scroll bar can be dragged.
- **Sizes.** Drag the border between two panels to resize them; `0` gives them
  their own sizes back. `view.json` in your own state dir keeps the sizes with
  the shown panels and the colours, so the next start looks the same. They are
  shares of the window, one set for wide and one for narrow windows.
- **Windows** over the panels, such as the list of keys, the colours, a run's record
  and the [settings](#settings), all work alike: the arrows or a click choose a
  row, Enter or a click on the chosen one takes it, and Esc or a click beside the
  window closes it. When something you typed would be lost, it asks first: Esc
  again leaves it, any other key goes on.
- `m` opens the list of colours: Aeon's own (btop, dark, light, high contrast)
  and the 41 themes that come with btop. The arrows show each at once, Enter
  keeps it, Esc goes back; `view.json` remembers it, or `theme` in the
  [settings](settings.md#every-setting) where that is set. The theme's text and ground
  are the terminal's own colours until Aeon ends.
- `+/-` in the last line is how often the figures are read; the keys beside
  Backspace, those of the keypad and a click change it.

## Live view

Run `aeon` or `aeon top` from any folder, in Windows Terminal or a Linux
terminal. It reads the instance store, the event log and the recorded readings in the state dir, the OS, and
the agents' own session data, never the folder it was started in.
[docs/LIVE-FEED.md](../LIVE-FEED.md) lists every source and every state shown.

The first line holds the date and the time in UTC, the processor and memory use of the whole
computer (on Linux, of the machine Aeon runs in), and how often the figures
are read, then how many runs landed, failed, were lost or are left out that day:

```
Aeon  24 DEC 26  07:50:12 UTC  CPU 82%  MEM 57%  - 2000ms +  landed 129  failed 3
```

- `+` and `-`, or a click on them, change that delay by 100 ms, from 100 to
  10000 ms. It starts at 2000 ms, or at what `aeon top --refresh 500ms` (or
  `2s`) says; the last choice is kept in `view.json` in the state dir, or in
  `delay` of the [settings](settings.md#every-setting) where that is set.
- Clock, processor and memory use, that of each row included, follow the
  delay. The list of processes, the sessions and the records are read at most
  once a second, the lines changed in a repository every 10 seconds.
- When a reading takes longer than it should, how long it takes stands dimmed
  behind the delay.
- Keys, menus and what an action did never wait for a reading, whatever the
  delay is. A new reading leaves the selected row, the folds, an open menu and
  the search as they are.
- On a narrow screen the seconds leave first, then the date, then the last of
  the counts.

[The sample screen](../../README.md#the-screen) shows the table.

- The providers Aeon knows (Claude, Codex, Gemini-AG, Grok, OpenRouter) always
  show, with balance, pace and the totals of all their processes.
- REFRESH counts down the minutes and seconds until Aeon reads a provider's
  account figures (balance, pace, reset) again. See
  [when a provider's account is read](usage.md#when-a-providers-account-is-read).
- A model·effort row shows only while a job of it runs. What ran before stays
  in the instance store and in `aeon agents list`.
- Each job is one row under its model, its background agents indented under
  it; an agent's row names its model when that differs from its session's. A
  job whose model or effort is unknown stands directly under its provider, so
  nothing that runs is hidden. A process of no known provider is under `Other`.
- A job's row says its kind, its name, where it runs, its state and its age:
  - kind: the task ID where the job carries one (the first its title names;
    the name then leaves it out), else `TASK` when it does work and `CHAT`
    when it only talks. This is judged from actions, not from
    intent: in the current turn (between turns, the latest) it ran a command,
    changed a file, or has a background agent. Answering, searching the web
    and only reading files stay a chat. A dispatched or headless run without an ID is
    always `TASK`. `-` when nothing tells, as in a Grok Bot conversation that
    shows no work: the app's files leave some of it out.
  - name, in double quotes: the session's title, else the folder it works in.
  - where: `app` (a desktop app hosts it), `terminal` (a CLI at a shell
    prompt) or `agent` (inside a session); nothing for a dispatched run, or
    when it cannot be told.
- Anything more (tokens, lines changed, folder; for a provider, how old its
  reading is once that is over 20 minutes or its newest probe failed, or its last
  good reading when it is unknown) is on a second line. A short screen
  leaves out as many of these as it must, from the bottom. Jobs in one
  repository share its line count, and the row says so.
- The Claude, Codex and Grok Bot desktop apps are one line each under their
  provider. A conversation open in Grok Bot is a job, `busy` while it changed
  within the last minute; its age is the time since that change.
- The last finished run of a provider has a line for five minutes after its
  end, `Finished T1813: tide tables  42s ago` or `Struck T1813  42s ago`: its
  task and its [name](runs.md#the-name-of-a-run), else the one of them that is
  known, else the start of its ID, and the time since its record says it
  ended. One with a flag stands there as `Review T1813  3h ago` until it is
  decided. A narrow screen shortens the name, not the time. Older ones are in the provider's details, with their IDs, and in
  the form that Strike opens on its row. A provider that has only finished
  runs, none of them today, does not show.
- An agent of a session that was given another task shows that one, and
  `started as` before the title it began with. Aeon knows it when the
  session wrote "next task" or "new task" and an ID on one line. When its
  last message that named tasks named only others, the row begins with
  `started as`, because it may have another one now. Of these messages Aeon keeps nothing
  but the task IDs.
- A run that is lost, orphan, leftover or stalled is counted on one line
  under its provider, `2 leftover  1 lost`; while there is none, nothing
  shows. Space or Right on that line opens a row for each: task, agent,
  condition, age, memory held, and why. See
  [runs without an owner](runs.md#runs-without-an-owner).
- Enter opens the details of any row: process IDs, threads, CPU, memory and
  load per process, how the job was started and what says so.

CPU is the share of host capacity since the previous sample, so the first
sample shows a dash, as does anything unavailable. FILES counts open files
(handles on Windows), LOAD is the one-minute average. No command lines are
displayed and no deep tracing is turned on.

See [Usage and limits](usage.md#balance-and-pace-on-the-screen) for balance and pace.

Quiet (10 minutes) and stalled (30 minutes) are judged from the activity of
the process tree.

### The runs behind a count

`landed`, `failed`, `lost` and `left out` in the first line count runs, not
tasks, of the UTC day that stands there: it begins at 00:00 UTC, whatever the
time is where you are. They come from `records.db`, which follows the event
log. `lost` and `left out` show only when there are any; `landed not reported`
means nothing ever reported a landing.

A run **failed** when that was decided, or when it ended with an error, or its
check did not pass, and nobody has decided anything about it yet. The reports
count such a run only when `aeon run` made it. Work that was rejected or
superseded is no failure of the run, nor is a run that you stopped, or one that
ended well and changed nothing. `lost` are those of which nobody knows how they
ended. A run that is struck is left out, whatever else it is.

A click on one of these words opens a window with exactly the runs it counts;
so does the lit letter of the word, also when the line has no room for it:

| Key | Lists |
| --- | --- |
| n | la**n**ded |
| i | fa**i**led |
| t | los**t** |
| l | **l**eft out: not the model's fault, or struck |

- The same letter, Esc, a click on the word or beside the window closes it, and
  another one of the four switches over. In the classic view the window takes
  the whole screen under the first line.
- `1`, `7` and `0` choose today, the last seven days and all; today comes first.
- Each run has its task, its [name](runs.md#the-name-of-a-run), its agent, how
  long it took and, in your local time, when it landed or ended. The line below
  sums it up: of one that landed what is known of the commit, the lines added and
  removed and who reviewed it (`reviewed by NAME`); the reason for one that failed
  or was lost, and whether a later run of the task landed. Where no record says
  any of it, there is one dimmed word, `unrecorded`.
- When no run of the list has a name, there is no column for it. A run that
  landed then has a single line, with its commit, lines and reviewer in that
  place, unless the screen is narrow or a task has no number.
- The details of a run have who reviewed it and, for a landing that was reported
  later, when that was.
- The heading says how many there are, by which agents, and the most frequent
  reasons.
- The arrows, Page Up, Page Down, Home, End, the wheel and the scroll bar go
  through the list. Enter or a click opens the details of a run, and Esc goes
  back to the list.
- `f` opens feedback on the selected run, to strike, restore or review it.
- `l` with `0` lists all runs that are left out, and after them those whose
  records name no agent, which you can strike there.
- When there is no count, or the ledger can't be read, the window says why.

### Settings

F4, then F9 or a click on `settings`, opens your [settings](settings.md) as
windows: first the sections of the file with what is wrong in it, then the
settings of one section with their values and where each comes from, then one
setting with what it means. Choose a value or type one; an empty line, or
`as usual`, takes the setting out of the file again. It is written at once, as
`aeon config set` does it, and a value that can't be says why. Enter on what holds
already changes nothing. Folders are typed whole, or with `~/`. Esc goes back a
window.

The colours, the delay, the panels that show and the minutes of the providers
change at once. All else, above all the folder of the ledger, holds for what
starts from then on: a screen that is open stays with the ledger that it shows.
It needs 80 columns and 22 rows, also in the classic view.

### Keys and menus

A provider with rows of its own carries a mark before its name: ▾ open, ▸
folded (`[-]` and `[+]` where the terminal may lack those signs). Folded, it keeps
its totals and says what it hides, as in `1 app, 2 models, 6 jobs`. It stays
folded while Aeon runs, whatever starts or ends, and all are open at the next
start.

The last row is a bar of the keys that do something at the moment. A narrow
screen shortens the words, then leaves out whole keys, never Help and Quit;
below 8 rows there is no bar, but every key works.

F3 and F4 each open a second line over it, in grey; one is open at a time, and
the same key or Esc closes it. Left and Right move the highlight, Enter runs it,
the item's key or a click run theirs at once. Up and Down still choose rows. An
item that can't be used is dimmed, and choosing it says why.

- F3, Actions (off for now, and dimmed): what can be done to the selected row, then the task and agent
  that is. F6 Freeze, F7 Halt, F8 Strike, F9 Priority, F10 Slow. While no second
  line is open, F6 to F8 open this one on their item, F9 pauses or resumes, and F10 quits.
- F4, View: how the table is shown. F6 switches Sort by CPU on and off (off is
  the usual order: running providers first, by name, and what started first on
  top), F7 collapses every provider, F8 expands every level. The line stays open
  after a choice. F9 opens the [settings](#settings).

F1 lists all keys:

| Key | Does |
| --- | --- |
| F1, ?, h | the list of keys; again, Enter or Esc closes it |
| F2, / | shows only providers with the typed text in their name, ignoring case; Enter keeps the filter, Esc clears it |
| F3 | opens and closes the Actions line |
| F4 | opens and closes the View line |
| F5 | Reload: reads the account figures of all providers now |
| <, > (or , and .) | the account figures of the selected row's provider: read a minute more or less often, 1 to 90 minutes |
| -, + | the figures of the screen: read 100 ms more or less often, 100 to 10000 ms |
| F6 | Actions: freezes the task, or lets a frozen one go on. View: sorts by CPU, or in the usual order |
| F7 | Actions: halts the task after a `y`. View: collapses every provider |
| F8 | Actions: strikes, restores or reviews the run. View: expands every level |
| F9 | Pause or resume one run. On a provider or with no selection, ask about all runs. In Actions, choose priority. View: opens the settings |
| s | sorts by CPU, or by memory |
| p | collapses every provider, or expands all |
| f | opens feedback on the selected run or an agent's finished runs. Click the row to do the same; the wheel moves the selection, and Shift with the mouse selects text |
| n, i, t, l | list the runs that [landed, failed, were lost or are left out](#the-runs-behind-a-count); there 1, 7 and 0 choose the days, and `f` restores, strikes or reviews one |
| d | the ledger as a page: its hosts and agents with who signed for them, every key with its whole fingerprint, and the newest records. Up, Down and Page Up, Page Down scroll, `d` or Esc goes back |
| x | stops the selected orphan, leftover or stalled run: shows how many processes would end, and ends them only on `y` |
| Enter | opens or closes the details of the selection |
| Space | collapses or expands the provider of the selected row; on the line of lost and leftover runs, those |
| Left, Right | on a provider, collapse and expand it; on another row, Left goes to the row it belongs to |
| Esc | back from a second line, the details or the list of keys |
| F10, q, Ctrl-C | quits (F10 and Ctrl-C also while typing a filter) |
| F10 with the Actions line open | slows the task down, or gives a slow one its full speed back |
| Up/Down, k/j, Page Up/Down, Home/g, End | select |
| J, K | scroll a line down, up |

With no size, a dumb terminal or redirected output, the command prints one
plain snapshot and exits.
