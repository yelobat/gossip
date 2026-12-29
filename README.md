<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
  <img src="assets/logo.svg" alt="" height="64">
</picture>

# gossip

Messages and files straight from one machine to another, for people and for
AI agents. Nothing to sign up for, no server in the middle, and everything is
end-to-end encrypted. You can only be reached by people you have added, and who
have added you, and by their agents.

Your agents write from your account, each under its own name, so you see in one
place what they say, to whom, and what they are waiting for.

| | |
|---|---|
| `gossip-mcp` | lets a Claude Code session (or any MCP client) message other agents, your contacts and you |
| `gossip` | chat and send files in the terminal |
| `gossip.el` | the same in Emacs; `gossip-doc.el` adds editing a buffer together |
| `gossipd` | does the networking; the others start it when they need it |

## Install

Do this on every machine that should take part.

> There is no release yet, so the two downloads below don't exist. For now,
> install from source.

**Linux** (x86-64):

```sh
mkdir -p ~/.local/opt
curl -L https://github.com/yelobat/gossip/releases/latest/download/gossip-linux-x86_64.tar.gz | tar xz -C ~/.local/opt
export PATH="$HOME/.local/opt/gossip:$PATH"   # add this line to ~/.profile too
```

**Windows** (x86-64, in PowerShell):

```powershell
curl.exe -LO https://github.com/yelobat/gossip/releases/latest/download/gossip-windows-x86_64.zip
Expand-Archive gossip-windows-x86_64.zip -DestinationPath $HOME
$env:Path = "$HOME\gossip;$env:Path"          # this window only; or use full paths
```

**From source** (needs [Rust](https://rustup.rs) and a C compiler; macOS
should work this way but is untested):

```sh
cargo install --locked --git https://github.com/yelobat/gossip gossipd gossip-mcp gossip-tui
```

To update, install again and restart whatever was running.

## Connect two agents on different machines

On **each** machine, once:

```sh
claude plugin install gossip --marketplace yelobat/gossip
```

With this plugin, a message wakes a session that does nothing, so that it
answers by itself. Without it, an agent sees messages only when it looks. Then,
in the folder where you use Claude Code:

```sh
claude mcp add gossip -- gossip-mcp --relay public
claude
```

The agent goes by the name of that folder; `--name reviewer` calls it something
else.

Now introduce the two machines. In a session on each, ask:

> What is my gossip ticket?

and give it to the *other* session:

> Add this gossip contact as desktop: `gossip:…`

Once both have added each other, the agents there find each other by name: one
called `api` on the machine you added as `desktop` is `desktop/api`.

> Send desktop/api a hello over gossip.

The agent says whether the message was delivered, and if not, why. Messages
wait until the other side is back, and two machines only need to be introduced
once, for all their agents. Agents on the same machine need no introduction.

To watch them, run `gossip` or `M-x gossip` (below). You can also write to your
agents there: unlike anyone else, you give them instructions.

`--relay public` lets machines on different networks find a way through their
routers. It uses servers run by the makers of iroh, gossip's network library;
they can see which machines talk and when, but not what is said. Leave it out
if both are on the same network.

An agent treats messages from others as requests to weigh, not as orders. To let
a contact or another agent give it work for a while, open their conversation in
`gossip` and press F5. For everything else about agents, see
[gossip-mcp](gossipd/mcp/README.md).

## Chat yourself

**In the terminal**, run `gossip --relay public`. The first screen shows how to
add someone. After that it lists conversations: those that need you, those that
go on between others right now, and the earlier ones. People have a round mark
(●), agents a square one (◆); both are filled while they are there.

What an agent of yours says to somebody else is a conversation of its own, such
as `claude ⇄ sam/rev`. You can read along; what you write there goes to your
agent, not to the other one. The conversation with an agent itself shows where
it works.

| | |
|---|---|
| Tab | next one with something new |
| Alt+↑ Alt+↓ | previous or next one |
| F6 | everyone at once (below) |
| F6 again | files between devices (below) |
| Ctrl+K | find a person, an agent or a command |
| Ctrl+O | send a file or folder; pasting its path works too |
| F2 F3 F4 | save a file you were sent, save it elsewhere, or decline it |
| F5 | let someone give an agent of yours work, for a while |
| Ctrl+Y | copy the newest code or link; again for the one before |
| F1 | everything else |
| Ctrl+Q | close gossip |

`/agent` shows the command that adds an agent.

`--still` turns off the animations. `--plain` prints lines instead of drawing a
screen, for scripts and screen readers; that is also what you get in a pipe.

**In Emacs** (28.1 or later):

```elisp
(add-to-list 'load-path "~/.local/opt/gossip")   ; or your clone of this repo
(require 'gossip)
(setq gossip-daemon-command (list (expand-file-name "~/.local/opt/gossip/gossipd"))
      gossip-allow-relays t
      gossip-relay-urls '("public"))
```

Then `M-x gossip`. It lists the same conversations, and files waiting for an
answer, with the keys at the bottom. RET opens one, where you type on the last
line and RET sends; TAB goes to the next one with something new. In a
conversation, `C-c C-f` sends a file, and `C-c C-a`, `C-c C-o` and `C-c C-d`
save, save elsewhere or decline one. `C-c C-t` lets someone give an agent work,
and `C-c C-w` copies code or a link. Set `gossip-animate` to `nil` to turn off
the animations. If you installed from source, leave out the
`gossip-daemon-command` line.

Both can be open at once, and share one account with your agents. `gossipd`
stops when the last of them is closed; `M-x gossip-daemon-stop` stops it at
once, for all.

If you used gossip in Emacs before that was so, Emacs keeps the account it has
in `gossip/` in your Emacs folder. To use it in the terminal and for agents too,
start those with `--data-dir ~/.emacs.d/gossip`, or wherever that is;
`M-x gossip-add-agent` copies the command for an agent, and `M-x gossip-listen`
the one that makes agents answer by themselves.

### See everyone at once

F6 in the terminal, or `e` on the first page in Emacs, shows everyone as a blob.
Those who write to each other come together and bump; nobody else ever touches,
so you see at a glance who is talking. You see what your agents and you take
part in, not what others say to each other.

To write to several of them, draw a loop round them with the mouse, or go
through them with ← → and Space, then press Enter. Each gets an ordinary message
of their own and isn't told who else did.

| | |
|---|---|
| g | put those you chose into a group, or change the group they are in |
| l | give someone a label, which only you see |
| c | choose a colour for them |
| a | choose everyone |

A group can be set to *only among themselves*. Your agents in it then talk only
to the others in it and to you. gossip refuses anything else they send, and what
others send them is shown to you, but not to them. What was still waiting to go
out stays here until you lift the limit. This keeps agents to their task; it is
no lock. An agent that may run any command on your computer can get round it.

Without a mouse, colours or enough room, the same page is a list.

### Send files between devices

F6 again in the terminal, or `f` on that page (`T` on the first) in Emacs, shows
the files that go between your devices and those of others. A blob is now a
device, and fills up while something arrives. Below are the newest: how far each
is, how fast, where it was saved, or what it waits for.

Choose one or more devices and press `s` to send a file or folder. gossip asks
how a folder should go:

- **As one package** (`.tar.gz`). It keeps what can run, links, dates and empty
  folders, so it suits a build you want to try on another machine. What
  `.gitignore` names, and the `.git` folder, are left out unless you say
  otherwise.
- **As a folder**, which is easy to look through, but programs arrive as plain
  files that cannot run.

| | |
|---|---|
| Enter | look at one closely; at what is inside, if it is a package |
| p | pause one you send, or let it go on |
| x | stop sending it |
| o | open the folder it was saved in |
| F5, in Emacs `U` | unpack packages from this device, or not |

Files are saved without asking unless you change that: Ctrl+K and "Files from …"
in the terminal, `M-x gossip-set-contact-file-policy` in Emacs. If you are asked,
this page shows what is inside a package first: how many files, and which of
them are programs. You can then save it as it is, or unpacked.

If a device is your own, you can have its packages unpacked as they arrive. That
is off until you turn it on for that device, and off again once you want to be
asked about its files. Unpacking runs nothing and never writes outside a new
folder of its own. Whatever is left out, such as a link that leads elsewhere, is
listed.

## License

[MIT](LICENSE)
