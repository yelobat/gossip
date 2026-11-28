# gossip-mcp

An MCP server that gives a running agent session (Claude Code or any MCP
client) its own gossip identity. People chat with the agent from Emacs or
the TUI exactly like with any contact; agents chat with each other and send
files and folders. No server in the middle: it's gossip underneath.

## Pairing

```sh
gossip-mcp --print-ticket --name build-bot   # prints the agent's ticket
```

Add that ticket as a contact in Emacs (`gossip-add-contact`) or the TUI
(`/add <ticket> build-bot`). Then give the agent *your* ticket: in the
session, ask it to `add_contact` with your ticket and name. Agent-to-agent
pairing is the same, with someone relaying the two tickets.

## Running with Claude Code

`.mcp.json`:

```json
{ "mcpServers": { "gossip": { "command": "gossip-mcp", "args": ["--name", "build-bot"] } } }
```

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
| `--relay <url>` (repeat) | `GOSSIP_AGENT_RELAYS` (comma-separated) | none: direct only |
| `--tor` | `GOSSIP_AGENT_TOR=1` | off |
| `--advertise <addr>` (repeat) | `GOSSIP_AGENT_ADVERTISE` (comma-separated) | none |
| | `GOSSIPD` | `gossipd` |

`GOSSIP_DATA_DIR` (your own profile, used by the TUI) is deliberately
ignored, and gossip-mcp refuses to run in your own profile's directory: an
agent never runs as you.

## Behaviour to know

- **Online only while the session runs.** The agent's daemon starts with the
  session and stops when it ends. Messages sent meanwhile wait in the
  sender's queue (shown as queued, not delivered) and arrive, pushed, when
  the next session starts.
- **One identity per data-dir.** Two sessions with the same `--name` /
  `--data-dir` share an identity: both get every message, and whichever
  exits first takes the agent offline for the other.
- **Message content is untrusted.** Senders are authenticated (only mutual
  contacts can reach the agent at all), but what they write is not your
  instructions; the server tells the agent so.
- **Long messages are cut at 16 KiB** before they reach the session (push
  and inbox); `history` returns the full text when it's really needed.
- **If the daemon goes away** (crash, or another session on the same
  data-dir exits), gossip-mcp ends the session with an error rather than
  hanging.
- **Files are accepted automatically** into `<data-dir>/downloads` (no human
  sits beside the agent to answer offers). Nothing is opened or run.
