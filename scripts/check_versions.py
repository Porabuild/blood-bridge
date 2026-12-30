#!/usr/bin/env python3
"""Verify every manifest and README snippet in blood-bridge shares one SemVer version."""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def _read(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8").replace("\r\n", "\n")


def check_versions() -> tuple[str, list[str]]:
    errors: list[str] = []
    targets = (
        ("blood/bridge/package.blood", r'^\s*version:\s*"(\d+\.\d+\.\d+)"$'),
        ("examples/counter/blood/package.blood", r'^\s*version:\s*"(\d+\.\d+\.\d+)"$'),
        ("blood/bindgen/package.blood", r'^\s*version:\s*"(\d+\.\d+\.\d+)"$'),
        ("blood/bindgen/cli.blood", r'^pub const VERSION: str = "(\d+\.\d+\.\d+)"$'),
        ("blood/bindgen_cli/package.blood", r'^\s*version:\s*"(\d+\.\d+\.\d+)"$'),
        ("blood/bindgen_fixture/package.blood", r'^\s*version:\s*"(\d+\.\d+\.\d+)"$'),
        ("crates/blood-bridge/Cargo.toml", r'^version\s*=\s*"(\d+\.\d+\.\d+)"$'),
        ("crates/blood-bridge-build/Cargo.toml", r'^version\s*=\s*"(\d+\.\d+\.\d+)"$'),
        ("crates/blood-bridge-rune/Cargo.toml", r'^version\s*=\s*"(\d+\.\d+\.\d+)"$'),
        ("crates/blood-bridge-gpui/Cargo.toml", r'^version\s*=\s*"(\d+\.\d+\.\d+)"$'),
        ("examples/counter/rust/Cargo.toml", r'^version\s*=\s*"(\d+\.\d+\.\d+)"$'),
    )
    found: dict[str, str] = {}
    for rel, pattern in targets:
        matches = re.findall(pattern, _read(rel), re.MULTILINE)
        if len(matches) != 1:
            errors.append(f"{rel}: expected 1 version match, found {matches}")
        else:
            found[rel] = matches[0]

    unique = sorted(set(found.values()))
    if len(unique) != 1:
        errors.append(f"Manifest version mismatch: {found}")
        return "", errors

    version = unique[0]
    tag = f"v{version}"
    for doc in ("README.md", "blood/bindgen/README.md"):
        tags = re.findall(r'Porabuild/blood-bridge\.git", tag\s*[:=]\s*"(v\d+\.\d+\.\d+)"', _read(doc))
        if not tags:
            errors.append(f"{doc}: missing vX.Y.Z install tag references")
        for t in tags:
            if t != tag:
                errors.append(f"{doc}: found {t}, expected {tag}")
    if f"## [{version}]" not in _read("CHANGELOG.md"):
        errors.append(f"CHANGELOG.md: missing heading '## [{version}]'")
    if f"`v{version}`" not in _read("README.md"):
        errors.append(f"README.md: missing version header `v{version}`")
    if f"· {tag}" not in _read("docs/assets/hero.svg"):
        errors.append(f"docs/assets/hero.svg: missing version tag {tag}")

    return version, errors


def main() -> int:
    version, errors = check_versions()
    if errors:
        print("FAIL: version drift detected:")
        for err in errors:
            print(f"  - {err}")
        return 1
    print(f"OK: all blood-bridge manifests, docs, hero SVG, and changelog match v{version}.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
