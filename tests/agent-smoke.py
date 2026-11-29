#!/usr/bin/env python3
"""The agent half of tests/agent-smoke.sh: a minimal MCP client driving
gossip-mcp the way Claude Code would (initialize, initialized, tool calls,
channel notifications), answering the human in agent-smoke.el."""
import json, os, queue, subprocess, sys, threading, time
from pathlib import Path

D = Path(os.environ["GOSSIP_DIR"])
ENV = dict(os.environ, GOSSIPD=os.environ["GOSSIPD_BIN"], GOSSIPD_NO_DISCOVERY="1",
           GOSSIPD_BIND="127.0.0.1:47312")
MCP = os.environ["GOSSIP_MCP_BIN"]


def fail(msg):
    print(f"[agent] FAIL: {msg}", flush=True)
    sys.exit(1)


class Session:
    def __init__(self):
        self.p = subprocess.Popen([MCP, "--name", "bot", "--data-dir", str(D / "agent")],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=open(D / "agent-stderr.log", "ab"), env=ENV)
        self.replies, self.events, self.n = {}, queue.Queue(), 0
        self.cv = threading.Condition()
        threading.Thread(target=self._read, daemon=True).start()
        self.request("initialize", {})
        self.send_line({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _read(self):
        for line in self.p.stdout:
            m = json.loads(line)  # anything that isn't JSON is a bug
            if m.get("method") == "notifications/claude/channel":
                self.events.put(m["params"])
            elif "id" in m:
                with self.cv:
                    self.replies[m["id"]] = m
                    self.cv.notify_all()

    def send_line(self, obj):
        self.p.stdin.write((json.dumps(obj) + "\n").encode())
        self.p.stdin.flush()

    def request(self, method, params, timeout=60):
        self.n += 1
        i = self.n
        self.send_line({"jsonrpc": "2.0", "id": i, "method": method, "params": params})
        with self.cv:
            if not self.cv.wait_for(lambda: i in self.replies, timeout):
                fail(f"no reply to {method}")
            return self.replies.pop(i)

    def tool(self, name, args):
        r = self.request("tools/call", {"name": name, "arguments": args})["result"]
        if r["isError"]:
            fail(f"{name}: {r['content'][0]['text']}")
        return json.loads(r["content"][0]["text"])

    def next_event(self, timeout=60):
        try:
            return self.events.get(timeout=timeout)
        except queue.Empty:
            fail("no channel event")

    def close(self):
        self.p.stdin.close()
        if self.p.wait(15) != 0:
            fail(f"gossip-mcp exited {self.p.returncode}")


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
e = s.next_event()
if e["content"] != "hello agent" or e["meta"]["from"] != "human":
    fail(f"unexpected first message {e}")
s.tool("send", {"to": "human", "text": "hello human"})
print("[agent] 1 chat ok", flush=True)

# 2. unicode
e = s.next_event()
want = "héllo \"agent\"\nsecond line ✓"
s.tool("send", {"to": "human", "text": "echo ok" if e["content"] == want else f"echo BAD {e['content']!r}"})
if e["content"] != want:
    fail(f"unicode mangled: {e['content']!r}")
print("[agent] 2 unicode ok", flush=True)

# 3. file to the human
if s.next_event()["content"] != "send me a file":
    fail("expected file request")
s.tool("send_files", {"to": "human", "paths": [str(D / "agent-out.bin")]})
print("[agent] 3 file sent", flush=True)

# 4. folder from the human
e = s.next_event()
if e["meta"].get("kind") != "files":
    fail(f"expected a files push, got {e}")
saved = Path(s.tool("inbox", {})["messages"][-1]["files"][0])
ok = all((saved / rel).read_bytes() == (D / "human-out" / rel).read_bytes()
         for rel in ["a.txt", "deep/b.bin"])
s.tool("send", {"to": "human", "text": "files ok" if ok else "files BAD"})
if not ok:
    fail("folder contents differ")
print("[agent] 4 folder ok", flush=True)

# 5. go offline, come back, get what was sent meanwhile
if s.next_event()["content"] != "go offline":
    fail("expected go offline")
s.tool("send", {"to": "human", "text": "bye"})
time.sleep(1)  # let "bye" leave before the session ends
s.close()
wait_file("sent-while-away", 60)
s = Session()
e = s.next_event(90)
if e["content"] != "while you were away":
    fail(f"expected the queued message, got {e}")
s.tool("send", {"to": "human", "text": "back: " + e["content"]})
wait_file("done-human", 60)
s.close()
print("AGENT SMOKE OK (agent)", flush=True)
