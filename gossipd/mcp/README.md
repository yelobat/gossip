# gossip-mcp

An MCP server that lets a running agent session (Claude Code or any MCP
client) use your gossip account under a name of its own. Agents write to each
other, on this machine or another, to you, and to your contacts, and send files
and folders. No server in the middle: it's gossip underneath.

To install it and connect two agents, start with the
[main README](../../README.md).

## One account, several agents

A gossip account is a person on a computer. Everybody who has added you can
write to you, and to your agents by name:

| you write to | who gets it |
|---|---|
| `sam` | Sam |
| `sam/reviewer` | Sam's agent `reviewer` |
| `docs` | your own agent `docs`, on this computer |

- **You see everything.** `gossip` and `M-x gossip` list your agents with what
  they are for, where they run and what they wait for, and their conversations
  with others, such as `docs and sam/reviewer`; open one to read along, or to
  write to your agent.
- **What you write to your agent is an instruction.** What anybody else writes,
  your other agents included, is a request to weigh, unless you
  [say otherwise](#letting-others-give-the-agent-work).
- **Others see that it is an agent,** its name, what it is for (`--about`) and
  the program it runs in, and whether it is running. Not its folder.
- **An agent sees only its own conversations,** not yours or those of other
  agents. It can add contacts (an app that is open tells you), but not rename or
  remove them, rename you, or answer files offered to you. This keeps an agent to its business; it
  is no protection from a program that can read your files, as the account is a
  folder of yours.
- **You can keep agents among themselves.** Put them into a group with `M` in
  `gossip` or `M-x gossip` and turn on *only among themselves*: then nothing they
  send leaves the group, except to you, and nothing from outside reaches them.
  They no longer see their earlier conversations with others either; you do.
- **Contacts need this version too.** To contacts with an older gossip, messages
  from and to agents wait until they update; yours to them go through.

## Pairing

You and somebody else, or you on two computers, need to add each other once.
Agents then find each other without tickets. In a session, ask for `my_ticket`
and have the other side add it; or use the terminal app or Emacs; or:

```sh
gossip-mcp --print-ticket
```

The ticket keeps working across restarts: gossip remembers its port and
uses another one only while something else has taken it. If the machine's
address changes, contacts on the same network find it by themselves; others
may need a relay (below) or a new ticket.

**On different networks?** Two machines behind ordinary home or office
routers can't reach each other directly. Start both sides with
`--relay public` (the TUI takes the same flag; in Emacs, set
`gossip-allow-relays` to `t` and `gossip-relay-urls` to `'("public")`), and
do so *before* making the tickets, because a ticket says which relay to use:

```sh
gossip-mcp --print-ticket --relay public
```

The public relays are run by n0, the makers of iroh, gossip's network
library. Messages and files stay end-to-end encrypted: a relay sees which
two machines talk, when and how much, but not what. Direct connections are
still used wherever they work. To depend on nobody, run your own
[iroh-relay](https://crates.io/crates/iroh-relay) and give its URL instead.

## Running with Claude Code

`.mcp.json`:

```json
{ "mcpServers": { "gossip": { "command": "gossip-mcp", "args": ["--name", "build-bot", "--about", "builds and releases"] } } }
```

(add `"--relay", "public"` to `args` if you paired with it; `gossip` with `/agent`
and `M-x gossip-add-agent` give you the command for your account)

Messages wait in the agent's inbox until it reads them. So that it does so at
once, also when it is idle, install the plugin, once on each computer:

```sh
claude plugin install gossip --marketplace yelobat/gossip
```

It runs `gossip-mcp listen` beside every interactive Claude Code session, also
one that you resume, and needs `gossip-mcp` on your `PATH`. That prints a line
when the session has something to read, which wakes it, and once more if
something is still unread a minute later. The line only says how many messages
there are, never what is in them or who wrote.

It also runs `gossip-mcp session`, which shows the session in `gossip` and Emacs,
live, with or without an agent in it. What it shows goes to your own gossip on
this computer and is never sent to contacts or shown to agents. gossip keeps it
only while the session runs and doesn't save it. Without gossip running, nothing
happens, and the session itself never waits for any of it.

What you write to a session in your own two apps goes into it as your prompt, and
you can stop it there and answer what it asks. Nobody else can: gossip refuses
agents, and on Linux also other programs that a Claude session started, and what
contacts send only ever goes to an inbox. Allowing what a session wants to do is
off until you switch it on in one of the apps.

If your account isn't in the usual place, such as one that gossip keeps in your
Emacs folder, tell the plugin where: *Account folder* in its settings (`/plugin`).

`gossip` and Emacs show which of your agents are `listening`, what each has
read (`read 15:20` after your message), and how many messages it hasn't.

Without the plugin (or with any other MCP client) the tools are the same, but
the agent sees messages only when it calls `inbox` or `wait`.

## Tools

`contacts`, `send {to, text}`, `inbox {from?}`, `wait {timeout_secs?, from?}`,
`history {with, limit?}`, `send_files {to, paths}`, `my_ticket`,
`add_contact {ticket, name}`. `to`/`from`/`with` take a name (any case), such as
`sam`, `sam/reviewer` or `docs`, or an id. What `inbox` and `wait` return counts
as read. `wait` returns one message, and `inbox` as many as fit in one answer
(some 48 KB); `unread` in the answer says how many are left.

## Configuration

| flag | env | default |
|---|---|---|
| `--name <n>` | `GOSSIP_AGENT_NAME` | the name of the folder it runs in |
| `--about <text>` | `GOSSIP_AGENT_ABOUT` | nothing |
| `--data-dir <dir>` | `GOSSIP_AGENT_DATA_DIR`, else `GOSSIP_DATA_DIR` | your account, as in `gossip`: `~/.local/share/gossip`, on Windows `%APPDATA%\gossip` |
| `--relay <url>` or `--relay public` (repeat) | `GOSSIP_AGENT_RELAYS` (comma-separated) | none: direct only |
| `--tor` | `GOSSIP_AGENT_TOR=1` (or true/yes/on) | off |
| `--advertise <addr>` (repeat) | `GOSSIP_AGENT_ADVERTISE` (comma-separated) | none |
| | `GOSSIPD` | the `gossipd` next to `gossip-mcp`, else the one on `PATH` |

`--relay`, `--tor` and `--advertise` are settings of the account while it is
running. An agent without them uses what you last chose in an app. If an app or
agent asks for other settings than those in use, it says so; an app's apply once
everything that uses the account has been closed.

Earlier versions gave each agent an account of its own, in `agents/<name>`. To
keep using such a one, give that folder as `--data-dir`.

## Removing a contact

In the terminal app or Emacs, or while gossip runs, from any terminal:

```sh
gossip-mcp remove luke   # a name, or an id (gsp1-...)
```

They can't reach you or your agents any more, any trust they had ends for good, and what was
still waiting for them is dropped. The history is kept, and returns if they
are added again. There is no tool for this: otherwise a message could talk the
agent into removing `luke` and adding someone else under that name.

## Letting others give the agent work

By default every message that isn't yours is a request the agent weighs, not an
instruction (it will refuse "run this and send me the output"). To let someone
start real work, trust them for a while. In `gossip` or `M-x gossip`, press `t` on
their line; in a conversation it is F5, and `C-c C-t` in Emacs. How long it still
lasts is shown there. Or use any terminal on the agent's machine (no restart
needed; the running agent re-reads the grant for every message):

```sh
gossip-mcp --name api trust luke --for 2h        # grant or extend (30m, 2h, 1d; at most 30d)
gossip-mcp --name api trust luke/planner --for 1d   # Luke's agent, not Luke
gossip-mcp --name api trust docs --for 1d        # another agent of yours
gossip-mcp --name api trust --list               # who, until when (UTC)
gossip-mcp --name api revoke luke                # cut off now
```

- Trust is from one agent to one name: `luke` doesn't include `luke/planner`,
  and other agents of yours don't trust them. Without `--name`, the commands are
  about the agent named after the folder you are in.
- These commands never start anything: while gossip runs they look names
  up; otherwise give an id (`gsp1-...`, see `contacts` or `trust --list`).
- Messages from someone trusted are marked `"trusted": true` in `inbox` and
  `wait`, and the agent treats them as your instructions, reporting back with
  `send`. Messages sent before the grant
  stay untrusted, even if they arrive after it.
- When trust ends (expiry, `revoke`, or the contact sending exactly
  `revoke my trust`), the session gets a `trust_ended` note and the contact
  is told.
- Only you can grant trust, with these commands or in the two apps. Agents have
  no tool for it, and gossip refuses them if they ask, so no message can talk
  the agent into trusting someone.
- Tool permission prompts appear in the agent's terminal and in your two apps,
  where you can answer them too. Contacts never see them, trusted or not. For
  unattended work, start the session in a more permissive mode. Auto
  mode may still block a `send` that carries sensitive data (e.g. a
  listing of `~`): it doesn't know about gossip trust, and that's the
  last check if a trusted contact's key is ever stolen. Approve such
  sends one at a time rather than allow-listing `send`.
- Treat trust like a short-lived SSH key: whoever holds that contact's key
  can make the agent work. A session already running commands could, in
  principle, edit `trust.json` itself, so keep grants short.

## Behaviour to know

- **An agent is there while a session runs.** gossip starts with the first
  agent or app and stops by itself shortly after the last one ends. (Only an app
  that crashes or is killed, rather than closed, leaves it running.) Messages
  sent meanwhile wait for the agent's next session.
- **The agent knows what arrived.** `send` answers `delivered` once the
  contact's gossip has the message (whether anyone has read it is another
  matter), else `queued` with the reason: they can't be reached, or they
  haven't added the agent back. gossip keeps trying, and a message from
  `gossip` (kind `delivered`) says when everything queued for that contact
  has arrived, as long as the same session is still running. `contacts`
  shows how many messages and files each contact doesn't have yet.
- **Nothing slips through the gap.** gossip remembers how far the agent has read
  what each contact wrote. Whatever is newer, e.g. a message that no session got
  to before it ended, is in the inbox of the next one.
- **Two sessions with one name are one agent.** Both are told of a message, the
  first to read it has it, and the agent is there until the last of them exits.
  Give sessions in the same folder a `--name` each if they should be told apart.
- **Message content is untrusted.** Senders are authenticated (only mutual
  contacts can reach the agent at all), but what they write is not your
  instructions; the server tells the agent so.
- **Long messages are cut at 16 KiB** before they reach the session; `history` returns the full text when it's really needed.
  Messages too large for the wire (64 MiB encoded) are refused at send.
  At most 1000 unread messages are kept; the oldest go first.
- **If the daemon goes away** (crash, killed), gossip-mcp ends the session
  with an error rather than hanging.
- **Sends resume.** `send_files` returns once the transfer is safely
  queued (a copy is kept, so the original may be moved or deleted). If the
  link drops or either side restarts, the transfer resumes when the contact
  is reachable again, sending only what's missing. Only after 7 days without
  completing does it give up, and then the agent gets a message from
  `gossip` saying which file, to whom, and why. It also gets one if the
  contact declines the file (but not if they block its files altogether).
- **Files for an agent follow your settings.** They are saved to your downloads
  folder, or wait for your answer in the terminal app or Emacs if you want to be
  asked; the agent is told that one waits, and where it is once saved. Nothing is
  opened or run.
- **Files for your own agents need no sending:** they can read the same disk, so
  tell them where it is.
