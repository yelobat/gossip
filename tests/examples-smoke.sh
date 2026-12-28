#!/usr/bin/env bash
# Run both usage examples for real: the Rust stdio client
# (gossipd/daemon/examples/pair_demo.rs) and the Elisp library
# consumer (examples/gossip-ping.el, driven by two batch Emacs).
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build -q --manifest-path gossipd/Cargo.toml
export GOSSIPD_BIN="${CARGO_TARGET_DIR:-$PWD/gossipd/target}/debug/gossipd"

( cd gossipd && cargo run -q --example pair_demo ) | tail -1 | grep -qx "PAIR DEMO OK"
echo "rust example: PAIR DEMO OK"

# The tour dials by EndpointId with zero addresses, so it only passes
# if real mDNS multicast discovery works — needs a multicast-capable
# network interface.
( cd gossipd && cargo run -q --example iroh_tour ) | tail -1 | grep -qx "IROH TOUR OK"
echo "rust example: IROH TOUR OK (mDNS discovery exercised)"

export GOSSIP_DIR="$(mktemp -d)"
trap 'rm -rf "$GOSSIP_DIR"' EXIT

# Outbox for the file-transfer leg: a binary blob and a unicode name,
# plus a nested folder, all marked in Dired and sent as one batch by
# gossip-dired-send, then byte-compared on the receiving side.
mkdir "$GOSSIP_DIR/outbox"
head -c 1048576 /dev/urandom > "$GOSSIP_DIR/outbox/blob.bin"
printf 'unicode filename survives\n' > "$GOSSIP_DIR/outbox/héllo wörld.txt"
mkdir -p "$GOSSIP_DIR/outbox/album/deep"
printf 'folders keep their shape\n' > "$GOSSIP_DIR/outbox/album/deep/note.txt"

run_role() {
  GOSSIP_ROLE="$1" emacs -Q --batch -L . -L examples -l tests/examples-smoke.el
}

run_role b &
B_PID=$!
run_role a
wait "$B_PID"

# The tor example runs against the mock (the tor surface's executable
# spec; the real daemon stubs tor until P2).
if [ -e mock/gossipd-mock.py ]; then
  emacs -Q --batch -L . -L examples -l tests/examples-smoke-tor.el
else
  echo "tor example: skipped, the mock daemon is not there"
fi
echo "EXAMPLES SMOKE PASS"
