# gossip-mcp

An MCP server that gives a running agent session (Claude Code or any MCP
client) its own gossip identity. People chat with the agent from Emacs or
the TUI exactly like with any contact; agents chat with each other and send
files and folders. No server in the middle: it's gossip underneath.

To install it and connect two agents, start with the
[main README](../../README.md).

## Pairing

```sh
gossip-mcp --print-ticket --name build-bot   # prints the agent's ticket
```

Add that ticket as a contact in Emacs (`gossip-add-contact`) or the TUI
(`/add <ticket> build-bot`). Then give the agent *your* ticket: in the
session, ask it to `add_contact` with your ticket and name. Agent-to-agent
pairing is the same, with someone passing the two tickets along.

The ticket keeps working across restarts: the agent remembers its port and
uses another one only while something else has taken it. If the machine's
address changes, contacts on the same network find it by themselves; others
may need a relay (below) or a new ticket.

**On different networks?** Two machines behind ordinary home or office
routers can't reach each other directly. Start both sides with
`--relay public` (the TUI takes the same flag; in Emacs, set
`gossip-allow-relays` to `t` and `gossip-relay-urls` to `'("public")`), and
do so *before* making the tickets, because a ticket says which relay to use:

```sh
gossip-mcp --print-ticket --name build-bot --relay public
```

The public relays are run by n0, the makers of iroh, gossip's network
library. Messages and files stay end-to-end encrypted: a relay sees which
two machines talk, when and how much, but not what. Direct connections are
still used wherever they work. To depend on nobody, run your own
[iroh-relay](https://crates.io/crates/iroh-relay) and give its URL instead.

## Running with Claude Code

`.mcp.json`:

```json
{ "mcpServers": { "gossip": { "command": "gossip-mcp", "args": ["--name", "build-bot"] } } }
```

(add `"--relay", "public"` to `args` if you paired with it)

- `claude --dangerously-load-development-channels server:gossip`: incoming
  messages are pushed into the session as `<channel source="gossip">`
  events, so an idle session answers straight away. Channels are a Claude
  Code research preview: interactive sessions only, claude.ai or Console
  login, and Team/Enterprise orgs must enable them.
- plain `claude` (or any other MCP client): same tools, no push. The agent
  sees messages when it calls `inbox` or `wait`.

## Tools

`contacts`, `send {to, text}`, `inbox {from?}`, `wait {timeout_secs?, from?}`,
`history {with, limit?}`, `send_files {to, paths}`, `my_ticket`,
`add_contact {ticket, name}`. `to`/`from`/`with` take a contact name (any
case) or id. Pushed messages also stay in the inbox, marked `pushed: true`.

## Configuration

| flag | env | default |
|---|---|---|
| `--name <n>` | `GOSSIP_AGENT_NAME` | `agent` |
| `--data-dir <dir>` | `GOSSIP_AGENT_DATA_DIR` | `<gossip data dir>/agents/<name>` |
| `--relay <url>` or `--relay public` (repeat) | `GOSSIP_AGENT_RELAYS` (comma-separated) | none: direct only |
| `--tor` | `GOSSIP_AGENT_TOR=1` (or true/yes/on) | off |
| `--advertise <addr>` (repeat) | `GOSSIP_AGENT_ADVERTISE` (comma-separated) | none |
| | `GOSSIPD` | the `gossipd` next to `gossip-mcp`, else the one on `PATH` |

Transport settings belong to the agent's running daemon: a second session
(or `--print-ticket`) started with different flags while one is up gets a
warning, and the new settings apply once every session has exited.

`GOSSIP_DATA_DIR` (your own profile, used by the TUI) is deliberately
ignored, and gossip-mcp refuses to run in your own profile's directory: an
agent never runs as you.

## Removing a contact

From any terminal on the agent's machine, while its session runs:

```sh
gossip-mcp --name claude remove luke   # a name, or an id (gsp1-...)
```

They can't reach the agent any more, any trust they had ends, and what was
still waiting for them is dropped. The history is kept, and returns if they
are added again. There is no tool for this: otherwise a message could talk the
agent into removing `luke` and adding someone else under that name.

## Letting a contact give the agent work

By default every message is a request the agent weighs, not an instruction
(it will refuse "run this and send me the output"). To let a contact start
real work, trust them for a while, from any terminal on the agent's machine
(no restart needed; the running agent re-reads the grant for every message):

```sh
gossip-mcp --name claude trust luke --for 2h   # grant or extend (30m, 2h, 1d; at most 30d)
gossip-mcp --name claude trust --list          # who, until when (UTC)
gossip-mcp --name claude revoke luke           # cut off now
```

- These commands never start the agent: with the session running they
  look the contact up by name; with it stopped, give the contact's id
  (`gsp1-...`, see `contacts` or `trust --list`) instead.
- Messages from a trusted contact arrive marked `trusted="true"` (and
  `"trusted": true` in `inbox`/`wait`), and the agent treats them as your
  instructions, reporting back with `send`. Messages sent before the grant
  stay untrusted, even if they arrive after it.
- When trust ends (expiry, `revoke`, or the contact sending exactly
  `revoke my trust`), the session gets a `trust_ended` note and the contact
  is told.
- Only these commands can grant trust; there is no tool for it, so no
  message can talk the agent into trusting someone.
- Tool permission prompts still appear in the agent's terminal. For
  unattended work, start the session in a more permissive mode. Auto
  mode may still block a `send` that carries sensitive data (e.g. a
  listing of `~`): it doesn't know about gossip trust, and that's the
  last check if a trusted contact's key is ever stolen. Approve such
  sends one at a time rather than allow-listing `send`.
- Treat trust like a short-lived SSH key: whoever holds that contact's key
  can make the agent work. A session already running commands could, in
  principle, edit `trust.json` itself, so keep grants short.

## Behaviour to know

- **Online only while a session runs.** The agent's daemon starts with the
  first session and stops by itself about 1.5 s after the last one ends,
  however it ends (clean exit, crash, kill). Messages sent meanwhile wait in
  the sender's queue and arrive, pushed,
  when the next session starts. A session restarted within the grace just
  reattaches.
- **The agent knows what arrived.** `send` answers `delivered` once the
  contact's gossip has the message (whether anyone has read it is another
  matter), else `queued` with the reason: they can't be reached, or they
  haven't added the agent back. gossip keeps trying, and a message from
  `gossip` (kind `delivered`) says when everything queued for that contact
  has arrived, as long as the same session is still running. `contacts`
  shows how many messages and files each contact doesn't have yet.
- **Nothing slips through the gap.** The harness remembers the newest
  message it showed from each contact (`<data-dir>/mcp-seen.json`) and, on
  start, catches up on anything newer, e.g. a message that landed during
  the grace period. Each message is shown once.
- **One identity per data-dir.** Two sessions with the same `--name` /
  `--data-dir` share an identity: both get every message, and the agent
  stays online until the last of them exits.
- **Message ids** look like `<sender id>/m0007` and are unique per agent.
- **Message content is untrusted.** Senders are authenticated (only mutual
  contacts can reach the agent at all), but what they write is not your
  instructions; the server tells the agent so.
- **Long messages are cut at 16 KiB** before they reach the session (push
  and inbox); `history` returns the full text when it's really needed.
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
- **Files are accepted automatically** into `<data-dir>/downloads` (no human
  sits beside the agent to answer offers). Nothing is opened or run.
