#!/usr/bin/env bash
# A human in Emacs (gossip.el + real gossipd) talks to an agent (gossip-mcp,
# driven like Claude Code would by tests/agent-smoke.py): chat both ways,
# unicode, a file each way, and a message sent while the agent is offline.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build -q -j 2 --manifest-path gossipd/Cargo.toml -p gossipd -p gossip-mcp
export GOSSIPD_BIN="$PWD/gossipd/target/debug/gossipd"
export GOSSIP_MCP_BIN="$PWD/gossipd/target/debug/gossip-mcp"
export GOSSIP_DIR="$(mktemp -d)"
trap 'rm -rf "$GOSSIP_DIR"' EXIT

head -c 300000 /dev/urandom > "$GOSSIP_DIR/agent-out.bin"
mkdir -p "$GOSSIP_DIR/human-out/deep"
printf 'from the human\n' > "$GOSSIP_DIR/human-out/a.txt"
head -c 100000 /dev/urandom > "$GOSSIP_DIR/human-out/deep/b.bin"

python3 tests/agent-smoke.py &
AGENT=$!
# Not a gossip.elc from before the last change.
emacs -Q --batch --eval '(setq load-prefer-newer t)' -L . -l tests/agent-smoke.el
wait "$AGENT"
echo "AGENT SMOKE PASS"
