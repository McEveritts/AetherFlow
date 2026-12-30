import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[1]
GUARD = ROOT / "scripts/agent_guard.py"

spec = importlib.util.spec_from_file_location("agent_guard", GUARD)
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)


class GuardCase(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="af-guard-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        # What cargo, npm and git leave in a checkout that was built.
        for folder in ("backend-rs/crates", "backend-rs/target/debug", "docs/target", "node_modules/pkg", ".git/objects"):
            (self.root / folder).mkdir(parents=True)
        (self.root / "backend-rs/target/.rustc_info.json").write_text("{}")
        patch = mock.patch.object(guard, "PGREP_FINDS_PARENTS", True)
        patch.start()
        self.addCleanup(patch.stop)

    def assert_refused(self, expected, *commands, own_shell=True):
        for command in commands:
            with self.subTest(command=command):
                self.assertIn(expected, guard.decide(command, str(self.root), own_shell) or "no opinion")

    def assert_silent(self, *commands, own_shell=True):
        for command in commands:
            with self.subTest(command=command):
                self.assertIsNone(guard.decide(command, str(self.root), own_shell) or None)


class RecursiveGrepTests(GuardCase):
    def test_names_what_to_add(self):
        self.assert_refused("add --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target.", "grep -rn x .")
        self.assert_refused("add --exclude-dir=target.",
                            "grep -rn 'a|b' backend-rs/ docs 2>/dev/null | head -5",
                            "cd backend-rs && grep x -A 3 -nR",
                            "(cd docs && ls); if grep --recursive -e x backend-rs; then echo yes; fi",
                            "grep -r --exclude-dir={node_modules,.git} x .",
                            f"cd \"$SOMEWHERE\"; ls\ngrep -rn '#x' {self.root}/backend-rs")

    def test_leaves_these_alone(self):
        self.assert_silent(
            "grep -n x docs/a.md",                            # not recursive
            "grep -n -e -r docs/a.md",                        # -r is the pattern
            "grep -rn x backend-rs/crates docs",              # docs/target is not build output
            "grep -rn x backend-rs/target/debug",             # searched on purpose
            "grep -rn --exclude-dir='targ*' --exclude-dir node_modules --exclude-dir=.git x .",
            "git grep -rn x",
            "echo 'grep -rn x .'",
            "ssh host grep -rn x .",
            "grep -rn x \"$SOMEWHERE\"",                      # only the shell knows where
            "grep -rn x $(git ls-files)",
            "cd \"$SOMEWHERE\" && grep -rn x .",
            "(cd backend-rs && ls); cd docs && grep -rn x .",
            "grep -rn '|' docs",
            "grep -rn x docs  # not .",
            "cat > run.sh <<EOF\ngrep -rn x .\nEOF",
        )

    def test_a_linked_folder_is_not_read(self):
        (self.root / "frontend-rs").mkdir()
        (self.root / "frontend-rs/target").symlink_to(self.root / "backend-rs/target")
        self.assert_silent("grep -rn x frontend-rs")


class WaitLoopTests(GuardCase):
    LOOP = "until ! pgrep -f 'cargo test' >/dev/null; do sleep 5; done; tail log"

    def test_refuses_a_loop_that_finds_itself(self):
        self.assert_refused("'cargo test' is part of its command line", self.LOOP)
        self.assert_refused("never end",
                            "while pgrep -f \"build.sh .*fast\" > /dev/null\ndo\n  sleep 5\ndone",
                            "until [ -s out.json ] && ! pgrep -af 'node probe.mjs'; do sleep 2; done")

    def test_leaves_these_alone(self):
        self.assert_silent(
            "until grep -q done log || ! pgrep -f build.sh; do sleep 5; done",  # ends with `done`
            "while pgrep -f build.sh && test -e lock; do sleep 5; done",
            "while pgrep -f build.sh; do sleep 5; test -e stop && break; done",
            "until ! pgrep -f '[c]argo test'; do sleep 5; done",                # does not match itself
            "until ! pgrep -x cargo; do sleep 5; done",
            "while pgrep -f \"$PATTERN\"; do sleep 5; done",
            "while kill -0 \"$(cat job.pid)\"; do sleep 2; done; pgrep -f x",
            "cat > wait.sh <<'EOF'\nwhile pgrep -f build.sh; do sleep 5; done\nEOF",
        )
        self.assert_silent(self.LOOP, own_shell=False)  # typed into a terminal
        with mock.patch.object(guard, "PGREP_FINDS_PARENTS", False):
            self.assert_silent(self.LOOP)


class HookTests(GuardCase):
    """Run the committed hook commands as the tools do."""

    def run_hook(self, request, cwd=None, project=ROOT, **env):
        data = request if isinstance(request, bytes) else json.dumps(request).encode()
        if b"toolCall" in data:
            settings, folder = json.loads((ROOT / ".agents/hooks.json").read_text())["agent-guard"], ROOT / ".agents"
        else:
            settings, folder = json.loads((ROOT / ".claude/settings.json").read_text())["hooks"], self.root
        done = subprocess.run(["sh", "-c", settings["PreToolUse"][0]["hooks"][0]["command"]], input=data,
                              capture_output=True, cwd=cwd or folder, timeout=60,
                              env={**os.environ, "AGENT_GUARD": "", "CLAUDE_PROJECT_DIR": str(project), **env})
        self.assertEqual((done.returncode, done.stderr), (0, b""))
        return json.loads(done.stdout) if done.stdout else None

    def claude(self, command, tool="Bash"):
        return {"tool_name": tool, "cwd": str(self.root), "tool_input": {"command": command}}

    def antigravity(self, command, name="run_command"):
        return {"toolCall": {"name": name, "args": {"CommandLine": command}}, "cwd": str(self.root)}

    def test_claude(self):
        output = self.run_hook(self.claude("grep -rn x ."))["hookSpecificOutput"]
        self.assertEqual((output["hookEventName"], output["permissionDecision"]), ("PreToolUse", "deny"))
        self.assertIn("--exclude-dir=target", output["permissionDecisionReason"])

    def test_antigravity(self):
        reply = self.run_hook(self.antigravity("grep -rn 'a\\tb %s' . && ls"))
        self.assertEqual(reply["decision"], "deny")
        self.assertIn("--exclude-dir=target", reply["reason"])

    def test_no_opinion_is_no_output(self):
        # Never an approval, which would skip a question. Antigravity refuses the command when it reads {}.
        for request in (
            self.claude("ls"), self.claude("grep x y; rm -rf docs"), self.claude("grep -rn x .", tool="Read"),
            self.antigravity("ls"), self.antigravity("grep x y; rm -rf docs"), self.antigravity("grep -rn x .", "view_file"),
            [], None, "grep -r", {"tool_name": "Bash", "tool_input": {"command": 7}, "grep": "-r"},
            {"toolCall": {"name": "run_command", "args": None}, "grep": "-r"},
            b"", b"grep -r {", b"\xff\xfegrep -r", self.claude("grep -rn 'x ."), self.claude("grep -rn --unknown x ."),
            self.claude("grep -rn x . ;" + "a" * guard.MAX_COMMAND),
        ):
            with self.subTest(request=str(request)[:80]):
                self.assertIsNone(self.run_hook(request))

    def test_says_nothing_when_it_is_off_or_broken(self):
        (self.root / ".agents").mkdir()
        (self.root / "scripts").mkdir()
        (self.root / "bin").mkdir()
        for tool in ("sh", "cat"):
            (self.root / "bin" / tool).symlink_to(shutil.which(tool))
        here = {"cwd": self.root / ".agents", "project": self.root}
        for slow in (self.claude("grep -rn x ."), self.antigravity("grep -rn x .")):
            with self.subTest(request=slow):
                self.assertIsNotNone(self.run_hook(slow))
                self.assertIsNone(self.run_hook(slow, AGENT_GUARD="off"))
                self.assertIsNone(self.run_hook(slow, PATH=str(self.root / "bin")), "without python3")
                self.assertIsNone(self.run_hook(slow, **here), "without the script")
                (self.root / "scripts/agent_guard.py").write_text("raise RuntimeError('broken')\n")
                self.assertIsNone(self.run_hook(slow, **here), "with a script that crashes")
                (self.root / "scripts/agent_guard.py").unlink()

    def test_npx_never_waits_for_an_answer(self):
        self.assertIn("yes=false", (ROOT / ".npmrc").read_text().splitlines())


if __name__ == "__main__":
    unittest.main()
