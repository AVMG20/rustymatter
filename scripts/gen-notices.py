#!/usr/bin/env python3 -I
"""Prints the Rust dependency table for THIRD_PARTY_NOTICES.md from `cargo metadata`.

Usage: cargo metadata --format-version 1 --locked > /tmp/meta.json
       python3 -I scripts/gen-notices.py /tmp/meta.json
Lists every crate that the app or its workspace crates use at run or build time, on any target
platform (macOS, Linux and Windows together). Dev-only dependencies are left out."""
import json, sys

meta = json.load(open(sys.argv[1]))
packages = {p["id"]: p for p in meta["packages"]}
workspace = set(meta["workspace_members"])
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
seen, stack = set(), list(workspace)
while stack:
    pid = stack.pop()
    if pid in seen:
        continue
    seen.add(pid)
    for dep in nodes[pid]["deps"]:
        if {k["kind"] for k in dep["dep_kinds"]} & {None, "build"}:
            stack.append(dep["pkg"])
deps = sorted((packages[i] for i in seen - workspace), key=lambda p: (p["name"].lower(), p["version"]))
print(f"{len(deps)} crates.\n")
print("| Crate | Version | License | Source |")
print("|---|---|---|---|")
for p in deps:
    lic = (p.get("license") or f"see {p.get('license_file')}").replace("|", "\\|")
    src = p.get("repository") or (f"vendor/{p['name']}" if p.get("source") is None else "")
    print(f"| {p['name']} | {p['version']} | {lic} | {src} |")
