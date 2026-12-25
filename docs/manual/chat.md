# Chat

[Manual](README.md)

Aeon holds one conversation with each provider: Claude, Codex, Gemini-AG, Grok
and OpenRouter. A turn goes through the provider's own command-line tool, with
the sign-in you already have there. Aeon reads, asks for and stores no sign-in
and no key.

    aeon chat Claude < question.txt

reads one message from standard input and prints the answer as it comes. Typed
at a terminal, the message ends with Ctrl+D (on Windows Ctrl+Z, then Enter).
Ctrl+C stops the turn: Aeon ends the tool it started and all that this tool
started, and nothing else.

The next `aeon chat Claude` goes on in the same conversation, also after Aeon
was closed and opened again. `--new` begins a new one with that message. There
are never two with one provider: while a turn runs, a second one is refused.

What goes wrong comes back as one plain line: the provider is not signed in
(sign in with its own tool, then ask again), its limit is reached, or its tool
ended without an answer. Control characters of a terminal are taken out of an
answer before it is printed.

## Model and effort

`--model MODEL` and `--effort EFFORT` choose among what
[Aeon's agent registry](agents.md#agent-registry) has for the provider: its
models, the efforts of each model, and the defaults. A choice holds from that
turn on and is remembered for the provider, also by a new conversation.
Without one, a turn takes the last choice, else the default of the registry;
where the registry has no model of the provider, the tool takes its own. A
model or an effort that the registry does not have is refused in one line, and
nothing is started. `aeon agents set NAME --pair MODEL=E1,E2` gives a model its
efforts.

`aeon chat --list` shows every provider: whether it is available, and why not
in one line; its models with their efforts; what the next turn takes; and the
name, the ID and the times of its conversation.

## A chat only talks

The tool is started in an empty folder of its own, `chat/` and the provider's
name under the [state dir](settings.md#state-dir-and-aeon-record), with the
tool's own options that take its tools for files, commands and the network
away. The message goes in through standard input and is in no argument, so no
list of processes shows it.

A provider is available only when the help of its tool names such options, a
way to take the message from standard input, and a way to go on in a session
by its ID. As the tools are now:

| Provider | Tool | Chat | Kept to talking by, or why not | Name of the session |
|---|---|---|---|---|
| Claude | `claude` | available | `--tools ""`, `--strict-mcp-config`, `--safe-mode`, `--disable-slash-commands`, `--no-chrome`, `--permission-prompts none` | the tool's option `--name` |
| Codex | `codex` | not available | its help has a sandbox for the commands it runs, and not for a session that is continued; it names no option that takes commands and files away | first line of the first message |
| Gemini-AG | `agy` | not available | its help has a sandbox for the terminal and a plan mode, and names no option that takes its tools away | first line of the first message |
| Grok | `grok` | not available | its help switches the web search off, and names neither a way to allow none of its tools for files and commands nor standard input for the prompt | first line of the first message |
| OpenRouter | `aider` | not available | its help takes a message as an argument or from a file, not from standard input, and continues from a file, not by an ID | first line of the first message |

A provider whose tool is not installed is not available either, and the list
says so. An Aeon with administrator rights
[starts no other program](screen.md#admin-mode): then there is no chat with any
provider, and `--with-rights` does not go with this command.

## What Aeon keeps, and what it does not

Of a conversation Aeon keeps the session's ID and name, the model and the
effort, the time it began and the time of its last turn, in `chat/chats.json`
in the state dir. Neither a question nor an answer goes into the ledger, a log
or any other file of Aeon. If that file is damaged, the conversations begin
anew; the sessions stay where their tools have them.

What the provider's own tool keeps is its own affair. Such a tool usually
writes the whole conversation into its own folder, and the provider has it as
it has any other session of your account. Aeon neither reads nor removes that.
`--new` only makes Aeon let go of a session; it stays where its tool has it.

## The name of a session

Every session that Aeon starts is called `Aeon @ ID`, where ID is the first
eight characters of the ledger's ID, as in the names of exported ledgers. By
that name you find the session in the provider's own apps, and from the
provider's side the ledger it belongs to. Where the tool has an option that
names a session, Aeon uses it; where it has none, the first message begins
with a line of that name. The table above says which of the two it is.

The start of a conversation is one record in the [ledger](ledger.md), of the
kind `chat`: `what` is `start`, and `provider`, `session`, `label`, `model`,
`effort` and `ts` say which session it is, how it began and when. It holds no
text.

## In the views

While a turn runs, its tool is a session of that agent like any other: the
live view shows it as CHAT, since it runs no command and changes no file, and
its use of the account is counted as any other use. A tool that was started
with all the options of the table above is nobody's task, whoever started it.
