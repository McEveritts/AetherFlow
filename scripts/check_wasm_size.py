#!/usr/bin/env python3
"""Fail a release build whose app WASM is well above the recorded size.

  python3 scripts/check_wasm_size.py web/dist                 # release build: enforce the limit
  python3 scripts/check_wasm_size.py --report-only web/dist   # any other build: print the size

Only a build made like a release can be held to the limit: full LTO and Brotli quality 11.
Merge request builds turn LTO off and use Brotli quality 6, so they only report their size.
"""

import argparse
from pathlib import Path
import sys

# To raise the limit on purpose, copy the sizes this script printed for the release build into
# these three values and say in the merge request what the extra bytes are for.
RECORDED_FROM = "a local release-style build of feat/shared-types-streaming"
RECORDED_RAW_BYTES = 12_855_152
RECORDED_BROTLI_BYTES = 3_060_173

ALLOWED_GROWTH_PERCENT = 5
APP_GLOB = "af-web-app_bg*.wasm"


def limit_for(recorded: int) -> int:
    return recorded * (100 + ALLOWED_GROWTH_PERCENT) // 100


def app_sizes(dist: Path) -> tuple[int, int]:
    """Raw and Brotli size of the one app module in a finished build."""
    modules = sorted(dist.glob(APP_GLOB))
    if len(modules) != 1:
        raise SystemExit(f"error: expected one {APP_GLOB} in {dist}, found {len(modules)}")
    compressed = modules[0].with_name(modules[0].name + ".br")
    if not compressed.is_file():
        raise SystemExit(f"error: {compressed} is missing; run scripts/build_wasm_frontend.sh first")
    return modules[0].stat().st_size, compressed.stat().st_size


def main(arguments: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Check the size of the app WASM in a finished build.")
    parser.add_argument("dist", type=Path, help="build output, such as web/dist")
    parser.add_argument("--report-only", action="store_true", help="print the size and never fail on it")
    options = parser.parse_args(arguments)

    if (options.dist / "fast-bundle.txt").exists():
        raise SystemExit(f"error: {options.dist} is a quick local bundle; build it again without --fast")
    raw, brotli = app_sizes(options.dist)
    print(f"af-web-app WASM: {raw:,} bytes raw, {brotli:,} bytes Brotli")
    if options.report_only:
        print("Size limit not checked: this build is not made like a release.")
        return 0

    over = [
        f"error: the app WASM is {size:,} bytes {name}, over the limit of {limit_for(recorded):,} "
        f"({ALLOWED_GROWTH_PERCENT}% above the {recorded:,} recorded for {RECORDED_FROM})."
        for name, size, recorded in (
            ("raw", raw, RECORDED_RAW_BYTES),
            ("Brotli", brotli, RECORDED_BROTLI_BYTES),
        )
        if size > limit_for(recorded)
    ]
    if over:
        print(*over, sep="\n", file=sys.stderr)
        print(
            "Look for a new dependency or a large generated type first. If the growth is intended, "
            f"set RECORDED_FROM, RECORDED_RAW_BYTES = {raw:_} and RECORDED_BROTLI_BYTES = {brotli:_} "
            "in scripts/check_wasm_size.py, and say why in the merge request.",
            file=sys.stderr,
        )
        return 1
    print(f"Within the limit of {limit_for(RECORDED_RAW_BYTES):,} raw and "
          f"{limit_for(RECORDED_BROTLI_BYTES):,} Brotli.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
