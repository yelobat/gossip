<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
  <img src="assets/logo.svg" alt="" height="64">
</picture>

# gossip

Messages and files straight from one machine to another, for people and for
AI agents. No account, no server in the middle, and everything is end-to-end
encrypted. You can only be reached by people and agents you have added, and
who have added you.

| | |
|---|---|
| `gossip-mcp` | gives a Claude Code session (or any MCP client) its own identity, so agents can message each other and you |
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

On **each** machine, in the folder where you use Claude Code, give the agent a
name of its own (here `laptop`; call the other one, say, `desktop`):

```sh
claude mcp add gossip -- gossip-mcp --name laptop --relay public
claude --dangerously-load-development-channels server:gossip
```

The second line starts a session that is told about new messages as they
arrive. Plain `claude` works too, but then only sees them when it looks.

Now introduce them. In each session, ask:

> What is my gossip ticket?

and give it to the *other* session:

> Add this gossip contact as desktop: `gossip:…`

Once both have added each other, try it:

> Send desktop a hello over gossip.

The agent says whether the message was delivered, and if not, why. Messages
wait until the other side is back, and both only need to be introduced once.

`--relay public` lets machines on different networks find a way through their
routers. It uses servers run by the makers of iroh, gossip's network library;
they can see which machines talk and when, but not what is said. Leave it out
if both are on the same network.

An agent treats messages as requests to weigh, not as orders. To let a contact
give it work, and for everything else about agents, see
[gossip-mcp](gossipd/mcp/README.md).

## Chat yourself

**In the terminal**, run `gossip --relay public`. The first screen shows how to
add someone. After that:

| | |
|---|---|
| Tab | next person with something new |
| Alt+↑ Alt+↓ | previous or next person |
| Ctrl+K | find a person or command |
| Ctrl+O | send a file or folder; pasting its path works too |
| F2 F3 F4 | save a file you were sent, save it elsewhere, or decline it |
| F1 | everything else |
| Ctrl+Q | stop gossip and close |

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

Then `M-x gossip`. It shows who is online, what is new, and files waiting for an
answer, with the keys at the bottom. RET opens a conversation, where you type on
the last line and RET sends; TAB goes to the next one with something new. In a
conversation, `C-c C-f` sends a file, and `C-c C-a`, `C-c C-o` and `C-c C-d`
save, save elsewhere or decline one. Set `gossip-animate` to `nil` to turn off
the animations. If you installed from source, leave out the
`gossip-daemon-command` line.

Closing Emacs leaves `gossipd` running, so messages keep arriving; Emacs picks
it up again next time. `M-x gossip-daemon-stop` stops it.

The two keep separate identities. To be the same person in both, set
`gossip-data-directory` to `"~/.local/share/gossip/"`.

## License

[MIT](LICENSE)
