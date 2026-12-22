import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import textwrap
import unittest


WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release.yml"


def step_script(name):
    workflow = WORKFLOW.read_text()
    step = re.search(
        rf"^      - name: {re.escape(name)}\n(.*?)(?=^      - name: |^  [\w-]+:|\Z)",
        workflow,
        re.MULTILINE | re.DOTALL,
    )
    if step is None or "        run: |\n" not in step.group(1):
        raise AssertionError(f"Missing shell step: {name}")
    return textwrap.dedent(step.group(1).split("        run: |\n", 1)[1]).strip()


class ParallelTestRunnerShardingTests(unittest.TestCase):
    @staticmethod
    def _runner_module():
        try:
            import run_parallel_tests
            return run_parallel_tests
        except ImportError:
            from tests import run_parallel_tests
            return run_parallel_tests

    def test_parse_shard_validates_bounds_and_syntax(self):
        run_parallel_tests = self._runner_module()

        self.assertEqual(run_parallel_tests.parse_shard("1/6"), (1, 6))
        self.assertEqual(run_parallel_tests.parse_shard("6/6"), (6, 6))
        for invalid in ("", "0/6", "7/6", "1/0", "-1/4", "1/2/3", "abc/4"):
            with self.subTest(invalid=invalid):
                with self.assertRaises(ValueError):
                    run_parallel_tests.parse_shard(invalid)

    def test_select_shard_units_forms_complete_disjoint_balanced_partition(self):
        run_parallel_tests = self._runner_module()

        units = [([f"test_mod_{i}.Case.test_{j}" for j in range((i % 12) + 1)], (i % 12) + 1) for i in range(60)]
        units.sort(key=lambda item: (-item[1], item[0][0]))
        expected_total = sum(count for _, count in units)
        seen_targets = []
        shard_totals = []
        for idx in range(1, 7):
            selected, shard_count = run_parallel_tests.select_shard_units(units, idx, 6)
            self.assertEqual(shard_count, sum(c for _, c in selected))
            shard_totals.append(shard_count)
            for targets, _ in selected:
                seen_targets.extend(targets)

        self.assertEqual(sum(shard_totals), expected_total)
        self.assertEqual(len(seen_targets), expected_total)
        self.assertEqual(len(set(seen_targets)), expected_total)
        self.assertLessEqual(max(shard_totals) - min(shard_totals), 12)

    def test_select_shard_units_spreads_heavy_module_evenly_across_shards(self):
        run_parallel_tests = self._runner_module()

        heavy_units = [
            ([f"test_heavy.HeavyCase.test_{i}_{j}" for j in range(4)], 4)
            for i in range(16)
        ]
        light_units = [
            ([f"test_light_{i}.Case.test_0", f"test_light_{i}.Case.test_1"], 2)
            for i in range(8)
        ]
        all_units = heavy_units + light_units
        heavy_per_shard = []
        for idx in range(1, 5):
            selected, _ = run_parallel_tests.select_shard_units(all_units, idx, 4)
            heavy_per_shard.append(
                sum(count for targets, count in selected if targets[0].startswith("test_heavy."))
            )
        self.assertEqual(heavy_per_shard, [16, 16, 16, 16])

    def test_discover_work_units_supports_multiple_patterns_without_duplicates(self):
        run_parallel_tests = self._runner_module()

        units, total = run_parallel_tests.discover_work_units(
            patterns=("test_release_workflow.py", "test_release_workflow.py", "test_verify_provenance.py")
        )
        all_targets = [target for targets, _ in units for target in targets]
        self.assertGreater(total, 30)
        self.assertEqual(len(all_targets), len(set(all_targets)))
        self.assertTrue(any(t.startswith("test_release_workflow.") for t in all_targets))
        self.assertTrue(any(t.startswith("test_verify_provenance.") for t in all_targets))


class ReleaseWorkflowTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / ".version").write_text("v4.0.0\n")
        (self.root / "CHANGELOG.md").write_text(
            "## Nightly Patch Notes — November 10, 2026 — Open Canvas UI\n\n"
            "### Interface\n\n* Responsive workspace and audit ledgers.\n\n"
            "---\n\n## Previous release\n\nOlder notes must not be published.\n"
        )
        self.env_file = self.root / "github-env"
        self.env_file.touch()
        self.commands = self.root / "gh-commands.json"
        self.notes = self.root / "published-notes.md"
        (self.root / "release-dist").mkdir()
        self.attest_bundle = self.root / "attest.sigstore.json"
        self.attest_bundle.write_text('{"mediaType":"application/vnd.dev.sigstore.bundle+json;version=0.3"}\n')
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        gh = bin_dir / "gh"
        gh.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "if sys.argv[1:3] == ['api', 'user']:\n"
            "    print(os.environ.get('TEST_GH_LOGIN', 'McEveritts'))\n"
            "    sys.exit(0)\n"
            "pathlib.Path(os.environ['TEST_GH_COMMANDS']).write_text(json.dumps(sys.argv[1:]))\n"
            "if '--notes-file' in sys.argv:\n"
            "    notes_file = pathlib.Path(sys.argv[sys.argv.index('--notes-file') + 1])\n"
            "    pathlib.Path(os.environ['TEST_RELEASE_NOTES']).write_text(notes_file.read_text())\n"
        )
        gh.chmod(0o755)
        self.env = {
            **os.environ,
            "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
            "GITHUB_ENV": str(self.env_file),
            "GITHUB_REF": "refs/heads/nightly",
            "GITHUB_REF_NAME": "nightly",
            "GITHUB_EVENT_NAME": "push",
            "GITHUB_SHA": "a" * 40,
            "GITHUB_RUN_NUMBER": "123",
            "GITHUB_RUN_ATTEMPT": "1",
            "REQUESTED_CHANNEL": "",
            "ATTEST_BUNDLE_PATH": str(self.attest_bundle),
            "GH_TOKEN": "github_pat_test_release_publish_mock",
            "TEST_GH_COMMANDS": str(self.commands),
            "TEST_RELEASE_NOTES": str(self.notes),
        }

    def run_step(self, name, **environment):
        return subprocess.run(
            ["bash", "-euo", "pipefail", "-c", step_script(name)],
            cwd=self.root,
            env={**self.env, **environment},
            capture_output=True,
            text=True,
        )

    def resolve(self, **environment):
        result = self.run_step("Resolve Release Identity", **environment)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return dict(line.split("=", 1) for line in self.env_file.read_text().splitlines())

    def release_archives(self, tag):
        release_dir = self.root / "release-dist"
        return [
            release_dir / "aetherflow-linux-amd64.tar.gz",
            *(release_dir / f"speedtest-backend_{tag.removeprefix('v')}_linux_{arch}.tar.gz"
              for arch in ("amd64", "arm64", "armv7")),
        ]

    def write_release_archives(self, tag):
        archives = self.release_archives(tag)
        for archive in archives:
            archive.write_bytes(archive.name.encode())
        manifest = self.root / "release-dist/SHA256SUMS"
        manifest.write_text("".join(
            f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n"
            for archive in archives
        ))
        return archives, manifest

    def publish(self, tag):
        archives, _ = self.write_release_archives(tag)
        result = self.run_step("Publish to GitHub Releases", RELEASE_TAG=tag)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        command = json.loads(self.commands.read_text())
        self.assertEqual(command[:3], ["release", "create", tag])
        self.assertEqual(command[command.index("--target") + 1], self.env["GITHUB_SHA"])
        self.assertIn("release-dist/SHA256SUMS", command)
        for archive in archives:
            relative_archive = f"release-dist/{archive.name}"
            self.assertIn(relative_archive, command)
            self.assertIn(f"{relative_archive}.sigstore.json", command)
            self.assertEqual(
                archive.with_name(f"{archive.name}.sigstore.json").read_bytes(),
                self.attest_bundle.read_bytes(),
            )
        self.assertNotIn("--clobber", command)
        return command

    def test_publish_fails_closed_without_sigstore_bundle(self):
        tag = "v4.0.0-nightly.123.1"
        self.write_release_archives(tag)
        for missing in ("", str(self.root / "missing.sigstore.json")):
            with self.subTest(missing=missing):
                result = self.run_step(
                    "Publish to GitHub Releases",
                    RELEASE_TAG=tag,
                    ATTEST_BUNDLE_PATH=missing,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.commands.exists())

    def test_publish_fails_closed_without_pat_or_with_ephemeral_github_token(self):
        tag = "v4.0.0-nightly.123.1"
        self.write_release_archives(tag)
        for bad_token in ("", "ghs_ephemeralActionsToken123456"):
            with self.subTest(bad_token=bad_token):
                result = self.run_step(
                    "Publish to GitHub Releases",
                    RELEASE_TAG=tag,
                    GH_TOKEN=bad_token,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.commands.exists())
        wrong_user = self.run_step(
            "Publish to GitHub Releases",
            RELEASE_TAG=tag,
            TEST_GH_LOGIN="github-actions[bot]",
        )
        self.assertNotEqual(wrong_user.returncode, 0)
        self.assertIn("expected 'McEveritts'", wrong_user.stderr)
        self.assertFalse(self.commands.exists())

        workflow = WORKFLOW.read_text()
        publish_job = workflow.split("  release-publish:\n", 1)[1]
        self.assertIn("    environment: release-publish\n", publish_job)
        self.assertIn("      contents: read\n", publish_job)
        self.assertNotIn("      contents: write\n", publish_job)
        self.assertIn("      id-token: write\n", publish_job)
        self.assertIn("      attestations: write\n", publish_job)
        self.assertIn("          GH_TOKEN: ${{ secrets.RELEASE_PUBLISH_TOKEN }}\n", publish_job)
        self.assertNotIn("GH_TOKEN: ${{ github.token }}", publish_job)
        self.assertIn(
            "if: github.ref == 'refs/heads/nightly' || github.ref == 'refs/heads/Nightly' || startsWith(github.ref, 'refs/tags/v')",
            publish_job,
        )
        self.assertNotIn("refs/heads/main", publish_job)
        self.assertNotIn("refs/heads/master", publish_job)


    def test_release_integrity_requires_the_complete_verified_asset_set(self):
        tag = "v4.0.0-nightly.123.1"
        name = "Verify Release Archive Integrity"
        self.write_release_archives(tag)
        result = self.run_step(name, RELEASE_TAG=tag)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

        for problem in ("missing archive", "modified archive", "incomplete manifest"):
            with self.subTest(problem=problem):
                archives, manifest = self.write_release_archives(tag)
                if problem == "missing archive":
                    archives[-1].unlink()
                elif problem == "modified archive":
                    archives[-1].write_text("corrupt")
                else:
                    manifest.write_text("".join(manifest.read_text().splitlines(keepends=True)[:-1]))
                result = self.run_step(name, RELEASE_TAG=tag)
                self.assertNotEqual(result.returncode, 0)

    def test_publish_requires_all_standalone_speedtest_archives(self):
        tag = "v4.0.0"
        archives, _ = self.write_release_archives(tag)
        archives[-1].unlink()
        result = self.run_step("Publish to GitHub Releases", RELEASE_TAG=tag)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.commands.exists())

    def test_nightly_uses_unique_versioned_prerelease_not_base_version(self):
        identity = self.resolve()
        self.assertEqual(identity, {
            "RELEASE_TAG": "v4.0.0-nightly.123.1",
            "VERSION_STAMP": "v4.0.0-nightly.123.1",
        })
        command = self.publish(identity["RELEASE_TAG"])
        self.assertIn("--prerelease", command)
        self.assertIn("--latest=false", command)

    def test_nightly_publishes_current_patch_notes_and_build_identity(self):
        tag = self.resolve()["RELEASE_TAG"]
        command = self.publish(tag)
        self.assertIn("--notes-file", command)
        self.assertNotIn("--notes", command)
        notes = self.notes.read_text()
        self.assertIn("Open Canvas UI", notes)
        self.assertIn("Responsive workspace and audit ledgers.", notes)
        self.assertIn(self.env["GITHUB_SHA"], notes)
        self.assertIn(tag, notes)
        self.assertNotIn("Older notes must not be published.", notes)
        self.assertFalse(Path(command[command.index("--notes-file") + 1]).exists())

    def test_prerelease_refuses_missing_or_unrelated_patch_notes(self):
        tag = "v4.0.0-nightly.123.1"
        self.write_release_archives(tag)
        for content in (None, "", "## CHANGELOG v4.0.0\n\nHistorical notes.\n"):
            with self.subTest(content=content):
                changelog = self.root / "CHANGELOG.md"
                if content is None:
                    changelog.unlink(missing_ok=True)
                else:
                    changelog.write_text(content)
                result = self.run_step("Publish to GitHub Releases", RELEASE_TAG=tag)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.commands.exists())

    def test_patch_notes_are_literal_text_not_shell_commands(self):
        (self.root / "CHANGELOG.md").write_text(
            "## Nightly Patch Notes — Open Canvas UI\n\n"
            "Keep `$(touch notes-executed)` as literal documentation.\n"
        )
        self.publish("v4.0.0-nightly.123.1")
        self.assertIn("$(touch notes-executed)", self.notes.read_text())
        self.assertFalse((self.root / "notes-executed").exists())


    def test_release_package_step_archives_the_external_frontend(self):
        for path in ("scripts", "backend-rs/crates/af-cli", "backend-rs/crates/af-librespeed",
                     "backend-rs/crates/af-transcode",
                     "web/dist/locales", "config", "packages", "deploy",
                     "plugins/telemetry-inspector/backend/hooks",
                     "plugins/telemetry-inspector/frontend/dist",
                     "plugins/sdk-template-rust/backend/src"):
            (self.root / path).mkdir(parents=True, exist_ok=True)
        shutil.copyfile(WORKFLOW.parents[2] / "scripts/build_gold.sh", self.root / "scripts/build_gold.sh")
        (self.root / "backend-rs/Cargo.toml").write_text("[workspace]\n")
        (self.root / "backend-rs/Cargo.lock").write_text("# fixture lock\n")
        for crate in ("af-cli", "af-librespeed", "af-transcode"):
            (self.root / "backend-rs/crates" / crate / "Cargo.toml").write_text("[package]\n")
        for name in ("release-manager.sh", "verify-provenance.py", "log-retention.py"):
            (self.root / "deploy" / name).write_text("fixture")
        (self.root / "plugins/README.md").write_text("dev docs\n")
        (self.root / "plugins/sdk-template-rust/backend/src/lib.rs").write_text("// template\n")
        plugin_files = {
            "plugins/telemetry-inspector/plugin.manifest.json": b'{"id":"telemetry-inspector"}\n',
            "plugins/telemetry-inspector/backend/hooks/start.sh": b"#!/usr/bin/env bash\nexit 0\n",
            "plugins/telemetry-inspector/backend/runtime.py": b"print('ok')\n",
            "plugins/telemetry-inspector/frontend/dist/index.html": b"<!doctype html><title>Plugin</title>\n",
        }
        for name, contents in plugin_files.items():
            (self.root / name).write_bytes(contents)
        cargo = self.root / "bin/cargo"
        cargo.write_text("#!/bin/sh\nexit 0\n")
        cargo.chmod(0o755)
        for name in ("deploy/__pycache__/host.pyc",
                     "packages/tool/tsconfig.tsbuildinfo", "packages/tool/node_modules/cache.js",
                     "packages/EGM.md", "deploy/EGM.md", "plugins/telemetry-inspector/EGM.md",
                     "packages/2026-11-26_DRIFT_REPORT.md", "deploy/goldfish_review_report.md",
                     "plugins/telemetry-inspector/backend/__pycache__/runtime.cpython-311.pyc",
                     "web/dist/.pytest_cache/state", "web/dist/.mypy_cache/state"):
            artifact = self.root / name
            artifact.parent.mkdir(parents=True, exist_ok=True)
            artifact.write_text("host-only cache or retired React workspace")

        index = self.root / "web/dist/index.html"
        wasm = self.root / "web/dist/app.wasm"
        index.write_bytes(b"<html>app</html>")
        (self.root / "web/dist/locales/en.json.gz").write_bytes(b"compressed")
        (self.root / "config/packages.json").write_bytes(b"{}\n")
        binaries = {
            "aetherflow-api": b"api",
            "af": b"cli",
            "speedtest-backend": b"speedtest",
            "af-transcode": b"transcode",
        }
        compiled = self.root / "backend-rs/target/x86_64-unknown-linux-gnu/release"
        compiled.mkdir(parents=True)
        for name, contents in binaries.items():
            (compiled / name).write_bytes(contents)
        stage_env = {
            "TMPDIR": str(self.root), "VERSION_STAMP": "v4.0.0-nightly.123.1",
            "SOURCE_DATE_EPOCH": "1794706390",
            "CARGO_TARGET_DIR": str(self.root / "backend-rs/target"),
            "CONFIG_DIR": str(self.root / "config"),
            "PLUGINS_DIR": str(self.root / "plugins"),
            "FRONTEND_DIST_DIR": str(self.root / "web/dist"),
        }
        package = "Package Release Tarball & SHA-256 Manifest"
        archive_path = self.root / "release-dist/aetherflow-linux-amd64.tar.gz"
        for missing in ("wasm", "index"):
            with self.subTest(missing=missing):
                if missing == "index":
                    wasm.write_bytes(b"wasm")
                    index.write_bytes(b"")
                failed = self.run_step(package, **stage_env)
                self.assertNotEqual(failed.returncode, 0)
                self.assertFalse(archive_path.exists())

        index.write_bytes(b"<html>app</html>")
        result = self.run_step(package, **stage_env)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        with tarfile.open(archive_path) as archive:
            expected = {
                "aetherflow-api": b"api", "bin/af": b"cli", "bin/speedtest-backend": b"speedtest",
                "bin/af-transcode": b"transcode",
                ".version": b"v4.0.0-nightly.123.1\n", "config/packages.json": b"{}\n",
                "web/dist/index.html": b"<html>app</html>", "web/dist/app.wasm": b"wasm",
                "web/dist/locales/en.json.gz": b"compressed",
                **plugin_files,
            }
            for name, data in expected.items():
                self.assertEqual(archive.extractfile("./" + name).read(), data)
            names = archive.getnames()
            self.assertEqual(names, sorted(names))
            self.assertNotIn("./af", names)
            self.assertNotIn("./speedtest-backend", names)
            self.assertNotIn("./af-transcode", names)
            self.assertFalse(any(name.startswith("./plugins/sdk-template-rust")
                                 or name == "./plugins/README.md" or "__pycache__" in name
                                 or ".pytest_cache" in name or ".mypy_cache" in name
                                 or "node_modules" in name or name.endswith(".tsbuildinfo")
                                 or name.endswith("/EGM.md") or name == "./EGM.md"
                                 or name.endswith("_DRIFT_REPORT.md")
                                 or name.endswith("/goldfish_review_report.md")
                                 or name == "./goldfish_review_report.md" for name in names))
            for member in archive.getmembers():
                self.assertEqual((member.uid, member.gid, member.mtime), (0, 0, 1794706390))
            for name in ("aetherflow-api", "bin/af", "bin/speedtest-backend", "bin/af-transcode",
                         "deploy/release-manager.sh",
                         "deploy/verify-provenance.py", "deploy/log-retention.py",
                         "plugins/telemetry-inspector/backend/hooks/start.sh"):
                self.assertEqual(archive.getmember("./" + name).mode, 0o755)
        packed = archive_path.read_bytes()
        self.assertEqual(packed[4:8], b"\0" * 4, "gzip must not record the wall clock")
        for source in self.root.rglob("*"):
            if source.is_file():
                os.utime(source, (1794709999, 1794709999))
        repeated = self.run_step(package, **stage_env)
        self.assertEqual(repeated.returncode, 0, repeated.stdout + repeated.stderr)
        self.assertEqual(archive_path.read_bytes(), packed)
        # SKIP_CARGO_BUILD=1 must fail closed if any prebuilt binary is absent.
        (compiled / "af-transcode").unlink()
        missing_bin = self.run_step(package, **stage_env)
        self.assertNotEqual(missing_bin.returncode, 0)
        self.assertIn("expected compiled binary", missing_bin.stderr)

    def test_standalone_speedtest_archives_use_all_three_platforms(self):
        tag = "v4.0.0-nightly.123.1"
        archives = self.release_archives(tag)
        archives[0].write_bytes(b"main release archive")
        for arch in ("amd64", "arm64"):
            stage = self.root / f"release-dist/linux-{arch}/bin"
            stage.mkdir(parents=True)
            (stage / "speedtest-backend").write_bytes(f"staged {arch}".encode())
        # Must fail fast if prebuilt armv7 artifact is absent (no dead cargo fallback).
        cargo_invoked = self.root / "cargo-invoked"
        cargo = self.root / "bin/cargo"
        cargo.write_text(f"#!/bin/sh\ntouch '{cargo_invoked}'\nexit 0\n")
        cargo.chmod(0o755)
        missing_armv7 = self.run_step(
            "Build and Package Standalone Rust LibreSpeed Archives",
            RELEASE_TAG=tag,
            SOURCE_DATE_EPOCH="1794706390",
        )
        self.assertNotEqual(missing_armv7.returncode, 0)
        self.assertIn("Missing prebuilt ARMv7 speedtest-backend artifact", missing_armv7.stderr)
        self.assertFalse(cargo_invoked.exists())

        # With all 3 prebuilt binaries staged, packages deterministic GNU archives.
        armv7_stage = self.root / "release-dist/linux-armv7/bin"
        armv7_stage.mkdir(parents=True)
        (armv7_stage / "speedtest-backend").write_bytes(b"staged armv7")
        result = self.run_step("Build and Package Standalone Rust LibreSpeed Archives",
                               RELEASE_TAG=tag, SOURCE_DATE_EPOCH="1794706390")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(cargo_invoked.exists())
        for archive_path, expected in zip(
            archives[1:], (b"staged amd64", b"staged arm64", b"staged armv7")
        ):
            self.assertEqual(archive_path.read_bytes()[4:8], b"\0" * 4)
            with self.subTest(archive=archive_path.name), tarfile.open(archive_path) as archive:
                self.assertEqual(archive.getnames(), ["speedtest-backend"])
                entry = archive.getmember("speedtest-backend")
                self.assertEqual((entry.mode, entry.uid, entry.gid, entry.mtime), (0o755, 0, 0, 1794706390))
                self.assertEqual(archive.extractfile(entry).read(), expected)
        verified = self.run_step("Verify Release Archive Integrity", RELEASE_TAG=tag)
        self.assertEqual(verified.returncode, 0, verified.stdout + verified.stderr)


    def test_legacy_capitalized_branch_is_nightly(self):
        identity = self.resolve(GITHUB_REF="refs/heads/Nightly", GITHUB_REF_NAME="Nightly")
        self.assertEqual(identity["RELEASE_TAG"], "v4.0.0-nightly.123.1")

    def test_matching_manual_nightly_dispatch_is_allowed(self):
        identity = self.resolve(GITHUB_EVENT_NAME="workflow_dispatch", REQUESTED_CHANNEL="nightly")
        self.assertEqual(identity["RELEASE_TAG"], "v4.0.0-nightly.123.1")

    def test_manual_channel_cannot_relabel_wrong_branch(self):
        for branch in ["master", "experimental"]:
            with self.subTest(branch=branch):
                result = self.run_step(
                    "Resolve Release Identity",
                    GITHUB_EVENT_NAME="workflow_dispatch",
                    REQUESTED_CHANNEL="nightly",
                    GITHUB_REF=f"refs/heads/{branch}",
                    GITHUB_REF_NAME=branch,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.env_file.read_text(), "")


    def test_rerun_has_distinct_immutable_identity(self):
        identity = self.resolve(GITHUB_RUN_ATTEMPT="2")
        self.assertEqual(identity["RELEASE_TAG"], "v4.0.0-nightly.123.2")

    def test_stable_tag_keeps_explicit_version(self):
        identity = self.resolve(GITHUB_REF="refs/tags/v4.0.0", GITHUB_REF_NAME="v4.0.0")
        self.assertEqual(identity["RELEASE_TAG"], "v4.0.0")
        command = self.publish(identity["RELEASE_TAG"])
        self.assertIn("--generate-notes", command)
        self.assertNotIn("--prerelease", command)

    def test_prerelease_tag_is_not_promoted_to_stable(self):
        tag = "v4.0.0-beta.1"
        identity = self.resolve(GITHUB_REF=f"refs/tags/{tag}", GITHUB_REF_NAME=tag)
        self.assertEqual(identity["RELEASE_TAG"], tag)
        command = self.publish(tag)
        self.assertIn("--prerelease", command)
        self.assertIn("--latest=false", command)

    def test_manual_nightly_tag_keeps_requested_version(self):
        tag = "v4.0.0-nightly.89.1"
        identity = self.resolve(
            GITHUB_EVENT_NAME="workflow_dispatch",
            REQUESTED_CHANNEL="nightly",
            GITHUB_REF=f"refs/tags/{tag}",
            GITHUB_REF_NAME=tag,
        )
        self.assertEqual(identity, {"RELEASE_TAG": tag, "VERSION_STAMP": tag})
        command = self.publish(tag)
        self.assertIn("--prerelease", command)
        self.assertIn("--latest=false", command)

    def test_invalid_base_version_fails_closed(self):
        for bad in ("v4.0.0-experimental\n", "v3.99.0\n"):
            with self.subTest(bad=bad):
                (self.root / ".version").write_text(bad)
                result = self.run_step("Resolve Release Identity")
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.env_file.read_text(), "")

    def test_pre_v4_tag_fails_closed(self):
        result = self.run_step(
            "Resolve Release Identity",
            GITHUB_REF="refs/tags/v3.2.8",
            GITHUB_REF_NAME="v3.2.8",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.env_file.read_text(), "")

    def test_unsupported_branch_does_not_publish(self):
        result = self.run_step(
            "Resolve Release Identity", GITHUB_REF="refs/heads/master", GITHUB_REF_NAME="master"
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.env_file.read_text(), "")


    def test_bootstrap_archive_excludes_dev_files_and_retains_runtime_build_sources(self):
        repo_root = WORKFLOW.parents[2]
        script = step_script("Build and Package Standalone Rust LibreSpeed Archives")
        match = re.search(
            r"git archive\b.*?release-dist/aetherflow-bootstrap\.tar\.gz",
            script,
            re.DOTALL,
        )
        self.assertIsNotNone(match, "Missing git archive bootstrap packaging command in release.yml")
        archive_path = self.root / "aetherflow-bootstrap.tar.gz"
        archive_cmd = match.group(0).replace(
            "release-dist/aetherflow-bootstrap.tar.gz",
            '"${OUT_ARCHIVE}"',
        )
        result = subprocess.run(
            ["bash", "-euo", "pipefail", "-c", archive_cmd],
            cwd=repo_root,
            env={**os.environ, "OUT_ARCHIVE": str(archive_path)},
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(archive_path.is_file())
        with tarfile.open(archive_path, "r:gz") as archive:
            names = set(archive.getnames())

        excluded_exact = (
            "AetherFlow/scripts/run_embedded_e2e.sh",
            "AetherFlow/scripts/smoke_v4_release_lifecycle.sh",
            "AetherFlow/scripts/verify_wasm_reproducibility.py",
            "AetherFlow/scripts/validate-streaming.sh",
            "AetherFlow/scripts/build_wsl.ps1",
            "AetherFlow/scripts/setup_wsl_dev.sh",
            "AetherFlow/scripts/create-plugin-sdk.sh",
            "AetherFlow/package.json",
            "AetherFlow/package-lock.json",
            "AetherFlow/.nvmrc",
            "AetherFlow/.gitleaks.toml",
        )
        for member in excluded_exact:
            self.assertNotIn(member, names, f"Dev/CI file leaked into bootstrap archive: {member}")

        excluded_prefixes = (
            "AetherFlow/.github",
            "AetherFlow/apps",
            "AetherFlow/docs",
            "AetherFlow/e2e",
            "AetherFlow/tests",
            "AetherFlow/scripts/lib",
            "AetherFlow/plugins/sdk-template-rust",
        )
        for prefix in excluded_prefixes:
            leaked = [n for n in names if n == prefix or n.startswith(prefix + "/")]
            self.assertEqual(leaked, [], f"Excluded subtree leaked into bootstrap archive: {leaked}")

        leaked_v4_scripts = [
            n for n in names if n.startswith("AetherFlow/scripts/v4_") and n.endswith(".py")
        ]
        self.assertEqual(leaked_v4_scripts, [], f"Dev v4 scripts leaked: {leaked_v4_scripts}")

        required_members = (
            "AetherFlow/setup/AetherFlow-Setup",
            "AetherFlow/config/openapi-v1.yaml",
            "AetherFlow/scripts/build_gold.sh",
            "AetherFlow/scripts/build_wasm_frontend.sh",
            "AetherFlow/scripts/finalize_wasm_assets.py",
            "AetherFlow/scripts/install_wasm_build_tools.sh",
            "AetherFlow/plugins/telemetry-inspector/plugin.manifest.json",
            "AetherFlow/backend-rs/Cargo.toml",
            "AetherFlow/frontend-rs/Cargo.toml",
            "AetherFlow/deploy/release-manager.sh",
            "AetherFlow/packages/common.sh",
            "AetherFlow/packages/lib/logging_archives.sh",
            "AetherFlow/packages/lib/versions_apt.sh",
            "AetherFlow/packages/lib/state_downloads.sh",
            "AetherFlow/packages/lib/state_restore.sh",
            "AetherFlow/packages/lib/config_database.sh",
            "AetherFlow/packages/lib/vpn_dns.sh",
            "AetherFlow/packages/lib/firewall.sh",
            "AetherFlow/packages/lib/apache_dns_locks.sh",
            "AetherFlow/packages/lib/package_locks.sh",
            "AetherFlow/packages/lib/redaction_receipts.sh",
            "AetherFlow/packages/lib/systemd_credentials.sh",
            "AetherFlow/packages/lib/cli_shim.sh",
        )
        for member in required_members:
            self.assertIn(member, names, f"Required bootstrap member missing: {member}")

        # Verify exact-basename EGM.md / *_DRIFT_REPORT.md / goldfish_review_report.md pathspecs in a synthetic repo.
        synth_repo = self.root / "synth-bootstrap-repo"
        synth_repo.mkdir()
        for rel, body in (
            ("EGM.md", "# root blueprint\n"),
            ("backend-rs/EGM.md", "# nested blueprint\n"),
            ("backend-rs/src/deep/EGM.md", "# deep blueprint\n"),
            ("backend-rs/CUSTOM_EGM.md", "# unrelated doc ending in EGM.md\n"),
            ("2026-11-26_DRIFT_REPORT.md", "# drift report\n"),
            ("nested/2026-11-26_DRIFT_REPORT.md", "# nested drift report\n"),
            ("goldfish_review_report.md", "# review report\n"),
            ("nested/goldfish_review_report.md", "# nested review report\n"),
            ("backend-rs/Cargo.toml", "[workspace]\n"),
        ):
            p = synth_repo / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(body)
        git_env = {
            **os.environ,
            "GIT_AUTHOR_NAME": "Test",
            "GIT_AUTHOR_EMAIL": "test@example.com",
            "GIT_COMMITTER_NAME": "Test",
            "GIT_COMMITTER_EMAIL": "test@example.com",
        }
        subprocess.run(["git", "init", "-q"], cwd=synth_repo, env=git_env, check=True)
        subprocess.run(["git", "add", "."], cwd=synth_repo, env=git_env, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "fixture"], cwd=synth_repo, env=git_env, check=True)
        synth_archive = self.root / "synth-bootstrap.tar.gz"
        synth_res = subprocess.run(
            ["bash", "-euo", "pipefail", "-c", archive_cmd],
            cwd=synth_repo,
            env={**git_env, "OUT_ARCHIVE": str(synth_archive)},
            capture_output=True,
            text=True,
        )
        self.assertEqual(synth_res.returncode, 0, synth_res.stdout + synth_res.stderr)
        with tarfile.open(synth_archive, "r:gz") as archive:
            synth_names = set(archive.getnames())
        self.assertIn("AetherFlow/backend-rs/Cargo.toml", synth_names)
        self.assertIn("AetherFlow/backend-rs/CUSTOM_EGM.md", synth_names)
        for excluded in (
            "AetherFlow/EGM.md",
            "AetherFlow/backend-rs/EGM.md",
            "AetherFlow/backend-rs/src/deep/EGM.md",
            "AetherFlow/2026-11-26_DRIFT_REPORT.md",
            "AetherFlow/nested/2026-11-26_DRIFT_REPORT.md",
            "AetherFlow/goldfish_review_report.md",
            "AetherFlow/nested/goldfish_review_report.md",
        ):
            self.assertNotIn(excluded, synth_names)

    def test_create_plugin_sdk_strips_egm_and_drift_artifacts(self):
        repo_root = WORKFLOW.parents[2]
        # Copy script + template into an isolated fixture repo and seed internal docs/symlinks so this test
        # never passes vacuously on a clean CI checkout with no untracked EGM.md files.
        fixture_repo = self.root / "sdk-fixture-repo"
        (fixture_repo / "scripts").mkdir(parents=True)
        shutil.copy2(repo_root / "scripts/create-plugin-sdk.sh", fixture_repo / "scripts/create-plugin-sdk.sh")
        shutil.copytree(repo_root / "plugins/sdk-template-rust", fixture_repo / "plugins/sdk-template-rust")
        tpl = fixture_repo / "plugins/sdk-template-rust"
        (tpl / "EGM.md").write_text("# root template blueprint\n")
        (tpl / "2026-11-26_DRIFT_REPORT.md").write_text("# drift report\n")
        (tpl / "goldfish_review_report.md").write_text("# review report\n")
        (tpl / "CUSTOM_EGM.md").write_text("# unrelated user doc\n")
        sym_egm = tpl / "backend/EGM.md"
        sym_egm.unlink(missing_ok=True)
        sym_egm.symlink_to("../EGM.md")

        out_dir = self.root / "scaffold-plugin"
        result = subprocess.run(
            [
                "bash",
                str(fixture_repo / "scripts/create-plugin-sdk.sh"),
                "wave0-test-plugin",
                "Wave 0 Test Plugin",
                str(out_dir),
                "rust",
            ],
            cwd=fixture_repo,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue((out_dir / "plugin.manifest.json").is_file())
        self.assertTrue((out_dir / "backend/src/lib.rs").is_file())
        self.assertTrue((out_dir / "CUSTOM_EGM.md").is_file())
        leaked = [
            str(p.relative_to(out_dir))
            for p in out_dir.rglob("*")
            if p.name == "EGM.md"
            or p.name.endswith("_DRIFT_REPORT.md")
            or p.name == "goldfish_review_report.md"
        ]
        self.assertEqual(leaked, [], f"Internal EGM/drift docs leaked into SDK scaffold: {leaked}")


if __name__ == "__main__":
    unittest.main()
