"""Pull requests skip CI jobs by path. Fail when a job reads a file that would not start it.

`.gitea/workflows/ci.yml` gives each skippable job a pattern of changed paths. This works out what a job reads:
the scripts it calls and the files they name, the folders it builds, and every path in their sources
that leads out of the folder, such as `include_str!("../../../../config/packages.json")`.
"""

import functools
import os
import re
import subprocess
import sys
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ".gitea/workflows/ci.yml"
sys.path.insert(0, str(ROOT / "scripts/ci"))
import changed_jobs  # noqa: E402

# Prose no job reads, unless a source or a script names the file.
PROSE = re.compile(r"(.*/)?(README|CHANGELOG|SECURITY)\.md\Z")
SOURCES = (".rs", ".ts", ".tsx", ".mjs", "Cargo.toml")
LEADS_OUT = re.compile(r"""(include\w*!\(\s*)?["'`]/?((?:\.\./)+[^"'`\n]+)["'`]""")
# In a script: "${ROOT_DIR}/path", `cd folder`, any other path, -p 'test_file.py', or a Python import.
NAMES = re.compile(
    r"""(?:\$\{?\w*(?:ROOT|REPO)\w*\}?/|\bcd )([\w./-]*\w)|([\w.-]+(?:/[\w.-]+)+)|(?:-p|--pattern) '([\w.]+)'"""
    r"""|^\s*(?:from|import) ([\w.]+)""",
    re.M,
)


@functools.cache
def read(name):
    return (ROOT / name).read_text(encoding="utf-8", errors="replace")


@functools.cache
def upward_paths(text):
    return LEADS_OUT.findall(text) if "../" in text else []


class Repo:
    """The tracked files, plus files a test makes up."""

    def __init__(self, extra=()):
        self.extra = dict(extra)
        tracked = subprocess.check_output(["git", "-C", str(ROOT), "ls-files", "-z"], text=True)
        self.files = {name for name in tracked.split("\0") if name} | set(self.extra)
        self.folders = {str(parent) for name in self.files for parent in Path(name).parents} - {"."}

    def text(self, name):
        if name in self.extra or not (ROOT / name).is_file():
            return self.extra.get(name, "")
        return read(name)

    def named_in(self, script):
        """Tracked files and folders that a script names, leaving out lines that are only a comment."""
        script = "\n".join(line for line in script.splitlines() if not line.lstrip().startswith("#"))
        for rooted, path, test, module in NAMES.findall(script):
            name = rooted or re.sub(r"^(\.\.?/)+", "", path) or test and f"tests/{test}" or module.replace(".", "/") + ".py"
            if name in self.files or name in self.folders:
                yield name

    def named_below(self, folder):
        """Tracked paths that lead upwards from a source in this folder, such as "../../config"."""
        for source in self.files:
            if source.startswith(folder + "/") and source.endswith(SOURCES):
                here, *_ = parents = Path(source).parents
                package = next((p for p in parents if {f"{p}/Cargo.toml", f"{p}/package.json"} & self.files), here)
                for embed, relative in upward_paths(self.text(source)):
                    # Embeds start from the source file. Tests may also start from the package it belongs to.
                    for base in {here} if embed else {here, package}:
                        name = os.path.normpath(base / relative)
                        if name in self.files or name in self.folders and not name.startswith(folder):
                            yield name


class Pipeline:
    def __init__(self):
        self.config = yaml.safe_load(read(WORKFLOW))
        self.jobs = self.config["jobs"]
        for job in self.jobs.values():
            job["script"] = [
                f"cd {step.get('working-directory', '.')}\n{step['run']}" for step in job["steps"] if "run" in step
            ]
        self.skippable = [name for name in self.jobs if self.variable(name)]

    def variable(self, name):
        """The variable with the pattern of changed paths that starts this job, or None if it always runs."""
        chosen = re.fullmatch(r"needs\.changes\.outputs\.(\w+_PATHS) == 'true'", self.jobs[name].get("if", ""))
        return chosen and chosen[1]

    def starts(self, name, path):
        return bool(re.search(self.config["env"][self.variable(name)], path))

    def missing(self, name, repo):
        """Tracked paths this job reads that would not start it."""
        script = "\n".join(self.jobs[name]["script"])
        reads, queue = set(), list(repo.named_in(script))
        if "npm ci" in script:
            queue += [path for path in repo.files if path.endswith("package.json")]
        while queue:
            path = queue.pop().removesuffix("/Cargo.toml")
            if path in reads:
                continue
            # A crate takes versions and settings from its workspace.
            reads |= {path, re.sub(r"/crates/.*", "/Cargo.toml", path)}
            if path.startswith(("scripts/", "tests/")):
                queue += repo.named_in(repo.text(path))
                if path.count("/") > 1:
                    queue.append(os.path.dirname(path))  # part of a package, so its neighbours count
            elif path in repo.folders:
                queue += repo.named_below(path)
        inside = tuple(f"{path}/" for path in reads)
        return {
            path for path in repo.files
            if (path in reads or path.startswith(inside) and not PROSE.match(path)) and not self.starts(name, path)
        }


class CiJobPathTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pipeline = Pipeline()

    def test_every_file_a_job_reads_starts_it(self):
        repo = Repo()
        for name in self.pipeline.skippable:
            with self.subTest(job=name):
                self.assertEqual(sorted(self.pipeline.missing(name, repo))[:10], [], "read, but not in the job's pattern")

    def test_the_guard_notices_a_new_read(self):
        # Each case adds or changes one source, which then reads a file its jobs do not run for.
        embed = 'const X: &str = include_str!("../../../../%s");\n'
        copy = read("scripts/build_wasm_frontend.sh") + 'cp "${ROOT_DIR}/docs/testing.md" .\n'
        for job, source, text, gap in (
            ("backend-rs-checks", "backend-rs/crates/af-api/src/x.rs", embed % "docs/testing.md", "docs/testing.md"),
            ("backend-rs-build", "backend-rs/crates/af-api/src/x.rs", embed % "docs/testing.md", "docs/testing.md"),
            ("backend-rs-checks", "backend-rs/crates/af-host/src/x.rs", '"../../../packages/common.sh"', "packages/common.sh"),
            ("frontend-rs-tests", "backend-rs/crates/af-models/src/x.rs", embed % "config/packages.json", "config/packages.json"),
            ("frontend-rs-lint", "frontend-rs/crates/x/src/x.rs", embed % "frontend-rs/README.md", "frontend-rs/README.md"),
            ("frontend-rs-build", "scripts/build_wasm_frontend.sh", copy, "docs/testing.md"),
        ):
            with self.subTest(job=job, source=source):
                self.assertEqual(self.pipeline.missing(job, Repo({source: text})), {gap})

    def test_the_guard_notices_a_new_script(self):
        pipeline = Pipeline()
        pipeline.jobs["frontend-rs-lint"]["script"].append("bash packages/system/af-tune --check")
        self.assertEqual(pipeline.missing("frontend-rs-lint", Repo()), {"packages/system/af-tune"})

    def test_the_key_of_a_reused_web_bundle_covers_what_the_build_reads(self):
        # scripts/ci_wasm_bundle.py takes its key from the pattern of the frontend checks. The build itself
        # starts by the wider pattern of the browser jobs, so the tests above do not cover this.
        pipeline = Pipeline()
        pipeline.jobs["frontend-rs-build"]["if"] = pipeline.jobs["frontend-rs-lint"]["if"]
        self.assertEqual(pipeline.missing("frontend-rs-build", Repo()), set())
        copy = read("scripts/build_wasm_frontend.sh") + 'cp "${ROOT_DIR}/packages/system/af-tune" .\n'
        repo = Repo({"scripts/build_wasm_frontend.sh": copy})
        self.assertEqual(pipeline.missing("frontend-rs-build", repo), {"packages/system/af-tune"})
        self.assertEqual(self.pipeline.missing("frontend-rs-build", repo), set())

    def test_unknown_ci_toolchain_and_lockfile_changes_run_every_job(self):
        for path in (
            "new-folder/file.txt", "new-root-file", WORKFLOW, ".github/workflows/ci.yml", "rust-toolchain.toml",
            ".nvmrc", "package-lock.json", "scripts/new-helper.sh", "backend-rs/Cargo.lock", "frontend-rs/Cargo.lock",
            "plugins/sdk-template-rust/backend/Cargo.lock",
        ):
            for name in self.pipeline.skippable:
                self.assertTrue(self.pipeline.starts(name, path), f"{path} does not start {name}")

    def test_only_pull_requests_skip_by_path(self):
        patterns = {name: value for name, value in self.pipeline.config["env"].items() if name.endswith("_PATHS")}
        self.assertEqual({self.pipeline.variable(name) for name in self.pipeline.skippable}, set(patterns))
        self.assertEqual(set(self.pipeline.jobs["changes"]["outputs"]), set(patterns))

        def selected(event, branch, *changed):
            return changed_jobs.selected(event, branch, patterns, list(changed))

        self.assertEqual(selected("pull_request", "1/head", "docs/testing.md"), set())
        self.assertEqual(selected("pull_request", "1/head", "docs/testing.md", "apps/website/x.ts"), {"WEBSITE_PATHS"})
        self.assertEqual(selected("pull_request", "1/head"), set(patterns))
        self.assertEqual(selected("push", "nightly", "backend-rs/x.rs"), {"WEBSITE_PATHS"})
        for event, branch in (("push", "master"), ("push", "main"), ("workflow_dispatch", "nightly")):
            self.assertEqual(selected(event, branch), set(patterns), f"{event} {branch}")

    def test_a_job_runs_whenever_its_result_is_needed(self):
        # A job is skipped when one that it needs is skipped.
        for name, job in self.pipeline.jobs.items():
            needs = job.get("needs", [])
            for need in {needs} if isinstance(needs, str) else set(needs):
                if need != "changes":
                    self.assertEqual(self.pipeline.jobs[need]["if"], job["if"], f"{name} needs {need}")
            self.assertEqual("changes" in needs, name in self.pipeline.skippable, name)
        # Its tests read the whole repository.
        self.assertNotIn("node-installers", self.pipeline.skippable)


if __name__ == "__main__":
    unittest.main()
