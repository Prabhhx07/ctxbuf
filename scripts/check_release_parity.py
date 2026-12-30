#!/usr/bin/env python3
"""Verify ctxbuf version and description parity across all release manifests.

Usage:
    python scripts/check_release_parity.py
    python scripts/check_release_parity.py --strict-desc
"""

from __future__ import annotations

import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

PLUGIN_MANIFESTS = [
    "plugins/antigravity/ctxbuf/plugin.json",
    "plugins/antigravity/ctxbuf-readonly/plugin.json",
    "plugins/claude/ctxbuf/.claude-plugin/plugin.json",
    "plugins/claude/ctxbuf-readonly/.claude-plugin/plugin.json",
    "plugins/codex/ctxbuf/plugin.json",
    "plugins/codex/ctxbuf-readonly/plugin.json",
]

FULL_DESC_FILES = [
    "lhm.plugin.json",
    "plugins/antigravity/ctxbuf/plugin.json",
]


def parse_cargo(path: pathlib.Path) -> tuple[str, str]:
    text = path.read_text(encoding="utf-8")
    in_pkg = False
    version = ""
    desc = ""
    for line in text.splitlines():
        s = line.strip()
        if s.startswith("["):
            in_pkg = s == "[package]"
            continue
        if not in_pkg:
            continue
        m_v = re.match(r'^version\s*=\s*"([^"]+)"$', s)
        if m_v:
            version = m_v.group(1)
        m_d = re.match(r'^description\s*=\s*"([^"]+)"$', s)
        if m_d:
            desc = m_d.group(1)
    if not version:
        raise RuntimeError(f"Could not parse [package].version from {path}")
    return version, desc


def main() -> int:
    strict_desc = "--strict-desc" in sys.argv
    errors: list[str] = []

    cargo_ver, cargo_desc = parse_cargo(ROOT / "Cargo.toml")
    print(f"Cargo.toml: version={cargo_ver} desc_len={len(cargo_desc)}")

    # 1. lhm.plugin.json
    lhm = json.loads((ROOT / "lhm.plugin.json").read_text(encoding="utf-8"))
    if lhm.get("version") != cargo_ver:
        errors.append(f"lhm.plugin.json version {lhm.get('version')} != {cargo_ver}")
    if lhm.get("description") != cargo_desc:
        errors.append("lhm.plugin.json description differs from Cargo.toml")

    # 2. server.json (Official MCP Registry caps description at 100 chars)
    srv = json.loads((ROOT / "server.json").read_text(encoding="utf-8"))
    if srv.get("version") != cargo_ver:
        errors.append(f"server.json version {srv.get('version')} != {cargo_ver}")
    for i, pkg in enumerate(srv.get("packages", [])):
        if pkg.get("version") != cargo_ver:
            errors.append(f"server.json packages[{i}].version {pkg.get('version')} != {cargo_ver}")
    srv_desc = srv.get("description", "")
    if not srv_desc or len(srv_desc) > 100:
        errors.append(f"server.json description length {len(srv_desc)} must be 1..=100")

    # 3. README.md MCP Registry badge
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    m_badge = re.search(r"MCP%20Registry-v([0-9]+\.[0-9]+\.[0-9]+)-", readme)
    if not m_badge:
        errors.append("README.md missing MCP Registry version badge")
    elif m_badge.group(1) != cargo_ver:
        errors.append(f"README.md MCP Registry badge v{m_badge.group(1)} != v{cargo_ver}")

    # 4. All 6 plugin manifests
    for rel in PLUGIN_MANIFESTS:
        p = ROOT / rel
        if not p.exists():
            errors.append(f"Missing plugin manifest: {rel}")
            continue
        data = json.loads(p.read_text(encoding="utf-8"))
        if data.get("version") != cargo_ver:
            errors.append(f"{rel} version {data.get('version')} != {cargo_ver}")
        if (rel in FULL_DESC_FILES or strict_desc) and data.get("description") != cargo_desc:
            errors.append(f"{rel} description differs from Cargo.toml")

    if errors:
        print(f"FAIL ({len(errors)} drift item(s)):")
        for e in errors:
            print(f"  - {e}")
        return 1

    print(f"PASS: all manifests, server.json ({len(srv_desc)}/100 chars), and README badge match v{cargo_ver}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
