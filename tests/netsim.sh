#!/usr/bin/env bash
# Simulated multi-machine networks for gossip, without root: each "machine"
# is a network namespace inside a rootless user namespace, wired with veth
# pairs, bridges and NAT routers. Usage:
#   tests/netsim.sh              # every scenario
#   tests/netsim.sh lan lossy    # just these
#   tests/netsim.sh --list
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "${1:-}" != "--list" ]]; then
  cargo build -q -j 2 --manifest-path gossipd/Cargo.toml -p gossipd -p gossip-mcp
fi
export GOSSIPD_BIN="$PWD/gossipd/target/debug/gossipd"
export GOSSIP_MCP_BIN="$PWD/gossipd/target/debug/gossip-mcp"
exec unshare --user --map-root-user --net --mount --fork python3 tests/netsim.py "$@"
