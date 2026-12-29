#!/usr/bin/env python3
"""The agent half of tests/agent-smoke.sh: a minimal MCP client driving
gossip-mcp the way Claude Code would (initialize, initialized, tool calls,
new messages), answering the human in agent-smoke.el."""
import os, time
from pathlib import Path

import mcpclient
from mcpclient import fail

D = Path(os.environ["GOSSIP_DIR"])
ENV = dict(os.environ, GOSSIPD=os.environ["GOSSIPD_BIN"], GOSSIPD_NO_DISCOVERY="1",
           GOSSIPD_BIND="127.0.0.1:47312")
MCP = os.environ["GOSSIP_MCP_BIN"]


def Session(name="bot", account="agent"):
    return mcpclient.Session([MCP, "--name", name, "--data-dir", str(D / account)],
                             ENV, D / f"{name}-stderr.log", name)


def wait_file(name, timeout=60):
    end = time.time() + timeout
    while not (D / name).exists():
        if time.time() > end:
            fail(f"timed out waiting for {name}")
        time.sleep(0.2)
    return (D / name).read_text().strip()


def write(name, text):
    (D / (name + ".tmp")).write_text(text)
    (D / (name + ".tmp")).rename(D / name)


s = Session()
write("ticket-agent", s.tool("my_ticket", {})["ticket"])
s.tool("add_contact", {"ticket": wait_file("ticket-human"), "name": "human"})
write("agent-ready", "ok")

# 1. chat
e = s.next_message()
if e["text"] != "hello agent" or e["from"] != "human":
    fail(f"unexpected first message {e}")
s.tool("send", {"to": "human", "text": "hello human"})
print("[agent] 1 chat ok", flush=True)

# 2. unicode
e = s.next_message()
want = "héllo \"agent\"\nsecond line ✓"
s.tool("send", {"to": "human", "text": "echo ok" if e["text"] == want else f"echo BAD {e['text']!r}"})
if e["text"] != want:
    fail(f"unicode mangled: {e['text']!r}")
print("[agent] 2 unicode ok", flush=True)

# 3. file to the human
if s.next_message()["text"] != "send me a file":
    fail("expected file request")
s.tool("send_files", {"to": "human", "paths": [str(D / "agent-out.bin")]})
print("[agent] 3 file sent", flush=True)

# 4. folder from the human
e = s.next_message()
if not e.get("files"):
    fail(f"expected files, got {e}")
saved = Path(e["files"][0])
ok = all((saved / rel).read_bytes() == (D / "human-out" / rel).read_bytes()
         for rel in ["a.txt", "deep/b.bin"])
s.tool("send", {"to": "human", "text": "files ok" if ok else "files BAD"})
if not ok:
    fail("folder contents differ")
print("[agent] 4 folder ok", flush=True)

# 5. go offline, come back, get what was sent meanwhile
if s.next_message()["text"] != "go offline":
    fail("expected go offline")
s.tool("send", {"to": "human", "text": "bye"})
time.sleep(1)  # let "bye" leave before the session ends
s.close()
wait_file("sent-while-away", 60)
s = Session()
e = s.next_message(90)
if e["text"] != "while you were away":
    fail(f"expected the queued message, got {e}")
s.tool("send", {"to": "human", "text": "back: " + e["text"]})

# 6. an agent in the human's own account
helper = Session("helper", "human")
helper.tool("send", {"to": "ana/bot", "text": "helper here"})
e = s.next_message()
if (e["text"], e["from"]) != ("helper here", "human/helper"):
    fail(f"expected the helper's message, got {e}")
s.tool("send", {"to": "human/helper", "text": "bot here"})
if helper.next_message()["text"] != "bot here":
    fail("the helper did not get its answer")
write("helper-talked", "ok")
e = helper.next_message()
if e["text"] != "well done" or e["trusted"] is not True:
    fail(f"expected an instruction from the helper's own human, got {e}")
helper.tool("send", {"to": e["from"], "text": "thank you"})
print("[agent] 6 helper ok", flush=True)
wait_file("done-human", 60)
helper.close()
write("helper-closed", "ok")
s.close()
print("AGENT SMOKE OK (agent)", flush=True)
