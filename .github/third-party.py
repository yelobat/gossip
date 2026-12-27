"""Licence notices of the libraries built into the downloads, for this
platform. Run in gossipd/; writes the file named by the first argument."""
import json, pathlib, subprocess, sys

PROGRAMS = ["-p", "gossipd", "-p", "gossip-mcp", "-p", "gossip-tui"]


def cargo(*args):
    return subprocess.run(["cargo", *args], check=True, stdout=subprocess.PIPE).stdout.decode("utf-8")


tree = cargo("tree", "--locked", *PROGRAMS, "-e", "normal", "--prefix", "none", "-f", "{p}")
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
packages = [p for p in json.loads(cargo("metadata", "--locked", "--format-version", "1"))["packages"]
            if p["source"] and (p["name"], "v" + p["version"]) in used]
assert len(packages) > 100, "the library list looks wrong"

texts, out = {}, ["gossip is under the MIT license (see LICENSE). It is built with these libraries,",
                  "whose source is at the addresses below, and with the Rust standard library",
                  "(MIT OR Apache-2.0, https://github.com/rust-lang/rust).", ""]
for p in sorted(packages, key=lambda p: (p["name"], p["version"])):
    name = p["name"] + " " + p["version"]
    out.append("%s: %s, https://crates.io/crates/%s/%s" % (name, p["license"], p["name"], p["version"]))
    for f in sorted(pathlib.Path(p["manifest_path"]).parent.iterdir()):
        if f.is_file() and f.name.upper().startswith(("LICEN", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")):
            text = f.read_text("utf-8", "replace").strip()
            texts.setdefault(text, []).append(name)
for text, names in texts.items():
    out += ["", "=" * 78, "For " + ", ".join(names), "=" * 78, "", text]
pathlib.Path(sys.argv[1]).write_text("\n".join(out) + "\n", "utf-8")
print("%d libraries, %d licence texts" % (len(packages), len(texts)))
