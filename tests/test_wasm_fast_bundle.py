"""The quick bundle for local work must stay apart from the release bundle."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
MARKER = "fast-bundle.txt"


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "requires shell tools")
class FastBundleTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="af-wasm-fast-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)

    def write_tool(self, name, source):
        path = self.root / "tools/bin" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source)
        path.chmod(0o755)

    def test_only_fast_changes_the_profile_and_skips_compression(self):
        (self.root / "scripts").mkdir()
        (self.root / "frontend-rs").mkdir()
        script = self.root / "scripts/build_wasm_frontend.sh"
        shutil.copyfile(ROOT / "scripts/build_wasm_frontend.sh", script)
        (self.root / "scripts/finalize_wasm_assets.py").write_text("pass\n")
        log = self.root / "commands.log"
        self.write_tool("trunk", f"""#!/bin/sh
echo "trunk $* fast=${{AF_WASM_FAST:-}} flags=${{RUSTFLAGS:-}} threads=${{RAYON_NUM_THREADS:-}}" >> '{log}'
mkdir -p dist
""")
        self.write_tool("cargo", f"#!/bin/sh\necho \"cargo $1\" >> '{log}'\n")
        environment = {key: value for key, value in os.environ.items()
                       if key not in {"RUSTFLAGS", "RAYON_NUM_THREADS"}}
        environment["WASM_TOOL_DIR"] = str(self.root / "tools")
        # A stray AF_WASM_FAST must not turn a normal build into a fast one.
        environment["AF_WASM_FAST"] = "1"

        def build(*options):
            log.unlink(missing_ok=True)
            return subprocess.run(["bash", str(script), *options], env=environment,
                                  capture_output=True, text=True, timeout=30)

        for options, expected in (
            ([], ["trunk build --release fast= flags= threads=", "cargo run"]),
            (["--fast"], ["trunk build --release=false --cargo-profile wasm-fast"
                          " fast=1 flags= --cfg erase_components threads=1"]),
        ):
            with self.subTest(options=options):
                result = build(*options)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(log.read_text().splitlines(), expected)
        result = build("--quick")
        self.assertEqual(result.returncode, 2)
        self.assertIn("usage:", result.stderr)
        self.assertFalse(log.exists())

    def fast_dist(self):
        dist = self.root / "dist"
        dist.mkdir()
        for name in ("index.html", "af-web-app_bg-0123.wasm", "af-web-app_bg-0123.wasm.br", MARKER):
            (dist / name).write_text("content")
        return dist

    def test_the_size_check_refuses_a_fast_bundle(self):
        dist = self.fast_dist()
        for options in ((), ("--report-only",)):
            with self.subTest(options=options):
                result = subprocess.run([sys.executable, str(ROOT / "scripts/check_wasm_size.py"), *options, str(dist)],
                                        capture_output=True, text=True, timeout=30)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("without --fast", result.stderr)

    def test_release_packaging_refuses_a_fast_bundle(self):
        dist = self.fast_dist()
        output = self.root / "gold"
        result = subprocess.run(["bash", str(ROOT / "scripts/build_gold.sh")],
                                env={**os.environ, "BUILD_FRONTEND": "0", "SKIP_CARGO_BUILD": "1", "RUN_TESTS": "0",
                                     "PACKAGE_RELEASE": "1", "FRONTEND_DIST_DIR": str(dist), "OUTPUT_DIR": str(output)},
                                capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("quick local bundle", result.stderr)
        self.assertFalse(list(output.glob("*.tar.gz")))


if __name__ == "__main__":
    unittest.main()
