#!/usr/bin/env python3
"""Validate release artifacts, generate SHA256SUMS.txt, and extract release notes."""

from __future__ import annotations

import argparse
import os
import re
import shutil
import sys
from hashlib import sha256
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import check_versions as cv


def extract_changelog_section(version: str) -> str:
    text = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8").replace("\r\n", "\n")
    pattern = rf"(?ms)^## \[{re.escape(version)}\][^\n]*\n(.*?)(?=^## \[|\Z)"
    m = re.search(pattern, text)
    if not m:
        raise SystemExit(f"CHANGELOG.md is missing section '## [{version}]'")
    return m.group(1).strip()


def build_release_notes(version: str) -> str:
    tag = f"v{version}"
    body = extract_changelog_section(version)
    return (
        f"# blood-bridge {tag}\n\n"
        f"{body}\n\n"
        "## Installation\n\n"
        "### Blood (`package.blood`)\n\n"
        "```blood\n"
        f'Dep {{ name: "blood_bridge", source: .Git {{ url: "https://github.com/Porabuild/blood-bridge.git", tag: "{tag}", path: "blood/bridge" }}, allow_ffi: true }}\n'
        "```\n\n"
        "### Rust (`Cargo.toml`)\n\n"
        "```toml\n"
        f'blood-bridge = {{ git = "https://github.com/Porabuild/blood-bridge.git", tag = "{tag}" }}\n'
        f'blood-bridge-rune = {{ git = "https://github.com/Porabuild/blood-bridge.git", tag = "{tag}" }}\n'
        f'blood-bridge-gpui = {{ git = "https://github.com/Porabuild/blood-bridge.git", tag = "{tag}" }}\n\n'
        "[build-dependencies]\n"
        f'blood-bridge-build = {{ git = "https://github.com/Porabuild/blood-bridge.git", tag = "{tag}" }}\n'
        "```\n\n"
        "### `blood-bindgen`\n\n"
        "Download the archive for your platform below and run `blood-bindgen init my_app`, or add the generator to a Blood workspace:\n\n"
        "```blood\n"
        f'Dep {{ name: "blood_bindgen", source: .Git {{ url: "https://github.com/Porabuild/blood-bridge.git", tag: "{tag}", path: "blood/bindgen" }}, caps: [.Fs, .Process, .Stdio] }}\n'
        "```\n\n"
        "The binaries are not code-signed. Verify downloaded assets against `SHA256SUMS.txt`.\n"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dist", type=Path)
    parser.add_argument("--notes-out", type=Path, required=True)
    args = parser.parse_args()

    version, errors = cv.check_versions()
    if errors:
        raise SystemExit("Version check failed:\n" + "\n".join(errors))
    # A run started by hand is on a branch: it stages the files without publishing them.
    ref_name = os.environ.get("GITHUB_REF_NAME", "")
    if os.environ.get("GITHUB_REF_TYPE") == "tag" and ref_name != f"v{version}":
        raise SystemExit(f"Tag {ref_name!r} does not match manifest version v{version}")

    dist = args.dist.resolve()
    expected = {
        "blood-bindgen-linux-x64.tar.gz",
        "blood-bindgen-macos-arm64.tar.gz",
        "blood-bindgen-windows-x64.zip",
        "blood_bridge.h",
    }
    found = {p.name for p in dist.iterdir() if p.is_file()}
    missing = sorted(expected - found)
    if missing:
        raise SystemExit(f"Missing release artifacts in {dist}: {missing}")
    unexpected = sorted(found - expected)
    if unexpected:
        raise SystemExit(f"Unexpected release artifacts in {dist}: {unexpected}")

    header = (dist / "blood_bridge.h").read_text(encoding="utf-8")
    if "blood_bridge_run_background" not in header:
        raise SystemExit("blood_bridge.h lacks the exports for background calls")

    for name in ("LICENSE", "NOTICE"):
        shutil.copyfile(ROOT / name, dist / name)

    lines = []
    for p in sorted(dist.iterdir()):
        if not p.is_file() or p.stat().st_size == 0:
            raise SystemExit(f"Invalid artifact: {p.name}")
        lines.append(f"{sha256(p.read_bytes()).hexdigest()}  {p.name}")
    (dist / "SHA256SUMS.txt").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")

    args.notes_out.write_text(build_release_notes(version), encoding="utf-8", newline="\n")
    print(f"OK: staged {len(lines)} release artifacts and SHA256SUMS.txt for v{version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
