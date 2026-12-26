#!/usr/bin/env python3
"""Reuse the WASM bundle an earlier build made from exactly the same files. Run from the repository root.

   ci_wasm_bundle.py restore web/dist   # exit 0: restored, exit 3: build it
   ci_wasm_bundle.py save web/dist

The browser jobs need a bundle even when a change leaves the frontend alone. The key covers every tracked
file that FRONTEND_CHECK_PATHS in .gitlab-ci.yml counts as a frontend input, .gitlab-ci.yml itself
included, and the environment variables below. With uncommitted changes to such a file, nothing is reused
or saved.
"""

import hashlib
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

KEEP = 20
NOT_FOUND = 3
ENVIRONMENT = ("CARGO_PROFILE_", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTUP_TOOLCHAIN", "AF_BROTLI_QUALITY")


def git(*arguments: str) -> list[str]:
    output = subprocess.run(["git", *arguments, "-z"], check=True, capture_output=True).stdout
    return [entry for entry in output.decode("utf-8", "surrogateescape").split("\0") if entry]


def bundle_key() -> str | None:
    """The key for this checkout, or None if a frontend input has uncommitted changes."""
    pattern = re.search(r"^  FRONTEND_CHECK_PATHS: '(.+)'$", Path(".gitlab-ci.yml").read_text(), re.M)[1]
    # GitLab matches with Ruby, where \z is the end of the string. Python calls that \Z.
    is_input = re.compile(pattern.replace(r"\z", r"\Z")).search
    if any(is_input(entry[3:]) for entry in git("status", "--porcelain", "--no-renames", "--untracked-files=all")):
        return None
    parts = [entry for entry in git("ls-files", "--stage") if is_input(entry.split("\t", 1)[1])]
    parts += sorted(f"{name}={value}" for name, value in os.environ.items() if name.startswith(ENVIRONMENT))
    return hashlib.sha256("\0".join(parts).encode("utf-8", "surrogateescape")).hexdigest()


def restore(stored: Path, target: Path) -> int:
    if not (stored / "index.html").is_file():
        print(f"No earlier bundle for these files ({stored.name[:12]}).")
        return NOT_FOUND
    os.utime(stored)
    shutil.copytree(stored, target, dirs_exist_ok=True)
    print(f"Reusing the bundle built earlier from the same files ({stored.name[:12]}).")
    return 0


def modified(path: Path) -> float:
    try:
        return path.stat().st_mtime
    except FileNotFoundError:  # another job removed it just now
        return 0


def save(stored: Path, target: Path) -> int:
    if not (target / "index.html").is_file():
        raise SystemExit(f"error: {target} holds no built frontend")
    # Copy under another name first, so a job that is cancelled here never leaves half a bundle.
    partial = stored.with_name(f".partial-{os.getpid()}-{stored.name}")
    shutil.copytree(target, partial)
    try:
        partial.rename(stored)
    except OSError:
        shutil.rmtree(partial)  # another job saved the same bundle first
    entries = sorted(stored.parent.iterdir(), key=modified, reverse=True)
    bundles = [path for path in entries if not path.name.startswith(".")]
    cancelled = [path for path in entries if path.name.startswith(".") and modified(path) < time.time() - 3600]
    for old in bundles[KEEP:] + cancelled:
        shutil.rmtree(old, ignore_errors=True)
    return 0


def main(arguments: list[str]) -> int:
    if len(arguments) != 2 or arguments[0] not in ("restore", "save"):
        raise SystemExit(__doc__)
    key = bundle_key()
    if key is None:
        print("The frontend has uncommitted changes, so its bundle is neither reused nor saved.")
        return NOT_FOUND if arguments[0] == "restore" else 0
    store = Path(os.environ.get("WASM_BUNDLE_DIR") or Path.home() / ".cache/aetherflow-wasm-bundles")
    return (restore if arguments[0] == "restore" else save)(store / key, Path(arguments[1]))


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
