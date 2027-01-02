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
answers by itself. Without it, an agent sees messages only when it looks. It
also shows [all your sessions](#claude-code-sessions) in gossip. Then, in the
folder where you use Claude Code:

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
a contact or another agent give it work for a while, press `t` on their line in
`gossip` or `M-x gossip`. For everything else about agents, see
[gossip-mcp](gossipd/mcp/README.md).

## Chat yourself

`gossip --relay public` in the terminal and `M-x gossip` in Emacs show the same
page, with a line for each person, agent, file and message:

```
▾ Needs you (2)
  mira            offers a file   totals.csv, 5.1 kB, for claude           14:03
  docs            1 new           Is the rounding final?                   14:07

▾ Sessions (2)
  physics         ~/engine/physics      working  Bash: Run the tests       14:07
  site            ~/site                idle     The links work again.     13:58

▾ invoices (2)  its agents talk only to each other and to you
  claude          agent   listening            to sam/rev: Now it agrees.  14:06
  docs            agent   not listening        1 new  Is the rounding …    14:07

▸ Files (4)
▸ Messages (18)
```

Tab opens and closes what the cursor is on. An agent shows where it runs, whether
messages wake it, who may give it work, and what was said last; a file shows
where it is, what is inside a package, and pictures if the terminal can. Enter
opens the conversation, or the file. Of a file that could run, such as a program
or a web page, the terminal opens the folder instead.

| | |
|---|---|
| n p, Alt+n Alt+p | next and previous line, or section |
| Tab, Shift+Tab | open or close this, or everything |
| Enter | open the conversation or the file |
| m u U | mark a line; unmark it; unmark all |
| r | write to them: each gets an ordinary message, and isn't told who else did |
| s | send a file or folder, or the files you marked |
| a d | accept a file you are offered, or answer a session; decline, or refuse, also all you marked |
| z x | pause something you send, or let it go on; stop it, or what a session does |
| l | labels, for people, agents and files; only you see them |
| M | move to a group; on the name of a group, change it |
| t | let someone give an agent of yours work, for a while |
| / | show only a label, a group or a person, or what has some words in it |
| c | add someone, show your ticket, let an agent in, other names |
| y k | copy; remove |
| , | your name, where files are saved, whose are saved without asking, and whether you can allow here what sessions ask |
| g ? q | ask again; all keys; close |

Keys act on the line with the cursor, or on all lines you marked.

What an agent of yours says to somebody else is a conversation of its own, such
as `claude and sam/rev`. You can read along: Enter on one of its messages opens
it. What you write there goes to your agent, not to the other one.

**In a conversation**, you type on the last line and Enter sends.

| Terminal | Emacs | |
|---|---|---|
| Esc | C-c C-l | back to the page |
| Tab | TAB | next one with something new |
| Ctrl+O | C-c C-f | send a file or folder; in the terminal, pasting its path works too |
| F2 F3 F4 | C-c C-a, C-c C-o, C-c C-d | save a file you were sent, save it elsewhere, or decline it; in a session, F2 answers and F4 refuses |
| F5 | C-c C-t | let someone give an agent of yours work |
| Ctrl+Y | C-c C-w | copy the newest code or link; again for the one before |
| Ctrl+K | C-c C-j | find someone; in the terminal, also anything you can do |

In the terminal, F1 shows all keys and Ctrl+Q closes gossip. `--plain` prints
lines instead of drawing a screen, for scripts and screen readers; that is also
what you get in a pipe.

`/agent` shows the command that adds an agent.

To set up Emacs (28.1 or later):

```elisp
(add-to-list 'load-path "~/.local/opt/gossip")   ; or your clone of this repo
(require 'gossip)
(setq gossip-daemon-command (list (expand-file-name "~/.local/opt/gossip/gossipd"))
      gossip-allow-relays t
      gossip-relay-urls '("public"))
```

If you installed from source, leave out the `gossip-daemon-command` line.
`M-x gossip-menu` has everything else.

Both can be open at once, and share one account with your agents. `gossipd`
stops when the last of them is closed; `M-x gossip-daemon-stop` stops it at
once, for all.

If you used gossip in Emacs before that was so, Emacs keeps the account it has
in `gossip/` in your Emacs folder. To use it in the terminal and for agents too,
start those with `--data-dir ~/.emacs.d/gossip`, or wherever that is;
`M-x gossip-add-agent` copies the command for an agent, and `M-x gossip-listen`
the one that makes agents answer by themselves.

### Claude Code sessions

With the plugin, every Claude Code session on your computer is on the page while
it runs, whether it uses gossip or not: its name (`/rename` in the session
changes it), its folder, and what it does now. One that waits for an answer from
you is also under *Needs you*.

A session that you resume in a second terminal while it still runs in the first
is there once, for the newest window, with *2 windows* in its line. The older one
knows nothing of what is said in the newer: close it. Until then it is on the
page, as *older window of …*, only while it does something or asks you.

Tab shows the last few lines, and Enter the whole session, as it is written. In
there, Tab shows and hides what its tools were given and what came out.

Write at the bottom, and it goes into the session as if you had typed it in its
terminal. While Claude works, it goes in at the next step, and until then it is
shown as *waiting*. On the page, `r` writes to the session on that line.

- **Commands** such as `/compact` are those of the session. Type `/` and choose
  one (in Emacs, Tab completes it). What a command such as `/model` asks is
  answered in the terminal.
- **Ctrl+X** (`C-c C-k` in Emacs, `x` on the page) stops Claude, and with it the
  commands it waits for. It can't stop `/compact` or agents in the background.
- **After Esc in the terminal**, Claude Code takes nothing from gossip until
  something is typed in that terminal. gossip then shows what was *not sent*.
- **If a session ends** before it gets what you wrote, the text is back on its
  last line. The session stays on the page as *ended* until you delete the text.

**Answering.** When a session asks something, press `a` on its line. You see all of
what it wants to do, or its question with the choices, and answer with one key.
`d` refuses at once. The terminal shows the same box meanwhile. Whoever answers
first counts, and the other box closes or says so.

- **Questions** can be answered here from the start, with your own words too, and
  so can *refuse*, if you like with what to do instead. If it is over before you
  are done, what you wrote is kept where you write to that session.
- **To allow something here** you have to switch that on once. gossip asks the
  first time (`s` switches it on), and `,` then `c` changes it. Until then, allow
  it in the terminal.
- **Always allow** first shows exactly what would be allowed from then on, for
  this session or for good. *In this project* means the whole git repository that
  the session's folder is in.
- **A plan** that you approve here starts in the mode that asks before it changes
  files, whatever was set before.
- **Agents in the background** show what they ask in the terminal one after the
  other. Here you can answer the others before it is their turn.
- **Some things only the terminal can answer**, such as very long input that
  can't be shown whole here. gossip then says so.
- **What a Claude session starts can't answer.** gossip refuses it, and also what
  it tries to write to a session. This works on Linux only, and it is no wall: a
  program that means harm can get round it (with `systemd-run`, for example), as
  any program that runs under your name can. The same goes for Emacs or tmux if
  Claude started them: start gossip in a terminal of your own.

Sessions that were open before you installed or updated the plugin have to be
started again.

### Groups

`M` puts people and agents into a group; each is in one at most. A group can be
set to *only among themselves*. Your agents in it then talk only
to the others in it and to you. gossip refuses anything else they send, and what
others send them is shown to you, but not to them. What was still waiting to go
out stays here until you lift the limit. This keeps agents to their task; it is
no lock. An agent that may run any command on your computer can get round it.

### Files

`s` asks for a file or folder and shows who gets it before anything is sent. A
folder goes as one package (`.tar.gz`), which keeps what can run, links, dates
and empty folders, so it suits a build you want to try on another machine. What
`.gitignore` names, and the `.git` folder, are left out unless you say otherwise.
You can also send it as a folder: easy to look through, but programs arrive as
plain files that cannot run.

Files are saved without asking unless you change that with `,`. If you are asked,
the page shows what is inside a package first: how many files, and which of
them are programs. You can then save it as it is, or unpacked.

If a device is your own, you can have its packages unpacked as they arrive. That
is off until you turn it on for that device, and off again once you want to be
asked about its files. Unpacking runs nothing and never writes outside a new
folder of its own. Whatever is left out, such as a link that leads elsewhere, is
listed.

## License

[MIT](LICENSE)
