"""Picture tools in scripts/docs: command lines and failed pictures. No browser is started."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


TOOLS = Path(__file__).resolve().parents[1] / "scripts/docs"
NODE = os.environ.get("NODE", shutil.which("node") or "node")


def run(tool, *arguments):
    return subprocess.run([NODE, str(TOOLS / tool), *arguments], capture_output=True, text=True, timeout=60)


def run_module(script, **env):
    """Run JavaScript that imports capture_screenshots.mjs from process.env.TOOL."""
    return subprocess.run(
        [NODE, "--input-type=module", "--eval", script],
        env={**os.environ, "TOOL": (TOOLS / "capture_screenshots.mjs").as_uri(), **env},
        capture_output=True, text=True, timeout=60,
    )


class CaptureToolTests(unittest.TestCase):
    def test_help_lists_every_option(self):
        for tool in ("capture_screenshots.mjs", "capture_guides.mjs"):
            with self.subTest(tool=tool):
                result = run(tool, "--help")
                self.assertEqual((0, ""), (result.returncode, result.stderr))
                options = [line.split("'")[1] for line in (TOOLS / tool).read_text(encoding="utf-8").splitlines()
                           if "if (arg === '--" in line]
                self.assertGreater(len(options), 5)
                for option in options:
                    self.assertIn(f"\n  {option} ", result.stdout)

    def test_a_wrong_command_line_fails_with_one_line(self):
        cases = {
            "Unknown option --tab.": ("capture_screenshots.mjs", "--tab", "overview"),
            "--tabs needs a value.": ("capture_screenshots.mjs", "--tabs"),
            "Unknown view nowhere. Valid names: overview,": ("capture_screenshots.mjs", "--tabs", "overview,nowhere"),
            'Invalid --size "390".': ("capture_screenshots.mjs", "--size", "390"),
            'Invalid --jobs "0".': ("capture_screenshots.mjs", "--jobs", "0"),
            'Invalid --theme "blue".': ("capture_screenshots.mjs", "--theme", "blue"),
            "Unknown guide nowhere. Valid guides: quickstart,": ("capture_guides.mjs", "--guides", "nowhere"),
        }
        for message, command in cases.items():
            with self.subTest(command=command):
                result = run(*command)
                self.assertEqual((1, "", 1), (result.returncode, result.stdout, result.stderr.count("\n")), result.stderr)
                self.assertTrue(result.stderr.startswith(message), result.stderr)

    def test_a_failed_picture_gets_one_more_try_and_stops_no_other(self):
        script = """
            const { runAll } = await import(process.env.TOOL);
            const order = [];
            const failures = await runAll(['good', 'busy', 'broken'].map((name) => ({ name })), 1, async ({ name }) => {
              order.push(name);
              if (name === 'broken' || (name === 'busy' && order.length < 4)) throw new Error('timeout');
            }, 2);
            console.log(JSON.stringify({ order, failures }));
        """
        result = run_module(script)
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertEqual(
            {"order": ["good", "busy", "broken", "busy", "broken"], "failures": ["broken: timeout"]},
            json.loads(result.stdout),
        )

    def test_a_try_that_takes_too_long_ends_before_the_next_one(self):
        # A stand-in for the browser: the page waits forever, until its context is closed.
        script = """
            const { buildFixtures, openPage, runAll } = await import(process.env.TOOL);
            const alive = setInterval(() => {}, 1000);
            const events = [];
            const browser = {
              newContext: async () => {
                let stop;
                const closed = new Promise((_, reject) => { stop = reject; });
                closed.catch(() => {});
                const page = new Proxy({}, {
                  get: (_, name) => (name === 'then' ? undefined : async () => (name === 'waitForever' ? closed : undefined)),
                });
                return { newPage: async () => page, close: async ({ reason } = {}) => stop(new Error(reason)) };
              },
            };
            const failures = await runAll([{ name: 'slow' }], 1, async () => {
              events.push('start');
              const { context, page } = await openPage(browser, buildFixtures(), { limitMs: 50, log: {} });
              try {
                await page.waitForever();
              } finally {
                await context.close();
                events.push('end');
              }
            }, 2);
            clearInterval(alive);
            console.log(JSON.stringify({ events, failures }));
        """
        result = run_module(script)
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertEqual(
            {"events": ["start", "end", "start", "end"], "failures": ["slow: not finished after 0.05 s"]},
            json.loads(result.stdout),
        )

    def test_a_picture_stays_when_it_cannot_be_made_smaller(self):
        with tempfile.TemporaryDirectory(prefix="af-pictures-") as temporary:
            folder = Path(temporary)
            (folder / "view.png").write_bytes(b"a finished picture")
            (folder / "sharp.cjs").write_text("""
                module.exports = () => ({ png() { return this; }, async toFile(file) {
                  require('node:fs').writeFileSync(file, 'half');
                  throw new Error('no memory');
                } });
            """)
            result = run_module(
                "const { optimizePng } = await import(process.env.TOOL); console.log(await optimizePng(process.env.PICTURE));",
                PATH=str(folder), SHARP_MODULE_PATH=str(folder / "sharp.cjs"), PICTURE=str(folder / "view.png"),
            )
            self.assertEqual((0, "none\n"), (result.returncode, result.stdout), result.stderr)
            self.assertIn("view.png is not made smaller: no memory", result.stderr)
            self.assertEqual(b"a finished picture", (folder / "view.png").read_bytes())
            self.assertEqual(["sharp.cjs", "view.png"], sorted(path.name for path in folder.iterdir()))


if __name__ == "__main__":
    unittest.main()
