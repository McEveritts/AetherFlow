"""Merge requests skip GitLab jobs by path. Fail when a job reads a file that would not start it.

`.gitlab-ci.yml` gives each skippable job a pattern of changed paths. This works out what a job reads:
the scripts it calls and the files they name, the folders it builds, and every path in their sources
that leads out of the folder, such as `include_str!("../../../../config/packages.json")`.
"""

import functools
import os
import re
import subprocess
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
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
        self.config = yaml.safe_load(read(".gitlab-ci.yml"))
        self.jobs = {name: job for name, job in self.config.items() if name[0] != "." and "script" in job}
        self.skippable = [name for name in self.jobs if self.pattern(name)]

    def pattern(self, name):
        """The pattern of changed paths that starts this job in a merge request, or None if it always runs."""
        for rule in self.jobs[name].get("rules", []):
            if "changes" in rule and "variables" not in rule:
                return self.config["variables"][rule["changes"]["regexp"].removeprefix("$")]

    def starts(self, name, path):
        # GitLab matches with Ruby, where \z is the end of the string. Python calls that \Z.
        return bool(re.search(self.pattern(name).replace(r"\z", r"\Z"), path))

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
        pipeline.jobs["frontend-rs-build"]["rules"] = pipeline.jobs["frontend-rs-lint"]["rules"]
        self.assertEqual(pipeline.missing("frontend-rs-build", Repo()), set())
        copy = read("scripts/build_wasm_frontend.sh") + 'cp "${ROOT_DIR}/packages/system/af-tune" .\n'
        repo = Repo({"scripts/build_wasm_frontend.sh": copy})
        self.assertEqual(pipeline.missing("frontend-rs-build", repo), {"packages/system/af-tune"})
        self.assertEqual(self.pipeline.missing("frontend-rs-build", repo), set())

    def test_unknown_ci_toolchain_and_lockfile_changes_run_every_job(self):
        for path in (
            "new-folder/file.txt", "new-root-file", ".gitlab-ci.yml", ".github/workflows/ci.yml", "rust-toolchain.toml",
            ".nvmrc", "package-lock.json", "scripts/new-helper.sh", "backend-rs/Cargo.lock", "frontend-rs/Cargo.lock",
            "plugins/sdk-template-rust/backend/Cargo.lock",
        ):
            for name in self.pipeline.skippable:
                self.assertTrue(self.pipeline.starts(name, path), f"{path} does not start {name}")

    def test_only_merge_requests_skip_by_path(self):
        for name in self.pipeline.skippable:
            self.assertEqual(self.pipeline.jobs[name]["rules"][-2], {"if": '$CI_PIPELINE_SOURCE != "merge_request_event"'})

    def test_a_job_runs_whenever_its_result_is_needed(self):
        # GitLab refuses to create a pipeline in which a needed job is missing.
        for name, job in self.pipeline.jobs.items():
            for need in job.get("needs", []):
                self.assertEqual(self.pipeline.jobs[need["job"]]["rules"], job["rules"], f"{name} needs {need['job']}")
        # Its tests read the whole repository, and a pipeline without jobs would block its merge request.
        self.assertNotIn("node-installers", self.pipeline.skippable)

    def test_hosted_machines_change_only_where_a_job_runs(self):
        config = self.pipeline.config
        self.assertEqual(config["include"], [{
            "local": ".gitlab/hosted-machines.yml",
            "rules": [{"if": '$CI_PIPELINE_SOURCE == "merge_request_event" && $HOSTED_MACHINES == "on"'}],
        }])
        self.assertNotIn("HOSTED_MACHINES", config["variables"])
        for name, job in yaml.safe_load(read(".gitlab/hosted-machines.yml")).items():
            if name[0] != ".":
                self.assertIn(name, self.pipeline.jobs)
                # A key in .gitlab-ci.yml wins over the same key in an included file.
                self.assertFalse({"tags", "image", "timeout", "cache"} & set(self.pipeline.jobs[name]), name)
            self.assertLessEqual(set(job), {"extends", "image", "tags", "timeout", "variables", "cache"}, name)


if __name__ == "__main__":
    unittest.main()
