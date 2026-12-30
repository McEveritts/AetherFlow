"""scripts/ci_wasm_bundle.py may only reuse a bundle that was built from the same files."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import ci_wasm_bundle as bundle  # noqa: E402


class WasmBundleReuseTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="af-wasm-bundle-")
        self.addCleanup(temporary.cleanup)
        self.addCleanup(os.chdir, os.getcwd())
        self.store = Path(temporary.name) / "store"
        patched = mock.patch.dict(os.environ, {"WASM_BUNDLE_DIR": str(self.store)})
        patched.start()
        self.addCleanup(patched.stop)
        repo = Path(temporary.name) / "repo"
        repo.mkdir()
        os.chdir(repo)
        self.git("init", "-q")
        self.write(".gitignore", "/web/dist/\n")
        self.write(".gitlab-ci.yml", (ROOT / ".gitlab-ci.yml").read_text(encoding="utf-8"))
        self.inputs = ("frontend-rs/app.rs", "backend-rs/crates/af-models/lib.rs", "scripts/build.sh", "new-file")
        for name in (*self.inputs, "backend-rs/crates/af-api/main.rs", "docs/guide.md"):
            self.write(name, "one")
        self.commit()

    def git(self, *arguments):
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *arguments],
                       check=True, capture_output=True)

    def commit(self):
        self.git("add", ".")
        self.git("commit", "-qm", "x", "--no-gpg-sign")

    def write(self, name, text):
        Path(name).parent.mkdir(parents=True, exist_ok=True)
        Path(name).write_text(text)

    def run_script(self, action):
        with mock.patch("builtins.print"):
            return bundle.main([action, "web/dist"])

    def test_only_a_frontend_input_changes_the_key(self):
        key = bundle.bundle_key()
        for name in ("docs/guide.md", "backend-rs/crates/af-api/main.rs"):
            self.write(name, "two")
            self.assertEqual(bundle.bundle_key(), key, name)
        self.commit()
        self.assertEqual(bundle.bundle_key(), key)
        with mock.patch.dict(os.environ, {"CARGO_PROFILE_RELEASE_LTO": "fat"}):
            self.assertNotEqual(bundle.bundle_key(), key)
        for name in (*self.inputs, "frontend-rs/untracked.rs"):
            self.write(name, "two")
            self.assertIsNone(bundle.bundle_key(), f"{name} is not committed")
            self.commit()
            self.assertNotIn(bundle.bundle_key(), (key, None), name)
            key = bundle.bundle_key()

    def test_a_saved_bundle_comes_back(self):
        self.assertEqual(self.run_script("restore"), bundle.NOT_FOUND)
        self.write("web/dist/.keep", "")
        with self.assertRaises(SystemExit):
            self.run_script("save")
        self.write("web/dist/index.html", "app")
        self.write("web/dist/img/logo.svg", "logo")
        self.assertEqual(self.run_script("save"), 0)
        self.assertEqual(self.run_script("save"), 0)
        self.assertEqual([path.name for path in self.store.iterdir()], [bundle.bundle_key()])
        for name in ("web/dist/index.html", "web/dist/img/logo.svg"):
            Path(name).unlink()
        self.assertEqual(self.run_script("restore"), 0)
        self.assertEqual(Path("web/dist/index.html").read_text(), "app")
        self.assertEqual(Path("web/dist/img/logo.svg").read_text(), "logo")

    def test_uncommitted_changes_are_neither_reused_nor_saved(self):
        self.write("web/dist/index.html", "app")
        self.run_script("save")
        self.write("frontend-rs/app.rs", "two")
        self.assertEqual(self.run_script("restore"), bundle.NOT_FOUND)
        self.assertEqual(self.run_script("save"), 0)
        self.assertEqual(len(list(self.store.iterdir())), 1)

    def test_old_bundles_and_cancelled_copies_are_removed(self):
        for name in [f"old{index:02}" for index in range(bundle.KEEP + 3)] + [".partial-old"]:
            (self.store / name).mkdir(parents=True)
            os.utime(self.store / name, (int(name[-2:]) if name[-1].isdigit() else 0,) * 2)
        (self.store / ".partial-now").mkdir()
        self.write("web/dist/index.html", "app")
        self.run_script("save")
        names = {path.name for path in self.store.iterdir()}
        self.assertEqual(len(names), bundle.KEEP + 1)
        self.assertLessEqual({bundle.bundle_key(), ".partial-now"}, names)

    def test_a_bundle_that_another_job_removes_meanwhile_does_not_fail_the_build(self):
        self.store.mkdir()
        for name in ("old", ".partial-old"):
            (self.store / name).symlink_to("removed")  # listed, but gone when asked for its age
        self.write("web/dist/index.html", "app")
        self.assertEqual(self.run_script("save"), 0)
        self.assertTrue((self.store / bundle.bundle_key() / "index.html").is_file())


if __name__ == "__main__":
    unittest.main()
