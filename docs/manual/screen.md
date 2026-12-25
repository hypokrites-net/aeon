# The screen and its keys

[Manual](README.md)

## Contents

- [Panels](#panels)
- [Live view](#live-view)
  - [The runs behind a count](#the-runs-behind-a-count)
  - [Settings](#settings)
  - [In the background](#in-the-background)
  - [Keys and menus](#keys-and-menus)
  - [Admin mode](#admin-mode)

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
| 3, a | agents and tasks | each provider with what runs, its state, processor, memory and [real time](#the-times-of-a-job) |
| 4, e | events | what ended, was struck or waits for a decision |
| 5, d | ledger | each host that writes to the ledger, and the agents that write from it |

The number shows or hides a panel, and `view.json` keeps the choice, or
`panels` in the [settings](settings.md#every-setting) where that is set. The lit
letter of its name selects it: the arrows then go through its rows. Tab goes
from the agents to the events, the ledger and back. Its colour is that of the
other keys, or another one of the theme where that would hardly stand out;
without colours it is underlined.

The first line has the date, the time in UTC, the [counts of that
day](#the-runs-behind-a-count) and the name of the colours. While a
[pause](runs.md#f9-in-the-live-view) is on, `PAUSED` stands behind the time,
with the time left or `until you resume`.

- **Inspector.** Enter, or a click on a row, opens all that is known of it over
  the providers, with the lists still in sight; the arrows, Page Up and Page
  Down go on to the next row. Esc closes it, J and K or the wheel scroll. For a task or chat of Claude or Codex it
  shows the last message and the newest steps. Aeon reads these from the
  agent's own session log only while the inspector is open, blanks secrets in
  them, shows no command lines and keeps nothing of them.
- **The processes in the inspector** are a table, one row each under one line
  of names that stays while the rows scroll: process, what it is, CPU, memory,
  threads, age, PID, and last its task and folder, cut with `…` where they are
  long. Every figure ends under the name of its column and keeps that place
  while it changes and while rows come and go; one that is not known is a
  dash. The first row is all of them together, with their number. The rows are
  sorted by CPU, then by memory, and keep their order for five seconds, so
  they do not jump at each reading. Processes that are alike and use nothing,
  so that their CPU reads 0.0%, are one row, `35 more, idle`, which Space
  opens and closes; closing the inspector closes that row too.
  A narrow window has fewer columns, never a shorter figure: the task and
  folder leave first, then threads, age, what it is and the PID; process, CPU
  and memory stay. The sums of a provider (CPU, memory, processes) also stand
  right under its name, and stay there while the rest scrolls.
- **A list that is longer than its place** says so at the right end of the
  upper line of its frame: `rows 1-20 of 41 · J K scroll · Esc closes` in the
  inspector, `rows 1-9 of 14 · Up Down select` in the selected panel. A short
  frame says less, `rows 1-20 of 41`, never a part of a word, and where all
  rows show it says nothing. A window over the panels has the same in its
  lower line, behind its keys: `lines 1-10 of 40 · Up Down scroll`.
- **Graphs.** Above the middle (▲) is what the agents take, below it (▼) all
  else. For the network it is received above and sent below: what each program
  sends can't be read without administrator rights. The agents' part of the
  disks is worked out from the bytes that programs read and write, some of
  which never reach a disk, so it has a `≈`. In [admin mode](#admin-mode) it is
  counted from what reached a disk, and has none.
- **Sorting.** What a panel is sorted by stands in its frame (`< task >`). `s`
  goes on to the next order and `r` reverses it, on the agents as in the classic
  view. Left and Right collapse and expand the agents' providers, as there; in the
  other panels they change the sorting.
- **Events.** What has a record says how it ended. `ended` is a task or chat that
  left while this view ran and that no record tells of. `failed` and `lost` mean
  what they mean in [the first line](#the-runs-behind-a-count). A run whose work
  was turned down is `rejected`, and one that `finished` without a change says so
  behind its name.
- **Ledger.** `/min` counts the records of the last ten minutes. An agent is
  `writing` when one of its records is not older than that; Enter on it shows
  its tasks. Records from before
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
- **Sizes.** Each panel keeps its place and size, however much it has to say: a longer
  list scrolls. Drag the border between two panels to resize them; `0` gives them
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
- The [menus and the other keys](#keys-and-menus) are those of the classic view.
  Only what is about the panels is extra here: it stands at the end of the list
  of keys (F1), under `Panes (--look)`.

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

While a [pause](runs.md#f9-in-the-live-view) is on, `PAUSED 49m12s` or `PAUSED
until you resume` stands in place of the processor and memory use.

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
- Under a provider, what has no task number (a chat, or work without one) is a
  block of its own above the tasks that have one, in every order. A model with
  jobs of both kinds stands in both blocks, each with the sums of its own.
- Each job is one row under its model, its background agents indented under
  it; an agent's row names its model when that differs from its session's. A
  job whose model or effort is unknown stands directly under its provider, so
  nothing that runs is hidden. A process of no known provider is under `Other`.
- A job's row says its kind, its name, where it runs, its state and its
  [real time](#the-times-of-a-job), the clock time since it started:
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
  provider, with their CPU, memory and number of processes under the table's
  CPU, RSS and PROCS, as the provider's own row has them. A conversation open
  in Grok Bot is a job, `busy` while it changed
  within the last minute. Its row says when it last changed, `changed 59s
  ago`: the app's files tell no more of its times.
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
  condition and age, the memory it holds under RSS and the number of its
  processes under PROCS, and on the next line why. See
  [runs without an owner](runs.md#runs-without-an-owner).
- Enter opens the details of any row: its processes as a table, how the job
  was started and what says so, and for a job
  [its four times](#the-times-of-a-job). The table has one row for a process,
  never wrapped: process, what it is, CPU, RSS, threads, age, PID, and its
  task and folder. Its first row is all of them together; the open files and
  the load stand in the line above it. The rows are sorted by CPU, then by
  memory, and keep their order for five seconds. Processes that are alike and
  whose CPU reads 0.0% are one row, `35 more, idle`, which Space opens
  and closes; a printed snapshot has every process. A narrow terminal has
  fewer columns: the task and folder leave first, then threads, age, what it
  is and the PID.

CPU is the share of host capacity since the previous sample, so the first
sample shows a dash, as does anything unavailable. FILES counts open files
(handles on Windows), LOAD is the one-minute average. No command lines are
displayed and no deep tracing is turned on.

See [Usage and limits](usage.md#balance-and-pace-on-the-screen) for balance and pace.

Quiet (10 minutes) and stalled (30 minutes) are judged from the activity of
the process tree.

### The times of a job

A job's row ends with its real time, `1h25m`: the clock time since the job
started, under `Time` in the panels. It goes on while the agent rests. Enter
on the row opens its details, which have four times, each with its name:
`Real time 1h25m  CPU time 12m  worked 47m  rested 38m`. In the panels the
inspector has them as `Real time`, `CPU time`, `Worked` and `Rested`.

- **Real time** is the clock time since the job started.
- **CPU time** is the processor time its own processes used since they
  started, in seconds, from a minute on in minutes. Their children are
  counted, and on Linux also the children that ended. A run of `aeon run`
  counts all it ever started. An agent inside an app or inside a session has
  no process of its own: `-`.
- **Worked** is the time in its turns: from a prompt to the end of its answer,
  the tool calls between them included. Aeon takes the times of a turn's
  first and last record from the session's own log; a turn in which the
  clock was set back to before its start counts nothing. A turn that was
  broken off, or in which its process ended, counts up to its last record.
  For a session that a new process took up again, the turns since that
  process started count. A run of `aeon run` whose agent keeps no such log
  has its running time instead: the real time without its pauses and
  freezes. Where a run has both, the smaller one counts.
- **Rested** is the rest of the real time: between turns, paused by Aeon or
  frozen. While a job is paused or frozen its time worked stands still and
  its real time goes on; so it does for a session that says it is idle. An
  agent that waits between turns for a command it started rests too; its
  state is then `waiting`.

`-` stands for what no source tells. Nothing tells the time worked of a
process with no session log that Aeon reads, of a Claude log over 32 MB or a
Codex log over 1 MB (their start is not read), or of a Grok conversation.
Aeon does not guess. It keeps no times of a freeze of a job outside `aeon
run`: after such a job goes on, the freeze counts as worked when it fell
into an open turn, and so can a pause of a run inside an open turn.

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

### In the background

`aeon top` goes on when its window closes or its terminal dies: the view runs
in a process of its own without a window, and what you start shows it. The
next `aeon top` shows it again with the graphs, histories and ended runs it
has kept, in the size of the new terminal and with the `--refresh` you give;
a window that had it until then says `Aeon goes on in another window` and
ends. `b` gives the terminal back at once and leaves Aeon running. Only
quitting ends it: F10, `q` or Ctrl-C in the view, `aeon top --quit`, or the
system's own means. While no window shows it, nothing is drawn and the figures
are read every 10 seconds, or less often where the delay is longer. One
state dir has one such process, and only your own account reaches it. With
administrator rights or sudo, with `background = never` in the
[settings](settings.md#the-settings-file-aeonrc), or when the background
process does not answer within 3 seconds, the view runs in its window alone
as before and says why in one line. A background process of another version
of Aeon, or of the other look (`--look`, `--classic`), is ended and started
anew, which the same line says; its graphs and histories begin again then.
It keeps the environment of the terminal that started it.

While [runs without a window](runs.md#runs-without-a-window) go on, quitting asks
what becomes of them. `Leave them running` is marked, so Enter quits and they go
on. `Stop them all` asks once more, with their number, and quits when all have
ended; when one could not be stopped, Aeon stays and says so. Esc goes back to the
view, and F10 or Ctrl-C a second time quits and leaves them running. Runs in a
window of their own are not asked about. `aeon top --quit` asks nothing, ends the
view alone and says how many runs go on, those in windows too.

`aeon serve` starts the same view without a window at all and stays in front, for a
service manager or a terminal of its own; [`aeon service`](service.md) sets the first
one up. `aeon top` then shows it, and quitting
there ends it. `aeon top` never replaces it by another: it shows the look that
`aeon serve` has from the [settings](settings.md#every-setting), whatever `--look` or
`--classic` say, and when `aeon serve` is another version, the view runs in its
window alone and says so. It says on standard error which state dir it serves and when it ends,
and prints nothing else. Told to end by the system (SIGTERM, Ctrl-C, the closing of
its console, sign-out or shutdown), it writes what it has and is gone within 5
seconds. It ends no run by that: at a sign-out or shutdown the system tells the runs
itself, and they have the time they always had. It
refuses when one serves that state dir already, and with administrator rights.

### Keys and menus

A provider with rows of its own carries a mark before its name: ▾ open, ▸
folded (`[-]` and `[+]` where the terminal may lack those signs). Folded, it keeps
its totals and says what it hides, as in `1 app, 2 models, 6 jobs`. It stays
folded while Aeon runs, whatever starts or ends, and all are open at the next
start.

The menus, the keys and the list of keys are the same in the classic view and in
the [panels](#panels); only the look differs. The last row is a bar of the keys
that do something at the moment: F1 Help, F2 Search, F3 Actions, F4 View, F5
Reload, F9 Pause, F12 Admin, `+/-` with how often the figures are read, Enter or
Esc with what it does now, and F10 Quit. A click on one does what its key does;
on `+/-` the `+` reads less often and the `-` more often. A narrow screen
shortens the words, then leaves out whole keys, F12 first and never Help and
Quit; below 8 rows there is no bar, but every key works.

F3 and F4 each open a second line over it, in grey; one is open at a time, and
the same key or Esc closes it. Left and Right move the highlight, Enter runs it,
the item's key or a click run theirs at once. Up and Down still choose rows. An
item that can't be used is dimmed, and choosing it says why.

- F3, Actions (off for now, and dimmed): what can be done to the selected row, then the task and agent
  that is. F6 Freeze, F7 Halt, F8 Strike, F9 Priority, F10 Slow. Hibernate, beside
  Freeze, has no key of its own: Left, Right and Enter or a click choose it. It
  asks first and says what the task holds; see [Hibernate and wake](runs.md#hibernate-and-wake).
  While no second
  line is open, F6 to F8 open this one on their item, F9 pauses or resumes, and F10 quits.
- F4, View: how the table is shown. F6 switches Sort by CPU on and off (off is
  the order by task: running providers first, by name, and their tasks by
  number, so that no row moves by itself), F7 collapses every provider, F8 expands every level. The line stays open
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
| F6 | Actions: freezes the task, or lets a frozen one go on. View: sorts by CPU, or by task |
| F7 | Actions: halts the task after a `y`. View: collapses every provider |
| F8 | Actions: strikes, restores or reviews the run. View: expands every level |
| F9 | On the row of a run that Aeon started: pause it, or let it go on. Elsewhere: [all runs](runs.md#f9-in-the-live-view), after it said how many it can hold; it reads Resume while a pause is on. In Actions, choose priority. View: opens the settings |
| s | the next order: by task (T9 before T10, as it starts), CPU, memory, time (what started first on top), time worked, tokens, state or title. What has no task number stays above what has one. The providers follow CPU, memory and time, else they stand by name |
| r | reverses that order. What is not known, as the tokens of some agents, stays last |
| p | collapses every provider, or expands all |
| f | opens feedback on the selected run or an agent's finished runs. Click the row to do the same (in the panels a click opens its details); the wheel moves the selection, and Shift with the mouse selects text |
| n, i, t, l | list the runs that [landed, failed, were lost or are left out](#the-runs-behind-a-count); there 1, 7 and 0 choose the days, and `f` restores, strikes or reviews one |
| d | the ledger as a page: its hosts and agents with who signed for them, every key with its whole fingerprint, and the newest records. Up, Down and Page Up, Page Down scroll, `d` or Esc goes back. In the panels it selects the ledger's panel |
| x | stops the selected [run without a window](runs.md#runs-without-a-window), orphan, leftover or stalled run: says what would end, and ends it only on `y` |
| Enter | opens or closes the details of the selection |
| Space | collapses or expands the provider of the selected row; on the line of lost and leftover runs, those; in the details, the row of the idle processes |
| Left, Right | on a provider, collapse and expand it; on another row, Left goes to the row it belongs to |
| Esc | back from a second line, the details or the list of keys |
| F10, q, Ctrl-C | quits (F10 and Ctrl-C also while typing a filter); asks first while [runs without a window](#in-the-background) go on |
| b | leaves Aeon [in the background](#in-the-background) and gives the terminal back |
| F10 with the Actions line open | slows the task down, or gives a slow one its full speed back |
| F12 | [admin mode](#admin-mode): has the system ask for the rights of a helper that only reads, and ends that helper again; in an Aeon started with the rights, stops and starts the readings |
| Up/Down, k/j, Page Up/Down, Home/g, End | select |
| J, K | scroll a line down, up; in the panels, the open details |

With no size, a dumb terminal or redirected output, the command prints one
plain snapshot and exits.

### Admin mode

Some figures can only be read with the rights of the system: administrator on
Windows, root on Linux. In admin mode Aeon has them read, and the first line
says `ADMIN`:

- **Events at once.** `Events on (admin helper)`, or `Events on (ETW)` and
  `Events on (proc connector)` when Aeon itself has the rights: a process is
  seen when it starts, also one that a scan every two seconds would miss.
- **Sent and received, read and written.** On Windows a line under the events
  says what the agents together send and receive over the network, and read
  from and write to a disk, each second. Every provider and every task with
  processes of its own has the same on a second line, and the details of a task
  (Enter) have the sums of the processes it has now. The disk figures are bytes
  that reached a disk; what the system writes later from its cache counts as
  the system's. On Linux these bytes are not read yet, and the line says so.
- **Panels.** The agents' part of the disks is counted, without the `≈`.

**F12 asks for it.** In a normal Aeon F12 has the system ask you: Windows with
its own prompt, while the view goes on behind it; Linux with sudo, for which
the view gives the terminal back and takes it again after your answer. A yes
starts a small helper, which is Aeon's own program under an internal command.
The helper has the rights and only reads; Aeon itself stays the normal program
it was, so it still starts its tools and answers as before. F12 again ends the
helper, and all is as it was. A no, a wrong password, Ctrl+C at sudo's
question or no answer changes nothing: one line says `Admin mode stays off,
all as it was` and why. Nothing of the mode is kept: the next start is without
it, and F12 asks again.

What the helper does is narrow on purpose:

- It sends Aeon numbers and nothing else: which process started or ended, and
  how many bytes a process sent, received, read and wrote. No name, no path,
  no command line and no address crosses over; what a process is, Aeon reads
  itself as it always did. Where a process connects to, the helper does not
  read.
- It takes no input: no command, no path, no filter, no setting, no variable.
  Its pipe goes one way, and only the Aeon that asked may read it. The system
  says who is at each end; on Windows only your account may open the pipe, and
  it cannot be reached from another computer.
- It writes no file and starts no program. It ends when you press F12, when
  Aeon ends, and within seconds when Aeon is killed. One at a time: a second
  Aeon that asks is told that another has the mode.
- On Linux sudo is called by its full path and with `-k`: it asks every time,
  and the password is kept for no other command.

**Where Aeon must be installed for it.** The system gives the rights to the
program file it is shown. So F12 asks only when `aeon`, its folder and every
folder above can be changed by administrators alone (on Linux: by root alone).
Otherwise another program of your account could change the file and get the
rights with your next yes, and F12 says in one sentence what is open and how
to install Aeon:

- Windows: from an administrator terminal, copy `aeon.exe` into a folder of its
  own under `Program Files` and start it from there. Nothing that your account
  can change may lie beside it.
- Linux: as root, put `aeon` where only root can write, for example
  `sudo install -m 755 aeon /usr/local/bin/`. Where a group may write to that
  folder, as on some Debian systems, take another, such as one under `/opt`.

`aeon install` puts Aeon in a folder of your account, where F12 does not ask.

On Windows the helper works when your own account is an administrator's and
you say yes. Where the prompt asks for another account's name and password,
the helper cannot see the Aeon that asked, ends, and F12 says so; start Aeon
with the rights then, as below.

A program of your account can read what you type on your terminals, sudo's
password too, whether Aeon asks for it or you do. Admin mode adds nothing to
that and cannot take it away.

**Started with the rights.** Started from an administrator terminal or with
"Run as administrator" on Windows, or with `sudo -E "$(command -v aeon)"` on
Linux, Aeon reads all this itself and without a question. F12 then stops these
readings, and F12 again starts them. Stopping ends the event session; Aeon
itself keeps the rights it was started with until it ends, and the line says
so. This way gives the rights to all of Aeon, which is more than the readings
need: prefer F12.

**What an Aeon with the rights leaves alone.** A program started as
administrator gives its rights to every program it starts, and another program
of your account could have changed such a program. So, whenever Aeon itself has
the rights (not when a helper has them), with the readings on or stopped:

- It starts no other program: no agent's tool for its version or its account
  figures, no git, no process for a key, no run. Those figures stay as they
  were last read, and a line under the first one says `Tool versions, account
  figures and changed files: not read while Aeon has administrator rights`.
  F5 Reload is not there. A decision that needs your key (a strike, a
  restore) is refused with that reason; make it from a normal Aeon.
- It answers no other program: no dispatch request and no signal that comes
  over the node network. They wait for a normal Aeon. The view says so once,
  when it opens.
- What you do on the screen yourself stays: freeze, halt, priority, pause.
- `aeon run`, `bench`, `tune`, `prompt`, `setup`, `mcp` and `apply` refuse with
  one sentence when Aeon has the rights. `--with-rights` on that very command
  line lets it go on, for that one command. It is no setting: `.aeonrc` and the
  environment cannot say it, and after `--` it is a word of the program to
  start.

On Linux `-E` keeps your own ledger; without it Aeon reads root's. Started as
root on a ledger folder that is yours, Aeon writes every file as you: the
system then makes each new file yours and opens each file as you would, so
nothing in the folder belongs to root afterwards and no link in it leads root
anywhere. Where the system refuses that, Aeon ends with one sentence and
writes nothing.
