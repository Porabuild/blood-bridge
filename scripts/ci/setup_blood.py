#!/usr/bin/env python3
"""Stage pinned SHA-256-verified Blood 0.0.25 (and optional wgpu-native) on GitHub-hosted CI."""

from __future__ import annotations

import argparse
import os
import platform
import shutil
import subprocess as sp
import tarfile
import time
import zipfile
from hashlib import sha256
from pathlib import Path
from urllib.request import urlopen

BLOOD = "0.0.25"
WGPU = "29.0.1.1"
WGPU_FILES = (
    ("webgpu.h", "include/webgpu/webgpu.h", 0o644),
    ("wgpu.h", "include/webgpu/wgpu.h", 0o644),
    ("libwgpu_native.so", "lib/libwgpu_native.so", 0o755),
)
DIGESTS = {
    "blood-0.0.25-linux-arm64.tar.gz": "68a0dd09f4386ee8a39c4120857e015fc94afa1830ca98341bb7a0fb294b2249",
    "blood-0.0.25-linux-x86_64.tar.gz": "0c5e90877eda2a174500dbe02f37b35b0c5e771a7e60919b3eb42cb517fd7e84",
    "blood-0.0.25-macos-arm64.tar.gz": "d480f13c805a11a829297fd5dcc9cb0cef71fbcbbacae87725dd3edaabdbe566",
    "blood-0.0.25-windows-x86_64.zip": "5a1b0c39c73243f5371d05e60f9f9880255f1d8e3b5069a86c4c77f4bf81b914",
    "wgpu-linux-aarch64-release.zip": "015fcdf1dbae82e614a783cc38017e5399ae0927a889fe9b69c9b664bc61b47a",
    "wgpu-linux-x86_64-release.zip": "95a4d90c071005a98d03eab348beaa6b07e16eb00d1dcdb9f8348f75eb97ec5a",
}


def download(root: Path, repo: str, version: str, name: str, dest: Path) -> None:
    url = f"https://github.com/{repo}/releases/download/v{version}/{name}"
    archive = root / name
    for attempt in range(3):
        try:
            with urlopen(url, timeout=90) as response, archive.open("wb") as out:
                shutil.copyfileobj(response, out)
            break
        except OSError:
            if attempt == 2:
                raise
            time.sleep(2**attempt)
    actual = sha256(archive.read_bytes()).hexdigest()
    if actual != DIGESTS[name]:
        raise RuntimeError(f"SHA-256 mismatch for {name}: expected {DIGESTS[name]}, got {actual}")
    dest.mkdir(parents=True, exist_ok=True)
    if name.endswith(".zip"):
        with zipfile.ZipFile(archive) as files:
            files.extractall(dest)
    else:
        with tarfile.open(archive) as files:
            files.extractall(dest, filter="data")
    print(f"{name} verified")


def setup_linux_wgpu(root: Path, arch: str) -> dict[str, str]:
    archive_name = f"wgpu-linux-{arch}-release.zip"
    gpu = root / "wgpu"
    download(root, "gfx-rs/wgpu-native", WGPU, archive_name, gpu)
    for name, rel_dest, mode in WGPU_FILES:
        (source,) = gpu.rglob(name)
        sp.run(["sudo", "install", f"-Dm{mode:o}", source, f"/usr/local/{rel_dest}"], check=True)
    sp.run(["sudo", "ldconfig"], check=True)
    return {"BLOOD_CC": "clang-19"}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--with-wgpu", action="store_true", help="Install wgpu-native on Linux")
    args = parser.parse_args()

    root = Path(os.environ["RUNNER_TEMP"]) / "blood-bridge-ci"
    root.mkdir(exist_ok=True)
    tool = root / "compiler"
    system = {"Linux": "linux", "Windows": "windows", "Darwin": "macos"}[platform.system()]
    arch = {"arm64": "arm64", "aarch64": "arm64", "amd64": "x86_64", "x86_64": "x86_64"}[
        platform.machine().lower()
    ]
    ext = "zip" if system == "windows" else "tar.gz"
    download(root, "anomalyco/blood", BLOOD, f"blood-{BLOOD}-{system}-{arch}.{ext}", tool)

    env = {
        "BLOOD_DB": str(root / "db"),
        "BLOOD_PKG_CACHE": str(root / "pkgs"),
        "BLOOD_JOBS": "2",
        "BLOOD_THREADS": "2",
        "BLOOD_NO_VERDICT_CACHE": "1",
        "PYTHONUTF8": "1",
        "GIT_TERMINAL_PROMPT": "0",
    }
    paths = [tool]
    if system == "linux" and args.with_wgpu:
        wgpu_arch = "aarch64" if arch == "arm64" else "x86_64"
        env.update(setup_linux_wgpu(root, wgpu_arch))
        paths.insert(0, Path("/usr/lib/llvm-19/bin"))
    elif system == "windows":
        paths = [tool / "bin", Path("C:/Program Files/LLVM/bin")]
        env["BLOOD_CC"] = str(paths[1] / "clang.exe")
    elif system == "macos":
        env["BLOOD_CC"] = sp.check_output(["xcrun", "--find", "clang"], text=True).strip()

    with Path(os.environ["GITHUB_ENV"]).open("a", encoding="utf-8") as out:
        for key, value in env.items():
            print(f"{key}={value}", file=out)
    with Path(os.environ["GITHUB_PATH"]).open("a", encoding="utf-8") as out:
        for folder in paths:
            print(folder, file=out)


if __name__ == "__main__":
    main()
