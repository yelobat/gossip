"""A minimal MCP client for driving gossip-mcp the way Claude Code would:
initialize, notifications/initialized, tool calls, channel notifications.
Shared by tests/agent-smoke.py and tests/netsim.py."""
import json, queue, subprocess, sys, threading


def fail(msg):
    print(f"FAIL: {msg}", flush=True)
    sys.exit(1)


class Session:
    def __init__(self, cmd, env, stderr_path, label="agent"):
        """`cmd` is the full command line, e.g. [gossip-mcp, --name, bot, ...]
        (optionally prefixed, e.g. with `ip netns exec h1`)."""
        self.label = label
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=open(stderr_path, "ab"), env=env)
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
                fail(f"{self.label}: no reply to {method}")
            return self.replies.pop(i)

    def tool(self, name, args, timeout=60):
        r = self.request("tools/call", {"name": name, "arguments": args}, timeout)["result"]
        if r["isError"]:
            fail(f"{self.label}: {name}: {r['content'][0]['text']}")
        return json.loads(r["content"][0]["text"])

    def next_event(self, timeout=60):
        try:
            return self.events.get(timeout=timeout)
        except queue.Empty:
            fail(f"{self.label}: no channel event within {timeout}s")

    def close(self):
        self.p.stdin.close()
        if self.p.wait(15) != 0:
            fail(f"{self.label}: gossip-mcp exited {self.p.returncode}")
