#!/usr/bin/env python3
"""Simulated multi-machine networks for gossip. Run through tests/netsim.sh,
which puts this process in a fresh user + network + mount namespace where it
may create network namespaces ("hosts"), bridges ("switches"), routers and
NAT, and shape links with tc netem. Each scenario builds its own topology,
runs real gossip-mcp agents (each with its own gossipd) on the hosts, checks
what a person would expect, and tears everything down."""
import os, shutil, subprocess, sys, tempfile, time, traceback
from pathlib import Path

import mcpclient

MCP, GOSSIPD = os.environ["GOSSIP_MCP_BIN"], os.environ["GOSSIPD_BIN"]
RELAY = os.environ["RELAY_BIN"]


class Failed(Exception):
    pass


def check(cond, msg):
    if not cond:
        raise Failed(msg)


# mcpclient.fail exits the process; inside a scenario we want to record it.
mcpclient.fail = lambda msg: (_ for _ in ()).throw(Failed(msg))


def sh(*args, ns=None):
    cmd = (["ip", "netns", "exec", ns] if ns else []) + [str(a) for a in args]
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode:
        raise RuntimeError(f"{' '.join(cmd)}: {r.stderr.strip()}")
    return r.stdout


class Net:
    """One scenario's topology. Bridges and the host side of every cable live
    in our own namespace; hosts and routers are network namespaces."""

    ports = 0  # unique across scenarios: a deleted namespace's cables linger briefly

    def __init__(self):
        self.namespaces, self.bridges = [], []

    def node(self, name, router=False):
        sh("ip", "netns", "add", name)
        sh("ip", "link", "set", "lo", "up", ns=name)
        if router:
            sh("sysctl", "-qw", "net.ipv4.ip_forward=1", ns=name)
        self.namespaces.append(name)
        return name

    def switch(self, name):
        sh("ip", "link", "add", name, "type", "bridge")
        sh("ip", "link", "set", name, "up")
        self.bridges.append(name)
        return name

    def cable(self, node, switch, addr, dev="eth0"):
        """Plug `node` into `switch` as `dev` with `addr` (CIDR). Returns the
        switch-side port name, which is what netem/up/down act on."""
        Net.ports += 1
        port = f"p{Net.ports}"
        sh("ip", "link", "add", port, "type", "veth", "peer", "name", dev, "netns", node)
        sh("ip", "link", "set", port, "master", switch, "up")
        sh("ip", "addr", "add", addr, "dev", dev, ns=node)
        sh("ip", "link", "set", dev, "up", ns=node)
        return port

    def route(self, node, via):
        sh("ip", "route", "add", "default", "via", via, ns=node)

    def nat(self, router, wan_dev):
        sh("iptables", "-t", "nat", "-A", "POSTROUTING", "-o", wan_dev, "-j", "MASQUERADE", ns=router)

    def forward_udp(self, router, wan_dev, port, to):
        sh("iptables", "-t", "nat", "-A", "PREROUTING", "-i", wan_dev, "-p", "udp",
           "--dport", port, "-j", "DNAT", "--to-destination", f"{to}:{port}", ns=router)

    def shape(self, port, node, dev, *netem):
        """netem in both directions of one cable."""
        sh("tc", "qdisc", "add", "dev", port, "root", "netem", *netem)
        sh("tc", "qdisc", "add", "dev", dev, "root", "netem", *netem, ns=node)

    def bytes(self, port):
        """Bytes through a switch port so far (both directions)."""
        import json as _json
        st = _json.loads(sh("ip", "-s", "-j", "link", "show", "dev", port))[0]["stats64"]
        return st["rx"]["bytes"] + st["tx"]["bytes"]

    def link(self, port, up):
        sh("ip", "link", "set", port, "up" if up else "down")

    def teardown(self):
        for ns in self.namespaces:
            subprocess.run(["ip", "netns", "pids", ns], capture_output=True)
            pids = subprocess.run(["ip", "netns", "pids", ns], capture_output=True, text=True).stdout.split()
            for p in pids:
                subprocess.run(["kill", "-9", p], capture_output=True)
            subprocess.run(["ip", "netns", "del", ns], capture_output=True)
        for b in self.bridges:
            subprocess.run(["ip", "link", "del", b], capture_output=True)


class Agent(mcpclient.Session):
    def __init__(self, work, host, name, discovery=False, args=(), bind=None):
        self.host, self.name, self.dir = host, name, work / name
        env = dict(os.environ, GOSSIPD=GOSSIPD,
                   RUST_LOG=os.environ.get("NETSIM_LOG", "gossipd=debug,warn"))
        if bind:
            env["GOSSIPD_BIND"] = bind
        if not discovery:
            env["GOSSIPD_NO_DISCOVERY"] = "1"
        cmd = ["ip", "netns", "exec", host, MCP, "--name", name, "--data-dir", str(self.dir), *args]
        super().__init__(cmd, env, work / f"{name}.stderr", name)

    def next_message(self, timeout):
        """Skips the notes about our own messages having arrived; when they
        come depends on the network's timing."""
        end = time.time() + timeout
        while True:
            e = super().next_message(max(0.1, end - time.time()))
            if e.get("kind") != "delivered":
                return e

    def online(self, contact):
        return any(c["name"] == contact and c["online"] for c in self.tool("contacts", {}))


def pair(a, b, meet=True):
    """They add each other, and unless they can't MEET, their agents know of
    each other: `bob` is a person, their agent is `bob/bob`."""
    ta, tb = a.tool("my_ticket", {})["ticket"], b.tool("my_ticket", {})["ticket"]
    a.tool("add_contact", {"ticket": tb, "name": b.name})
    b.tool("add_contact", {"ticket": ta, "name": a.name})
    if meet:
        until(lambda: a.online(f"{b.name}/{b.name}") and b.online(f"{a.name}/{a.name}"), 60, "the two agents to meet")


def until(pred, timeout, what):
    end = time.time() + timeout
    while time.time() < end:
        if pred():
            return
        time.sleep(0.25)
    raise Failed(f"timed out ({timeout}s) waiting for {what}")


def expect_text(agent, text, timeout=30):
    e = agent.next_message(timeout)
    check(e["text"] == text, f"{agent.name} got {e['text'][:80]!r}, wanted {text!r}")


def collect(agent, n, timeout, others=None):
    """The next n chat texts, in arrival order, or fail. Non-chat events
    (files, transfer failures) go to `others` if given."""
    got, end = [], time.time() + timeout
    while len(got) < n:
        left = end - time.time()
        check(left > 0, f"{agent.name} got {len(got)}/{n} messages: {got[-3:]}")
        e = agent.next_message(left)
        if e.get("kind") or e.get("files"):
            if others is not None:
                others.append(e)
        else:
            got.append(e["text"])
    return got


def file_roundtrip(work, sender, receiver, size, timeout):
    f = work / f"{sender.name}-{size}.bin"
    f.write_bytes(os.urandom(size))
    sender.tool("send_files", {"to": f"{receiver.name}/{receiver.name}", "paths": [str(f)]})
    e = receiver.next_message(timeout)
    check(e.get("files"), f"expected files, got {e}")
    saved = e["files"][0]
    check(Path(saved).read_bytes() == f.read_bytes(), "received file differs")


def lan_pair(net, work, discovery, shape=None):
    lan = net.switch("lan")
    net.node("h1"), net.node("h2")
    p1 = net.cable("h1", lan, "10.0.0.1/24")
    p2 = net.cable("h2", lan, "10.0.0.2/24")
    if shape:
        net.shape(p1, "h1", "eth0", *shape)
        net.shape(p2, "h2", "eth0", *shape)
    a = Agent(work, "h1", "alice", discovery)
    b = Agent(work, "h2", "bob", discovery)
    return a, b, p1, p2


# ---------------------------------------------------------------- scenarios

def scenario_lan(net, work):
    """Two machines on one switch, mDNS discovery on (every other test runs
    with it off): pair, chat both ways, a 2 MB file."""
    a, b, _, _ = lan_pair(net, work, discovery=True)
    pair(a, b)
    a.tool("send", {"to": "bob/bob", "text": "hi bob, over a real-ish LAN"})
    expect_text(b, "hi bob, over a real-ish LAN")
    b.tool("send", {"to": "alice/alice", "text": "hi alice"})
    expect_text(a, "hi alice")
    file_roundtrip(work, a, b, 2_000_000, 60)


def scenario_lossy(net, work):
    """200 ms latency and 5% loss each way: 20 messages arrive once each,
    in order, and a 1 MB file arrives intact."""
    a, b, _, _ = lan_pair(net, work, discovery=False, shape=("delay", "200ms", "loss", "5%"))
    pair(a, b)
    sent = [f"lossy {i}" for i in range(20)]
    for t in sent:
        a.tool("send", {"to": "bob/bob", "text": t})
    got = collect(b, 20, 120)
    check(got == sent, f"order/duplicates wrong: {got}")
    # ~16 KB/s at this RTT and loss (MSS/RTT x 1.22/sqrt(loss)): 1 MB ~ 60 s.
    t0 = time.time()
    file_roundtrip(work, a, b, 1_000_000, 240)
    print(f"    (1 MB over the lossy link took {time.time() - t0:.0f}s)")


def scenario_partition(net, work):
    """Cut the cable mid-transfer and while both sides keep sending, then
    restore it: every message arrives exactly once, and the file resumes
    and arrives intact, resending only what was missing."""
    a, b, _, p2 = lan_pair(net, work, discovery=False, shape=("rate", "4mbit"))
    pair(a, b)
    a.tool("send", {"to": "bob/bob", "text": "before"})
    expect_text(b, "before")
    f = work / "big.bin"
    size = 8_000_000  # ~16 s at 4 mbit
    f.write_bytes(os.urandom(size))
    before = net.bytes(p2)
    a.tool("send_files", {"to": "bob/bob", "paths": [str(f)]})
    time.sleep(6)
    net.link(p2, up=False)
    during_a = [f"a during {i}" for i in range(5)]
    during_b = [f"b during {i}" for i in range(3)]
    for t in during_a:
        a.tool("send", {"to": "bob/bob", "text": t})
    for t in during_b:
        b.tool("send", {"to": "alice/alice", "text": t})
    until(lambda: not a.online("bob"), 30, "alice to notice bob is gone")
    time.sleep(5)
    net.link(p2, up=True)
    got_a = collect(a, 3, 90)
    check(sorted(got_a) == sorted(during_b), f"alice got {got_a}")
    others = []
    got_b = collect(b, 5, 120, others)
    check(sorted(got_b) == sorted(during_a), f"bob got {got_b}")
    end = time.time() + 180
    while not any(e.get("files") for e in others):
        check(time.time() < end, "the file never arrived after the partition healed")
        others.append(b.next_message(max(0.1, end - time.time())))
    saved = [m["files"][0] for m in others if m.get("files")]
    check(saved and Path(saved[-1]).read_bytes() == f.read_bytes(), "file corrupted across the partition")
    moved = net.bytes(p2) - before
    check(moved < 1.25 * size, f"{moved} bytes crossed the link for a {size}-byte file: not a resume")
    print(f"    (file resumed; {moved / size:.2f}x its size crossed the link)")


def daemon_pid(agent):
    want = f"GOSSIPD_CONTROL={agent.dir}/gossip.port".encode()
    for e in os.listdir("/proc"):
        if e.isdigit():
            try:
                if want in open(f"/proc/{e}/environ", "rb").read().split(b"\0"):
                    return int(e)
            except OSError:
                pass
    return None


def crash(agent):
    """SIGKILL the session and its daemon (power loss / OOM kill)."""
    pid = daemon_pid(agent)
    agent.p.kill()
    agent.p.wait()
    if pid:
        try:
            os.kill(pid, 9)
        except ProcessLookupError:
            pass
    time.sleep(1)


def scenario_restart(net, work):
    """Kill the sender mid-transfer and bring it back; then the receiver:
    the file arrives intact both times, and a receiver restart resumes from
    its partial instead of starting over."""
    a, b, p1, p2 = lan_pair(net, work, discovery=False, shape=("rate", "4mbit"))
    pair(a, b)
    size = 8_000_000

    f1 = work / "one.bin"
    f1.write_bytes(os.urandom(size))
    a.tool("send_files", {"to": "bob/bob", "paths": [str(f1)]})
    time.sleep(4)
    crash(a)
    time.sleep(3)
    a = Agent(work, "h1", "alice")
    e = b.next_message(180)
    check(e.get("files"), f"expected the file, got {e}")
    saved = e["files"][0]
    check(Path(saved).read_bytes() == f1.read_bytes(), "file corrupted across a sender crash")
    print("    (survived a sender crash)")

    f2 = work / "two.bin"
    f2.write_bytes(os.urandom(size))
    before = net.bytes(p2)
    a.tool("send_files", {"to": "bob/bob", "paths": [str(f2)]})
    time.sleep(6)
    crash(b)
    time.sleep(3)
    b = Agent(work, "h2", "bob")
    e = b.next_message(180)
    check(e.get("files"), f"expected the file, got {e}")
    saved = e["files"][0]
    check(Path(saved).read_bytes() == f2.read_bytes(), "file corrupted across a receiver crash")
    moved = net.bytes(p2) - before
    # A crash also loses what was in flight (netem queue at 4 mbit) and not
    # yet flushed; a resume lands well under a full resend (>= ~1.4x here).
    check(moved < 1.3 * size, f"{moved} bytes for a {size}-byte file: the receiver started over")
    print(f"    (survived a receiver crash; {moved / size:.2f}x its size crossed the link)")


def scenario_routed(net, work):
    """Two subnets joined by a router, no mDNS across it: the addresses in
    the tickets are enough to connect, chat and send a file."""
    s1, s2 = net.switch("s1"), net.switch("s2")
    net.node("r", router=True), net.node("h1"), net.node("h2")
    net.cable("r", s1, "10.1.0.254/24", "eth0")
    net.cable("r", s2, "10.2.0.254/24", "eth1")
    net.cable("h1", s1, "10.1.0.1/24")
    net.cable("h2", s2, "10.2.0.1/24")
    net.route("h1", "10.1.0.254"), net.route("h2", "10.2.0.254")
    a, b = Agent(work, "h1", "alice"), Agent(work, "h2", "bob")
    pair(a, b)
    a.tool("send", {"to": "bob/bob", "text": "across the router"})
    expect_text(b, "across the router")
    b.tool("send", {"to": "alice/alice", "text": "and back"})
    expect_text(a, "and back")
    file_roundtrip(work, b, a, 1_000_000, 60)


def nat_sites(net):
    """alice at 192.168.1.10 behind r1 (wan 10.99.0.1), bob at 192.168.2.10
    behind r2 (wan 10.99.0.2); both routers masquerade."""
    wan, l1, l2 = net.switch("wan"), net.switch("l1"), net.switch("l2")
    for n in ("r1", "r2"):
        net.node(n, router=True)
    net.node("h1"), net.node("h2")
    net.cable("r1", wan, "10.99.0.1/24", "wan"), net.cable("r1", l1, "192.168.1.1/24", "lan")
    net.cable("r2", wan, "10.99.0.2/24", "wan"), net.cable("r2", l2, "192.168.2.1/24", "lan")
    net.cable("h1", l1, "192.168.1.10/24"), net.cable("h2", l2, "192.168.2.10/24")
    net.route("h1", "192.168.1.1"), net.route("h2", "192.168.2.1")
    net.nat("r1", "wan"), net.nat("r2", "wan")


def daemon_cpu_ticks(agent):
    """utime+stime of the gossipd serving this agent (found via its env)."""
    want = f"GOSSIPD_CONTROL={agent.dir}/gossip.port".encode()
    for e in os.listdir("/proc"):
        if e.isdigit():
            try:
                if want in open(f"/proc/{e}/environ", "rb").read().split(b"\0"):
                    f = open(f"/proc/{e}/stat").read().rsplit(")", 1)[1].split()
                    return int(f[11]) + int(f[12])
            except OSError:
                pass
    raise Failed(f"no daemon for {agent.name}")


def scenario_nat(net, work):
    """Both behind NAT, no relay: they can't connect, and that must fail
    cleanly: sends queue, the agents stay responsive, nobody spins."""
    nat_sites(net)
    a, b = Agent(work, "h1", "alice"), Agent(work, "h2", "bob")
    pair(a, b, meet=False)
    r = a.tool("send", {"to": "bob", "text": "can you hear me?"})
    check(r["status"] == "queued", f"send through two NATs said {r['status']}")
    check("can't be reached" in r["note"], f"unhelpful note: {r['note']}")
    f = work / "pending.bin"
    f.write_bytes(os.urandom(1_000_000))
    a.tool("send_files", {"to": "bob", "paths": [str(f)]})  # stays pending; must not spin
    t0 = daemon_cpu_ticks(a)
    time.sleep(10)
    ticks = daemon_cpu_ticks(a) - t0
    check(ticks < 300, f"alice's daemon used {ticks / 100:.1f}s CPU in 10s while unreachable")
    check(not a.online("bob") and not b.online("alice"), "shown online though unreachable")
    check(a.tool("contacts", {}) is not None, "alice unresponsive")


def scenario_nat_relay(net, work):
    """Both behind NAT with a relay on the internet, nothing forwarded:
    messages and files flow both ways, also after alice restarts."""
    nat_sites(net)
    net.node("w1")
    net.cable("w1", "wan", "10.99.0.3/24")
    relay = subprocess.Popen(["ip", "netns", "exec", "w1", RELAY, "10.99.0.3:3340"], stdout=subprocess.PIPE)
    try:
        relay.stdout.readline()
        on = ("--relay", "http://10.99.0.3:3340")
        a, b = Agent(work, "h1", "alice", args=on), Agent(work, "h2", "bob", args=on)
        pair(a, b)
        a.tool("send", {"to": "bob/bob", "text": "can you hear me?"})
        expect_text(b, "can you hear me?", 60)
        b.tool("send", {"to": "alice/alice", "text": "loud and clear"})
        expect_text(a, "loud and clear", 60)
        file_roundtrip(work, a, b, 5_000_000, 90)
        file_roundtrip(work, b, a, 5_000_000, 90)
        a.close()
        time.sleep(3)
        b.tool("send", {"to": "alice/alice", "text": "while you were away"})
        a = Agent(work, "h1", "alice", args=on)
        expect_text(a, "while you were away", 60)
    finally:
        relay.kill()
        relay.wait()


def scenario_nat_forward(net, work):
    """Bob's router forwards UDP 7000 to him and he advertises the router's
    public address: alice can reach him, and replies flow back over the
    same connection although alice is still behind NAT."""
    nat_sites(net)
    net.forward_udp("r2", "wan", 7000, "192.168.2.10")
    a = Agent(work, "h1", "alice")
    b = Agent(work, "h2", "bob", args=("--advertise", "10.99.0.2:7000"), bind="0.0.0.0:7000")
    pair(a, b)
    a.tool("send", {"to": "bob/bob", "text": "through your port forward"})
    expect_text(b, "through your port forward", 60)
    b.tool("send", {"to": "alice/alice", "text": "reply through the same link"})
    expect_text(a, "reply through the same link", 60)
    file_roundtrip(work, b, a, 1_000_000, 90)


def scenario_ipchange(net, work):
    """Bob's address changes (new DHCP lease / network): with mDNS on, the
    two find each other again and messages flow both ways."""
    a, b, _, _ = lan_pair(net, work, discovery=True)
    pair(a, b)
    a.tool("send", {"to": "bob/bob", "text": "before the move"})
    expect_text(b, "before the move")
    sh("ip", "addr", "flush", "dev", "eth0", ns="h2")
    sh("ip", "addr", "add", "10.0.0.42/24", "dev", "eth0", ns="h2")
    time.sleep(2)
    a.tool("send", {"to": "bob/bob", "text": "after the move"})
    expect_text(b, "after the move", 90)
    b.tool("send", {"to": "alice/alice", "text": "found you again"})
    expect_text(a, "found you again", 60)


SCENARIOS = {
    "lan": scenario_lan,
    "lossy": scenario_lossy,
    "partition": scenario_partition,
    "restart": scenario_restart,
    "routed": scenario_routed,
    "nat": scenario_nat,
    "nat_relay": scenario_nat_relay,
    "nat_forward": scenario_nat_forward,
    "ipchange": scenario_ipchange,
}


def main():
    names = sys.argv[1:] or list(SCENARIOS)
    if names == ["--list"]:
        for n, f in SCENARIOS.items():
            print(f"{n:12} {f.__doc__.split(chr(10))[0]}")
        return
    unknown = [n for n in names if n not in SCENARIOS]
    if unknown:
        sys.exit(f"unknown scenario(s): {unknown}; see --list")
    # Our own namespace: a private /run so `ip netns` has somewhere to live.
    subprocess.run(["mount", "-t", "tmpfs", "none", "/run"], check=True)
    os.makedirs("/run/netns")
    sh("ip", "link", "set", "lo", "up")
    results = []
    for name in names:
        work = Path(tempfile.mkdtemp(prefix=f"netsim-{name}-"))
        net, t0 = Net(), time.time()
        print(f"== {name}: {SCENARIOS[name].__doc__.split(chr(10))[0]}", flush=True)
        try:
            SCENARIOS[name](net, work)
            results.append((name, "PASS", ""))
            if os.environ.get("NETSIM_KEEP"):
                print(f"    logs kept in {work}")
            else:
                shutil.rmtree(work, ignore_errors=True)
        except Exception as e:
            detail = str(e) if isinstance(e, Failed) else traceback.format_exc()
            results.append((name, "FAIL", f"{detail}\n    logs kept in {work}"))
        finally:
            net.teardown()
        print(f"   {results[-1][1]} in {time.time() - t0:.0f}s {results[-1][2]}", flush=True)
    print()
    for name, verdict, _ in results:
        print(f"{verdict:4} {name}")
    sys.exit(0 if all(v == "PASS" for _, v, _ in results) else 1)


if __name__ == "__main__":
    main()
