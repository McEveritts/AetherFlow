"""Exercise pinned tool discovery and release/frontend build contracts offline."""
import importlib.util
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
VERSIONS = {
    "trunk": "trunk 0.22.1",
    "wasm-bindgen": "wasm-bindgen 0.2.130",
    "wasm-opt": "wasm-opt version 133",
    "tailwindcss": "tailwindcss v4.3.5",
}


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "requires shell tools")
class WasmBuildPipelineTests(unittest.TestCase):


    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="af-wasm-pipeline-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.bin = self.root / "tools/bin"
        self.bin.mkdir(parents=True)
        self.fixtures = self.root / "fixtures"
        self.fixtures.mkdir()
        self.environment = os.environ.copy()
        self.environment.pop("RUSTUP_TOOLCHAIN", None)
        self.environment.update({
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "WASM_TOOL_DIR": str(self.bin.parent),
            "TEST_DOWNLOAD_LOG": str(self.root / "downloads.log"),
            "TEST_VERSION_LOG": str(self.root / "versions.log"),
            "TEST_RUSTUP_LOG": str(self.root / "rustup.log"),
            "TEST_CHECKSUM_LOG": str(self.root / "checksums.log"),
            "TEST_FIXTURES": str(self.fixtures),
            "TEST_INSTALLED_TARGETS": "wasm32-unknown-unknown",
            "CARGO_TARGET_DIR": "/tmp/af-bs1-target",
        })
        self.write_tool("uname", '#!/bin/sh\ncase "$1" in -s) echo Linux ;; -m) echo "${TEST_ARCH:-x86_64}" ;; esac\n')
        self.write_tool("cargo", "#!/bin/sh\nexit 0\n")
        self.write_tool("rustup", '''#!/bin/sh
printf '%s\n' "$*" >> "$TEST_RUSTUP_LOG"
if [ "$*" = 'target list --installed' ]; then
    printf 'x86_64-unknown-linux-gnu\n%s\n' "$TEST_INSTALLED_TARGETS"
fi
''')
        # Network and checksum I/O are isolated; archive extraction and installation
        # use the actual shell tools against locally generated executable fixtures.
        self.write_tool("curl", '''#!/usr/bin/python3
import os
from pathlib import Path
import shutil
import sys
args = sys.argv[1:]
url = args[-1]
destination = args[args.index('--output') + 1]
with Path(os.environ['TEST_DOWNLOAD_LOG']).open('a') as log:
    log.write(url + '\\n')
if '/trunk-' in url:
    fixture = 'trunk.tar.gz'
elif '/wasm-bindgen-' in url:
    fixture = 'bindgen.tar.gz'
elif '/binaryen-' in url:
    fixture = 'binaryen.tar.gz'
elif url.endswith('/rustup-init'):
    fixture = 'rustup-init'
else:
    fixture = 'tailwindcss'
shutil.copyfile(Path(os.environ['TEST_FIXTURES']) / fixture, destination)
''')
        self.write_tool("sha256sum", '#!/bin/sh\ncat >> "$TEST_CHECKSUM_LOG"\n')
        for tool, version in VERSIONS.items():
            self.write_tool(tool, self.version_script(tool, version))

    def write_tool(self, name, source):
        path = self.bin / name
        path.write_text(source)
        path.chmod(0o755)

    @staticmethod
    def version_script(tool, version):
        return (f'#!/bin/sh\nprintf "%s\\n" "{tool} $*" >> "$TEST_VERSION_LOG"\n'
                f'printf "%s\\n" "{version}"\n')

    def archive(self, name, members):
        with tarfile.open(self.fixtures / name, "w:gz") as archive:
            for path, source in members.items():
                data = source.encode()
                info = tarfile.TarInfo(path)
                info.size = len(data)
                info.mode = 0o755
                archive.addfile(info, io.BytesIO(data))

    def prepare_archives(self, arch):
        triple = "x86_64-unknown-linux-musl" if arch == "x86_64" else "aarch64-unknown-linux-gnu"
        self.archive("trunk.tar.gz", {"trunk": self.version_script("trunk", VERSIONS["trunk"])})
        self.archive("bindgen.tar.gz", {
            f"wasm-bindgen-0.2.130-{triple}/wasm-bindgen":
                self.version_script("wasm-bindgen", VERSIONS["wasm-bindgen"]),
        })
        self.archive("binaryen.tar.gz", {
            "binaryen-version_133/bin/wasm-opt": self.version_script("wasm-opt", VERSIONS["wasm-opt"]),
            "binaryen-version_133/lib/libbinaryen.so": "test shared library",
        })
        (self.fixtures / "tailwindcss").write_text(self.version_script("tailwindcss", VERSIONS["tailwindcss"]))

    def install(self, *arguments):
        return subprocess.run(["bash", str(ROOT / "scripts/install_wasm_build_tools.sh"),
                               "--ensure", *arguments], env=self.environment,
                              capture_output=True, text=True, timeout=30)


    def test_each_mismatched_version_is_replaced_with_its_pin(self):
        self.prepare_archives("x86_64")
        for tool in VERSIONS:
            with self.subTest(tool=tool):
                (self.root / "downloads.log").unlink(missing_ok=True)
                self.write_tool(tool, self.version_script(tool, f"{tool} obsolete"))
                result = self.install()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(len((self.root / "downloads.log").read_text().splitlines()), 1)
                version = subprocess.check_output([str(self.bin / tool), "--version"],
                                                  env=self.environment, text=True).strip()
                self.assertEqual(version, VERSIONS[tool])

    def test_a_kept_tool_that_prints_its_version_in_color_is_not_downloaded_again(self):
        # Tailwind does this whenever CI is set, unless NO_COLOR is set as well.
        self.environment.pop("NO_COLOR", None)
        self.write_tool("tailwindcss", """#!/bin/sh
if [ -n "$NO_COLOR" ]; then echo 'tailwindcss v4.3.5'; else printf 'tailwindcss \\033[34mv4.3.5\\033[39m\\n'; fi
""")
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.root / "downloads.log").exists())


    def test_stage_copies_external_assets_to_the_neutral_directory(self):
        (self.root / "scripts").mkdir()
        (self.root / "frontend-rs").mkdir()
        shutil.copyfile(ROOT / "scripts/build_wasm_frontend.sh", self.root / "scripts/build_wasm_frontend.sh")
        (self.root / "scripts/finalize_wasm_assets.py").write_text("pass\n")
        self.write_tool("trunk", '''#!/bin/sh
mkdir -p dist/locales
printf '<html>app</html>' > dist/index.html
printf 'wasm' > dist/app.wasm
printf 'locale' > dist/locales/en.json.gz
''')
        self.write_tool("cargo", "#!/bin/sh\nexit 0\n")
        primary = self.root / "web/dist"
        legacy = self.root / "backend/web/dist"
        primary.mkdir(parents=True)
        (primary / "obsolete.js").write_text("old")
        result = subprocess.run(["bash", str(self.root / "scripts/build_wasm_frontend.sh"), "--stage"],
                                env=self.environment, capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((primary / "app.wasm").read_bytes(), b"wasm")
        self.assertEqual((primary / "locales/en.json.gz").read_text(), "locale")
        self.assertFalse((primary / "obsolete.js").exists())
        self.assertFalse(legacy.exists())
        # Selecting Trunk's output preserves it. Reject overlapping destinations before cleanup.
        source = self.root / "frontend-rs/dist"
        descendant = source / "existing-stage"
        descendant.mkdir()
        sentinel = descendant / "keep-me"
        sentinel.write_text("existing output")
        for destination, expected_status in ((source, 0), (source.parent, 2), (descendant, 2)):
            with self.subTest(destination=destination):
                result = subprocess.run(
                    ["bash", str(self.root / "scripts/build_wasm_frontend.sh"), "--stage"],
                    env={**self.environment, "FRONTEND_DIST_DIR": str(destination)},
                    capture_output=True, text=True, timeout=30,
                )
                self.assertEqual(result.returncode, expected_status, result.stderr)
                self.assertEqual((source / "app.wasm").read_bytes(), b"wasm")
                self.assertEqual(sentinel.read_text(), "existing output")
                self.assertTrue((self.root / "scripts/build_wasm_frontend.sh").is_file())


class WasmSizeLimitTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        spec = importlib.util.spec_from_file_location("check_wasm_size", ROOT / "scripts/check_wasm_size.py")
        cls.check = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.check)

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="af-wasm-size-")
        self.addCleanup(temporary.cleanup)
        self.dist = Path(temporary.name)

    def build(self, raw, brotli):
        """A build output of the given sizes, without writing the bytes."""
        for name, size in (("af-web-app_bg-0123.wasm", raw), ("af-web-app_bg-0123.wasm.br", brotli)):
            with (self.dist / name).open("wb") as output:
                output.truncate(size)
        (self.dist / "af-web-worker_bg-4567.wasm").write_bytes(b"worker")

    def run_check(self, *options):
        return subprocess.run([sys.executable, str(ROOT / "scripts/check_wasm_size.py"), *options, str(self.dist)],
                              capture_output=True, text=True, timeout=30)

    def test_growth_up_to_the_limit_passes(self):
        self.build(self.check.limit_for(self.check.RECORDED_RAW_BYTES),
                   self.check.limit_for(self.check.RECORDED_BROTLI_BYTES))
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_either_size_over_the_limit_fails_and_says_how_to_raise_it(self):
        recorded = {"raw": self.check.RECORDED_RAW_BYTES, "Brotli": self.check.RECORDED_BROTLI_BYTES}
        for name in recorded:
            with self.subTest(size=name):
                sizes = dict(recorded)
                sizes[name] = self.check.limit_for(recorded[name]) + 1
                self.build(sizes["raw"], sizes["Brotli"])
                result = self.run_check()
                self.assertEqual(result.returncode, 1)
                self.assertIn(f"{sizes[name]:,} bytes {name}", result.stderr)
                self.assertIn(f"{self.check.limit_for(recorded[name]):,}", result.stderr)
                self.assertIn(f"RECORDED_RAW_BYTES = {sizes['raw']:_}", result.stderr)
                self.assertIn(f"RECORDED_BROTLI_BYTES = {sizes['Brotli']:_}", result.stderr)

    def test_other_builds_only_report_their_size(self):
        self.build(self.check.RECORDED_RAW_BYTES * 2, self.check.RECORDED_BROTLI_BYTES * 2)
        result = self.run_check("--report-only")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"{self.check.RECORDED_RAW_BYTES * 2:,} bytes raw", result.stdout)

    def test_a_build_without_the_app_or_its_compressed_copy_fails(self):
        for options in ((), ("--report-only",)):
            with self.subTest(options=options):
                self.assertNotEqual(self.run_check(*options).returncode, 0)
        self.build(1, 1)
        (self.dist / "af-web-app_bg-0123.wasm.br").unlink()
        self.assertIn(".br is missing", self.run_check().stderr)

    def test_only_the_release_build_enforces_the_limit(self):
        enforced = "python3 scripts/check_wasm_size.py web/dist"
        reported = "python3 scripts/check_wasm_size.py --report-only web/dist"
        self.assertIn(enforced, (ROOT / ".github/workflows/release.yml").read_text())
        for pipeline in (".github/workflows/ci.yml", ".gitea/workflows/ci.yml"):
            source = (ROOT / pipeline).read_text()
            self.assertIn(reported, source, pipeline)
            self.assertNotIn(enforced, source, pipeline)


if __name__ == "__main__":
    unittest.main()
