#!/usr/bin/env python3
"""Lifecycle, security, loopback, GPU/ROCm/Jetson, disk, and rollback tests for Ollama."""
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))

from test_marketplace_catalog_lifecycle_matrix import InstallerFixture


def _build_tar_bytes(entries):
    """Build a POSIX tar archive in memory.

    Supported entry tuple shapes:
      - (name, payload_bytes, mode)                      -> regular file
      - (name, None, mode, linkname)                     -> symlink (SYMTYPE)
      - (name, None, mode, linkname, "hardlink")         -> hardlink (LNKTYPE)
      - (name, None, mode, None, "dir")                  -> directory (DIRTYPE)
    """
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w") as tf:
        for item in entries:
            if len(item) == 5:
                name, _, mode, linkname, kind = item
                info = tarfile.TarInfo(name)
                if kind == "hardlink":
                    info.type = tarfile.LNKTYPE
                    info.linkname = linkname
                elif kind == "dir":
                    info.type = tarfile.DIRTYPE
                else:
                    raise ValueError(f"Unknown tar entry kind: {kind}")
                info.mode = mode
                tf.addfile(info)
            elif len(item) == 4:
                name, _, mode, linkname = item
                info = tarfile.TarInfo(name)
                info.type = tarfile.SYMTYPE
                info.linkname = linkname
                info.mode = mode
                tf.addfile(info)
            else:
                name, payload, mode = item
                info = tarfile.TarInfo(name)
                info.size = len(payload)
                info.mode = mode
                tf.addfile(info, io.BytesIO(payload))
    return buf.getvalue()


def _compress_zst(tar_bytes: bytes) -> bytes:
    proc = subprocess.run(
        ["zstd", "-q", "-c"],
        input=tar_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=True,
    )
    return proc.stdout


def _compress_gz(tar_bytes: bytes) -> bytes:
    return gzip.compress(tar_bytes)


OLLAMA_CURL_HOOK = r'''elif command in ('curl', 'wget'):
    _ollama_cfg = root / 'ollama-release-config.json'
    if _ollama_cfg.exists():
        _cfg = json.loads(_ollama_cfg.read_text())
        _url = next((entry for entry in arguments if entry.startswith('http')), '')
        _target = None
        for _opt in ('-o', '-O', '-qO', '--output'):
            if _opt in arguments:
                _target = arguments[arguments.index(_opt) + 1]
        _bare = _url.split('?', 1)[0]
        if '/repos/ollama/ollama/releases/' in _bare:
            if failure == 'download':
                sys.exit(22)
            if '/releases/tags/' in _bare:
                _req_tag = _bare.rsplit('/releases/tags/', 1)[1]
                _by_tag = _cfg.get('releases_by_tag', {})
                if _req_tag in _by_tag:
                    print(json.dumps(_by_tag[_req_tag]))
                    sys.exit(0)
                sys.exit(22)
            print(json.dumps(_cfg['latest']))
            sys.exit(0)
        if 'github.com/ollama/ollama/releases/download/' in _bare and _target and _target != '/dev/null':
            if failure == 'download':
                sys.exit(22)
            _asset_files = _cfg.get('asset_files', {})
            _asset_name = _bare.rsplit('/', 1)[-1]
            if _bare in _asset_files:
                _src = pathlib.Path(_asset_files[_bare])
            elif _asset_name in _asset_files:
                _src = pathlib.Path(_asset_files[_asset_name])
            else:
                sys.exit(22)
            _dst = pathlib.Path(_target)
            _dst.parent.mkdir(parents=True, exist_ok=True)
            _dst.write_bytes(_src.read_bytes())
            sys.exit(0)
        if _url.startswith('http://') and '/api/version' in _url:
            if failure == 'readiness':
                sys.exit(22)
            _expected_probe = _cfg.get('expected_probe_url')
            if _expected_probe and _url != _expected_probe:
                sys.exit(22)
            print(json.dumps({'version': _cfg.get('running_version', version)}))
            sys.exit(0)
'''

OLLAMA_SS_SCRIPT = r'''#!/usr/bin/env python3
import json, os, pathlib, sys

root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])
with (root / 'commands.jsonl').open('a') as fh:
    fh.write(json.dumps(['ss', *sys.argv[1:]]) + '\n')

cfg_path = root / 'ollama-ss-config.json'
cfg = json.loads(cfg_path.read_text()) if cfg_path.exists() else {}
active = (root / 'active-af-ollama.service').exists()

if cfg.get('override_output') is not None:
    out = cfg['override_output']
elif active and cfg.get('postready_output') is not None:
    out = cfg['postready_output']
elif not active and cfg.get('prestart_output') is not None:
    out = cfg['prestart_output']
elif active:
    pid = cfg.get('unit_pid', 123)
    out = f'LISTEN 0 4096 127.0.0.1:11434 0.0.0.0:* users:(("ollama",pid={pid},fd=3))'
else:
    out = ''

if out:
    print(out)
'''


class OllamaFixture(InstallerFixture):
    """Isolated InstallerFixture configured with synthetic Ollama releases and mocked ss."""

    def __init__(self):
        super().__init__("ollama")
        self._install_curl_hook()
        self._install_ss_mock()
        self._patch_readiness_attempts()
        real_python = shutil.which("python3") or "/usr/bin/python3"
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            sleep_bin = directory / "sleep"
            sleep_bin.write_text("#!/bin/sh\nexit 0\n")
            sleep_bin.chmod(0o755)
            # Ollama never relies on InstallerFixture's python3 mock hooks (venv/pip/django/palate);
            # calling real python3 directly avoids spawning two Python interpreters per log/helper call.
            py_bin = directory / "python3"
            if py_bin.exists() or py_bin.is_symlink():
                py_bin.unlink()
            py_bin.symlink_to(real_python)
        self.kfd_absent = self.root / "fake-dev/kfd-absent"
        self.kfd_present = self.root / "fake-dev/kfd"
        self.nvidia_ctl_absent = self.root / "fake-dev/nvidiactl-absent"
        self.nvidia_ctl_present = self.root / "fake-dev/nvidiactl"
        self.default_env = {
            "AF_OLLAMA_KFD_DEVICE": str(self.kfd_absent),
            "AF_OLLAMA_NVIDIA_CTL_DEVICE": str(self.nvidia_ctl_absent),
            "AF_TEST_NO_LOCAL_SHA256": "1",
            "AF_TEST_READINESS_ATTEMPTS": "2",
        }
        self.configure_release("0.40.23")

    def prepare_release(self):
        # Ollama tests build their own synthetic .tar.zst/.tgz archives in configure_release().
        # Keep only the minimal sentinel files that InstallerFixture.run() hashes unconditionally.
        (self.root / "release.tar.gz").write_bytes(b"unused-ollama-placeholder")
        (self.root / "influxdb2.tar.gz").write_bytes(b"unused-ollama-placeholder")

    def _install_curl_hook(self):
        old = "elif command in ('curl', 'wget'):\n"
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            path = directory / "curl"
            src = path.read_text()
            assert old in src
            path.write_text(src.replace(old, OLLAMA_CURL_HOOK + "\n    # fallback:\n    if False:\n        pass\n", 1))

    def _install_ss_mock(self):
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            ss_path = directory / "ss"
            ss_path.write_text(OLLAMA_SS_SCRIPT)
            ss_path.chmod(0o755)

    def _patch_readiness_attempts(self):
        """Allow negative readiness tests to run in 2 attempts instead of 30."""
        old = 'attempts="${4:-30}"'
        new = 'attempts="${4:-${AF_TEST_READINESS_ATTEMPTS:-30}}"'
        for rel in ("packages/common.sh", "opt/AetherFlow/packages/common.sh"):
            path = self.root / rel
            src = path.read_text()
            if old in src:
                path.write_text(src.replace(old, new, 1))

    def set_ss_config(self, **kwargs):
        (self.root / "ollama-ss-config.json").write_text(json.dumps(kwargs))

    def set_arch(self, arch: str):
        old = "print('amd64' if '--print-architecture' in arguments else '')"
        new = f"print({arch!r} if '--print-architecture' in arguments else '')"
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            path = directory / "dpkg"
            src = path.read_text()
            assert old in src
            path.write_text(src.replace(old, new, 1))

    def set_existing_accounts(self, *, users=(), groups=()):
        """Make mocked `getent passwd/group <name>` succeed for specified accounts."""
        old = "elif command == 'getent': sys.exit(2)\n"
        replacement = (
            "elif command == 'getent':\n"
            f"    if len(arguments) >= 2 and arguments[0] == 'group' and arguments[1] in {tuple(groups)!r}:\n"
            "        print(arguments[1] + ':x:44:')\n"
            "        sys.exit(0)\n"
            f"    if len(arguments) >= 2 and arguments[0] == 'passwd' and arguments[1] in {tuple(users)!r}:\n"
            "        print(arguments[1] + ':x:999:999::/var/lib/ollama:/usr/sbin/nologin')\n"
            "        sys.exit(0)\n"
            "    sys.exit(2)\n"
        )
        for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            path = directory / "getent"
            src = path.read_text()
            if old in src:
                path.write_text(src.replace(old, replacement, 1))

    def set_existing_groups(self, groups):
        self.set_existing_accounts(groups=groups)

    def configure_release(
        self,
        ver="0.40.23",
        *,
        arch="amd64",
        archive_ext=".tar.zst",
        include_asset_digest=True,
        corrupt_asset_digest=False,
        include_sha256sum=True,
        corrupt_sha256sum=False,
        corrupt_rocm_sha256=False,
        include_rocm=True,
        include_jetpack6=False,
        main_entries=None,
        rocm_entries=None,
        jetpack6_entries=None,
        expected_probe_url=None,
        running_version=None,
        prerelease=False,
        extra_release_padding_kb=0,
    ):
        tag = f"v{ver}"
        base_url = f"https://github.com/ollama/ollama/releases/download/{tag}"
        if main_entries is None:
            bin_payload = f"#!/bin/sh\necho 'ollama version is {ver}'\n".encode()
            main_entries = [
                ("bin", None, 0o755, None, "dir"),
                ("bin/ollama", bin_payload, 0o755),
                ("lib", None, 0o755, None, "dir"),
                ("lib/ollama", None, 0o755, None, "dir"),
                ("lib/ollama/libggml-base.so.0.1", b"fake-ggml-lib\n", 0o644),
                ("lib/ollama/libggml-base.so.0", None, 0o777, "libggml-base.so.0.1"),
                ("lib/ollama/cuda_v12", None, 0o755, None, "dir"),
                ("lib/ollama/cuda_v12/libggml-cuda.so", b"fake-cuda-runner\n", 0o644),
            ]
        if rocm_entries is None:
            rocm_entries = [
                ("lib/ollama/rocm_v7_2/libggml-hip.so", f"rocm-runner-{ver}\n".encode(), 0o644),
            ]
        if jetpack6_entries is None:
            jetpack6_entries = [
                ("lib/ollama/cuda_jetpack6/libggml-cuda.so", f"jetpack6-runner-{ver}\n".encode(), 0o644),
            ]

        compress = _compress_zst if archive_ext == ".tar.zst" else _compress_gz
        main_name = f"ollama-linux-{arch}{archive_ext}"
        rocm_name = f"ollama-linux-amd64-rocm{archive_ext}"
        jetpack6_name = f"ollama-linux-arm64-jetpack6{archive_ext}"

        artifacts_dir = self.root / "ollama-artifacts" / tag / arch
        artifacts_dir.mkdir(parents=True, exist_ok=True)

        main_bytes = compress(_build_tar_bytes(main_entries))
        main_file = artifacts_dir / main_name
        main_file.write_bytes(main_bytes)
        main_sha = hashlib.sha256(main_bytes).hexdigest()

        asset_files = {
            f"{base_url}/{main_name}": str(main_file),
            main_name: str(main_file),
        }
        assets = []
        main_asset = {"name": main_name, "browser_download_url": f"{base_url}/{main_name}"}
        if include_asset_digest:
            main_asset["digest"] = "sha256:" + ("0" * 64 if corrupt_asset_digest else main_sha)
        assets.append(main_asset)

        main_manifest_sha = "0" * 64 if corrupt_sha256sum else main_sha
        sha_lines = [f"{main_manifest_sha}  ./{main_name}"]

        if include_rocm and arch == "amd64":
            rocm_bytes = compress(_build_tar_bytes(rocm_entries))
            rocm_file = artifacts_dir / rocm_name
            rocm_file.write_bytes(rocm_bytes)
            rocm_sha = hashlib.sha256(rocm_bytes).hexdigest()
            asset_files[f"{base_url}/{rocm_name}"] = str(rocm_file)
            asset_files[rocm_name] = str(rocm_file)
            rocm_asset = {"name": rocm_name, "browser_download_url": f"{base_url}/{rocm_name}"}
            if include_asset_digest:
                rocm_asset["digest"] = "sha256:" + ("f" * 64 if corrupt_rocm_sha256 else rocm_sha)
            assets.append(rocm_asset)
            rocm_manifest_sha = "f" * 64 if corrupt_rocm_sha256 else rocm_sha
            sha_lines.append(f"{rocm_manifest_sha}  ./{rocm_name}")

        if include_jetpack6 and arch == "arm64":
            jp_bytes = compress(_build_tar_bytes(jetpack6_entries))
            jp_file = artifacts_dir / jetpack6_name
            jp_file.write_bytes(jp_bytes)
            jp_sha = hashlib.sha256(jp_bytes).hexdigest()
            asset_files[f"{base_url}/{jetpack6_name}"] = str(jp_file)
            asset_files[jetpack6_name] = str(jp_file)
            jp_asset = {"name": jetpack6_name, "browser_download_url": f"{base_url}/{jetpack6_name}"}
            if include_asset_digest:
                jp_asset["digest"] = "sha256:" + jp_sha
            assets.append(jp_asset)
            sha_lines.append(f"{jp_sha}  ./{jetpack6_name}")

        if include_sha256sum:
            sha_file = artifacts_dir / "sha256sum.txt"
            sha_file.write_text("\n".join(sha_lines) + "\n")
            asset_files[f"{base_url}/sha256sum.txt"] = str(sha_file)
            asset_files["sha256sum.txt"] = str(sha_file)
            assets.append({
                "name": "sha256sum.txt",
                "browser_download_url": f"{base_url}/sha256sum.txt",
            })

        release_obj = {
            "tag_name": tag,
            "draft": False,
            "prerelease": prerelease,
            "assets": assets,
        }
        if extra_release_padding_kb > 0:
            release_obj["body"] = "X" * (extra_release_padding_kb * 1024)

        cfg_path = self.root / "ollama-release-config.json"
        if cfg_path.exists():
            cfg = json.loads(cfg_path.read_text())
        else:
            cfg = {"releases_by_tag": {}, "asset_files": {}}
        cfg["latest"] = release_obj
        cfg["releases_by_tag"][tag] = release_obj
        cfg["releases_by_tag"][ver] = release_obj
        cfg["asset_files"].update(asset_files)
        cfg["running_version"] = ver if running_version is None else running_version
        if expected_probe_url is not None:
            cfg["expected_probe_url"] = expected_probe_url
        else:
            cfg.pop("expected_probe_url", None)
        cfg_path.write_text(json.dumps(cfg))

    def run_ollama(self, action="install", **env):
        merged = {**self.default_env, **env}
        return self.run(action, **merged)

    def commands_list(self):
        path = self.root / "commands.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


@unittest.skipUnless(
    os.name == "posix" and shutil.which("bash") and shutil.which("zstd"),
    "Requires Linux Bash and zstd",
)
class OllamaInstallerTests(unittest.TestCase):
    def test_fresh_install_modes_umask077_max_time_logfile_and_layout(self):
        with OllamaFixture() as fx:
            # Verify normalized modes under 0700 AF_JOB_SCRATCH_ROOT + umask 077
            scratch_root = fx.root / "tmp/aetherflow-scratch"
            scratch_root.mkdir(parents=True, exist_ok=True)
            scratch_root.chmod(0o700)

            # Archive with restrictive (0600/0700) and overly permissive (0777) member modes
            entries = [
                ("bin", None, 0o700, None, "dir"),
                ("bin/ollama", b"#!/bin/sh\necho 'ollama version is 0.40.23'\n", 0o700),
                ("lib", None, 0o700, None, "dir"),
                ("lib/ollama", None, 0o700, None, "dir"),
                ("lib/ollama/libggml-base.so.0.1", b"fake-ggml-lib\n", 0o600),
                ("lib/ollama/libggml-base.so.0", None, 0o777, "libggml-base.so.0.1"),
                ("lib/ollama/world-write.dat", b"data\n", 0o666),
                ("lib/ollama/world-exec.so", b"exec\n", 0o777),
            ]
            custom_log = fx.root / "var/log/aetherflow/custom-install-ollama.log"
            fx.configure_release(
                "0.40.23",
                main_entries=entries,
                expected_probe_url="http://127.0.0.1:11434/api/version",
            )
            res = fx.run_ollama(
                "install",
                AF_APP_PORT="9999",
                AF_DOWNLOAD_MAX_TIME="9999",
                AF_JOB_SCRATCH_ROOT=str(scratch_root),
                LOGFILE=str(custom_log),
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertIn("[PROGRESS:100]", res.stdout)
            self.assertTrue(custom_log.is_file())

            # Modes normalized to 0755/0644 even under 0700 scratch + umask 077
            self.assertEqual((fx.root / "opt").stat().st_mode & 0o777, 0o755)
            self.assertEqual((fx.root / "opt/ollama").stat().st_mode & 0o777, 0o755)
            self.assertEqual((fx.root / "opt/ollama/bin").stat().st_mode & 0o777, 0o755)
            self.assertEqual((fx.root / "opt/ollama/lib/ollama").stat().st_mode & 0o777, 0o755)
            binary = fx.root / "opt/ollama/bin/ollama"
            self.assertTrue(binary.is_file())
            self.assertFalse(binary.is_symlink())
            self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
            self.assertEqual((fx.root / "opt/ollama/lib/ollama/libggml-base.so.0.1").stat().st_mode & 0o777, 0o644)
            self.assertEqual((fx.root / "opt/ollama/lib/ollama/world-write.dat").stat().st_mode & 0o777, 0o644)
            self.assertEqual((fx.root / "opt/ollama/lib/ollama/world-exec.so").stat().st_mode & 0o777, 0o755)

            # Intra-archive shared library symlink preserved
            lib_link = fx.root / "opt/ollama/lib/ollama/libggml-base.so.0"
            self.assertTrue(lib_link.is_symlink())
            self.assertEqual(os.readlink(lib_link), "libggml-base.so.0.1")

            # CLI convenience symlink
            cli_link = fx.root / "usr/local/bin/ollama"
            self.assertTrue(cli_link.is_symlink())
            self.assertEqual(os.readlink(cli_link), str(binary))

            # Version receipt and models directory
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")
            self.assertTrue((fx.root / "var/lib/ollama/models").is_dir())

            # Env file enforces loopback 127.0.0.1:11434 (ignores AF_APP_PORT=9999) and documents UnsetEnvironment
            env_file = fx.root / "etc/ollama/ollama.env"
            self.assertEqual(env_file.stat().st_mode & 0o777, 0o640)
            env_text = env_file.read_text()
            self.assertIn("OLLAMA_HOST=127.0.0.1:11434", env_text)
            self.assertIn("UnsetEnvironment=OLLAMA_HOST", env_text)
            self.assertIn("OLLAMA_MODELS=", env_text)
            self.assertNotIn("9999", env_text)

            # Systemd unit hardening, UnsetEnvironment=OLLAMA_HOST, and documented GPU relaxations
            unit = (fx.root / "etc/systemd/system/af-ollama.service").read_text()
            self.assertIn("User=ollama", unit)
            self.assertIn("Group=ollama", unit)
            self.assertNotIn("Environment=OLLAMA_HOST=", unit)
            self.assertIn("UnsetEnvironment=OLLAMA_HOST", unit)
            self.assertGreater(unit.index("UnsetEnvironment=OLLAMA_HOST"), unit.index("EnvironmentFile="))
            self.assertIn("ExecStart=" + str(binary) + " serve", unit)
            self.assertIn("NoNewPrivileges=yes", unit)
            self.assertIn("ProtectSystem=strict", unit)
            self.assertIn("ProtectHome=true", unit)
            self.assertIn("PrivateTmp=yes", unit)
            self.assertIn("PrivateDevices=no", unit)
            self.assertIn("MemoryDenyWriteExecute=no", unit)
            self.assertNotIn("nvidia-modprobe", unit)

            # curl received bounded base budget (<= 1350s, ignoring caller AF_DOWNLOAD_MAX_TIME=9999) + --retry-max-time
            cmds = fx.commands_list()
            dl_cmds = [c for c in cmds if c[0] == "curl" and any("ollama-linux-amd64.tar.zst" in a for a in c[1:])]
            self.assertTrue(dl_cmds, cmds)
            for dl in dl_cmds:
                self.assertIn("--max-time", dl)
                max_time = int(dl[dl.index("--max-time") + 1])
                self.assertGreaterEqual(max_time, 1200)
                self.assertLessEqual(max_time, 1350)
                self.assertIn("--retry-max-time", dl)
                self.assertEqual(dl[dl.index("--retry-max-time") + 1], str(max_time))
            self.assertTrue(
                any(c[0] == "curl" and any("http://127.0.0.1:11434/api/version" in a for a in c[1:]) for c in cmds),
                cmds,
            )
            self.assertTrue(any(c[0] == "ss" for c in cmds), cmds)
            self.assertTrue(fx.lock.is_file())

            # iproute2 installed, no GPU drivers installed via apt; staging and scratch cleaned up
            apt_cmds = [c for c in cmds if c[0] == "apt-get"]
            self.assertTrue(any("iproute2" in c for c in apt_cmds), apt_cmds)
            for c in apt_cmds:
                joined = " ".join(c)
                self.assertNotIn("nvidia", joined)
                self.assertNotIn("rocm", joined)
                self.assertNotIn("cuda", joined)
            self.assertFalse(list((fx.root / "opt").glob(".ollama-stage.*")))
            self.assertFalse(list(scratch_root.glob("ollama-work.*")))

    def test_legacy_tgz_sha256sum_manifest_and_corrupt_manifest_without_digest(self):
        with OllamaFixture() as fx:
            fx.configure_release(
                "0.11.4",
                archive_ext=".tgz",
                include_asset_digest=False,
                include_sha256sum=True,
                expected_probe_url="http://127.0.0.1:11434/api/version",
            )
            res = fx.run_ollama("install", AF_TARGET_VERSION="0.11.4")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.11.4")
            self.assertTrue(fx.lock.is_file())

        # Corrupt sha256sum.txt without GitHub asset digest fails closed before mutation
        with OllamaFixture() as fx:
            fx.configure_release(
                "0.11.4",
                archive_ext=".tgz",
                include_asset_digest=False,
                include_sha256sum=True,
                corrupt_sha256sum=True,
            )
            res = fx.run_ollama("install", AF_TARGET_VERSION="0.11.4")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/ollama").exists())
            self.assertFalse(fx.lock.exists())

    def test_large_release_json_over_140kb_avoids_e2big(self):
        with OllamaFixture() as fx:
            fx.configure_release("0.40.23", extra_release_padding_kb=160)
            res = fx.run_ollama("install")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")
            self.assertTrue(fx.lock.is_file())

    def test_rocm_addon_auto_detect_explicit_flag_gpu_groups_and_max_time(self):
        with OllamaFixture() as fx:
            fx.set_existing_groups(("video", "render"))
            fx.kfd_present.parent.mkdir(parents=True, exist_ok=True)
            fx.kfd_present.touch()
            res = fx.run_ollama("install", AF_OLLAMA_KFD_DEVICE=str(fx.kfd_present))
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.root / "opt/ollama/lib/ollama/rocm_v7_2/libggml-hip.so").is_file())
            cmds = fx.commands_list()
            self.assertIn(["usermod", "-aG", "video", "ollama"], cmds)
            self.assertIn(["usermod", "-aG", "render", "ollama"], cmds)
            main_dls = [c for c in cmds if c[0] == "curl" and any("ollama-linux-amd64.tar.zst" in a for a in c[1:])]
            self.assertTrue(main_dls, cmds)
            # Auto-detected ROCm is optional, so the main archive keeps (almost) the full base budget.
            main_budget = main_dls[0][main_dls[0].index("--max-time") + 1]
            self.assertGreater(int(main_budget), 900)
            self.assertEqual(main_dls[0][main_dls[0].index("--retry-max-time") + 1], main_budget)
            rocm_dls = [c for c in cmds if c[0] == "curl" and any("ollama-linux-amd64-rocm.tar.zst" in a for a in c[1:])]
            self.assertTrue(rocm_dls, cmds)
            self.assertEqual(rocm_dls[0][rocm_dls[0].index("--max-time") + 1], "450")
            self.assertEqual(rocm_dls[0][rocm_dls[0].index("--retry-max-time") + 1], "450")

        with OllamaFixture() as fx:
            res = fx.run_ollama("install", AF_OLLAMA_ROCM="1")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.root / "opt/ollama/lib/ollama/rocm_v7_2/libggml-hip.so").is_file())
            self.assertFalse(any(c[0] == "usermod" for c in fx.commands_list()))
            # An explicitly requested add-on reserves its share of the budget up front.
            explicit_main = [c for c in fx.commands_list() if c[0] == "curl" and any("ollama-linux-amd64.tar.zst" in a for a in c[1:])]
            self.assertEqual(explicit_main[0][explicit_main[0].index("--max-time") + 1], "900")

        with OllamaFixture() as fx:
            fx.kfd_present.parent.mkdir(parents=True, exist_ok=True)
            fx.kfd_present.touch()
            res = fx.run_ollama("install", AF_OLLAMA_KFD_DEVICE=str(fx.kfd_present), AF_OLLAMA_ROCM="0")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((fx.root / "opt/ollama/lib/ollama/rocm_v7_2").exists())

    def test_arm64_selection_rocm_refused_and_jetson_jetpack6(self):
        # arm64 selects ollama-linux-arm64.tar.zst
        with OllamaFixture() as fx:
            fx.set_arch("arm64")
            fx.configure_release("0.40.23", arch="arm64", include_rocm=False)
            res = fx.run_ollama("install")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            cmds = fx.commands_list()
            self.assertTrue(
                any(c[0] == "curl" and any("ollama-linux-arm64.tar.zst" in a for a in c[1:]) for c in cmds),
                cmds,
            )

            # AF_OLLAMA_ROCM=1 refused on arm64 before mutation
            (fx.root / "commands.jsonl").write_text("")
            bad_rocm = fx.run_ollama("reinstall", AF_OLLAMA_ROCM="1")
            self.assertNotEqual(bad_rocm.returncode, 0)
            self.assertEqual(
                [c for c in fx.commands_list() if c[0] in ("apt-get", "curl", "systemctl")],
                [],
            )

        # Jetson arm64 + R36 installs verified jetpack6 add-on
        with OllamaFixture() as fx:
            fx.set_arch("arm64")
            fx.file("etc/nv_tegra_release", "# R36 (release), REVISION: 3.0\n")
            fx.configure_release("0.40.23", arch="arm64", include_rocm=False, include_jetpack6=True)
            res = fx.run_ollama("install")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.root / "opt/ollama/lib/ollama/cuda_jetpack6/libggml-cuda.so").is_file())
            jp_dls = [c for c in fx.commands_list() if c[0] == "curl" and any("jetpack6" in a for a in c[1:])]
            self.assertTrue(jp_dls)
            self.assertEqual(jp_dls[0][jp_dls[0].index("--max-time") + 1], "450")
            self.assertEqual(jp_dls[0][jp_dls[0].index("--retry-max-time") + 1], "450")

        # Non-R36 Jetson logs notice and installs main archive without jetpack6
        with OllamaFixture() as fx:
            fx.set_arch("arm64")
            fx.file("etc/nv_tegra_release", "# R35 (release), REVISION: 4.1\n")
            fx.configure_release("0.40.23", arch="arm64", include_rocm=False, include_jetpack6=True)
            res = fx.run_ollama("install")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertIn("JetPack 6", res.stdout + res.stderr)
            self.assertFalse((fx.root / "opt/ollama/lib/ollama/cuda_jetpack6").exists())

    def test_nvidia_headless_modprobe_execstartpre_presence_and_absence(self):
        # Both /dev/nvidiactl and /usr/bin/nvidia-modprobe present -> ExecStartPre emitted
        with OllamaFixture() as fx:
            fx.nvidia_ctl_present.parent.mkdir(parents=True, exist_ok=True)
            fx.nvidia_ctl_present.touch()
            modprobe = fx.file("usr/bin/nvidia-modprobe", "#!/bin/sh\nexit 0\n")
            modprobe.chmod(0o755)
            res = fx.run_ollama("install", AF_OLLAMA_NVIDIA_CTL_DEVICE=str(fx.nvidia_ctl_present))
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            unit = (fx.root / "etc/systemd/system/af-ollama.service").read_text()
            self.assertIn(f"ExecStartPre=-+{modprobe} -u -c=0", unit)

            # /dev/nvidiactl absent -> ExecStartPre omitted even if binary exists
            res2 = fx.run_ollama("reinstall", AF_OLLAMA_NVIDIA_CTL_DEVICE=str(fx.nvidia_ctl_absent))
            self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
            unit2 = (fx.root / "etc/systemd/system/af-ollama.service").read_text()
            self.assertNotIn("nvidia-modprobe", unit2)

            # /dev/nvidiactl present, binary absent -> ExecStartPre omitted
            modprobe.unlink()
            res3 = fx.run_ollama("reinstall", AF_OLLAMA_NVIDIA_CTL_DEVICE=str(fx.nvidia_ctl_present))
            self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
            unit3 = (fx.root / "etc/systemd/system/af-ollama.service").read_text()
            self.assertNotIn("nvidia-modprobe", unit3)

            # Unsafe nvidia-modprobe overrides (group-writable, symlink, relative) -> omitted with warning
            writable_modprobe = fx.file("usr/bin/nvidia-modprobe-writable", "#!/bin/sh\nexit 0\n")
            writable_modprobe.chmod(0o775)
            res4 = fx.run_ollama(
                "reinstall",
                AF_OLLAMA_NVIDIA_CTL_DEVICE=str(fx.nvidia_ctl_present),
                AF_OLLAMA_NVIDIA_MODPROBE_BIN=str(writable_modprobe),
            )
            self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
            self.assertNotIn("nvidia-modprobe", (fx.root / "etc/systemd/system/af-ollama.service").read_text())
            self.assertIn("Ignoring unsafe or invalid nvidia-modprobe", res4.stdout + res4.stderr)

            good_target = fx.file("usr/bin/nvidia-modprobe-real", "#!/bin/sh\nexit 0\n")
            good_target.chmod(0o755)
            sym_modprobe = fx.root / "usr/bin/nvidia-modprobe-link"
            sym_modprobe.symlink_to(good_target)
            res5 = fx.run_ollama(
                "reinstall",
                AF_OLLAMA_NVIDIA_CTL_DEVICE=str(fx.nvidia_ctl_present),
                AF_OLLAMA_NVIDIA_MODPROBE_BIN=str(sym_modprobe),
            )
            self.assertEqual(res5.returncode, 0, res5.stdout + res5.stderr)
            self.assertNotIn("nvidia-modprobe", (fx.root / "etc/systemd/system/af-ollama.service").read_text())

            res6 = fx.run_ollama(
                "reinstall",
                AF_OLLAMA_NVIDIA_CTL_DEVICE=str(fx.nvidia_ctl_present),
                AF_OLLAMA_NVIDIA_MODPROBE_BIN="relative/nvidia-modprobe",
            )
            self.assertEqual(res6.returncode, 0, res6.stdout + res6.stderr)
            self.assertNotIn("nvidia-modprobe", (fx.root / "etc/systemd/system/af-ollama.service").read_text())

    def test_loopback_contract_refuses_af_bind_address_and_rewrites_retained_host(self):
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            env_file = fx.root / "etc/ollama/ollama.env"

            # Any AF_BIND_ADDRESS other than 127.0.0.1 / 127.0.0.1:11434 is refused before mutation
            for bad_bind in ("0.0.0.0", "0.0.0.0:11434", "127.0.0.1:11435", "192.168.1.50", "[::]", "127.0.0.1:99999"):
                with self.subTest(bad_bind=bad_bind):
                    (fx.root / "commands.jsonl").write_text("")
                    res = fx.run_ollama("reinstall", AF_BIND_ADDRESS=bad_bind)
                    self.assertNotEqual(res.returncode, 0)
                    mutating = [
                        c for c in fx.commands_list()
                        if c[0] in ("apt-get", "curl", "wget", "systemctl", "useradd", "usermod", "chown", "install")
                    ]
                    self.assertEqual(mutating, [])

            # Exported, quoted, non-loopback, non-default port, and duplicate OLLAMA_HOST lines are
            # always rewritten canonically to a single OLLAMA_HOST=127.0.0.1:11434 with a warning.
            env_file.write_text(
                "# Operator custom env\n"
                'export OLLAMA_HOST="0.0.0.0:11434"\n'
                "OLLAMA_HOST='127.0.0.1:11435'\n"
                f"OLLAMA_MODELS={fx.root}/var/lib/ollama/models\n"
                "OLLAMA_MAX_LOADED_MODELS=3\n"
                "OLLAMA_FLASH_ATTENTION=1\n"
            )
            fx.configure_release("0.41.0", expected_probe_url="http://127.0.0.1:11434/api/version")
            upd = fx.run_ollama("update", AF_BIND_ADDRESS="127.0.0.1")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            self.assertIn("Replacing retained OLLAMA_HOST", upd.stdout + upd.stderr)
            env_lines = env_file.read_text().splitlines()
            host_lines = [line for line in env_lines if "OLLAMA_HOST" in line and not line.lstrip().startswith("#")]
            self.assertEqual(host_lines, ["OLLAMA_HOST=127.0.0.1:11434"])
            self.assertIn("OLLAMA_MAX_LOADED_MODELS=3", env_lines)
            self.assertIn("OLLAMA_FLASH_ATTENTION=1", env_lines)

            # AF_BIND_ADDRESS=127.0.0.1:11434 is accepted
            reinst = fx.run_ollama("reinstall", AF_BIND_ADDRESS="127.0.0.1:11434")
            self.assertEqual(reinst.returncode, 0, reinst.stdout + reinst.stderr)
            self.assertIn("OLLAMA_HOST=127.0.0.1:11434", env_file.read_text())

    def test_custom_ollama_models_canonical_rewrite_and_protected_root_rejection(self):
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            env_file = fx.root / "etc/ollama/ollama.env"

            # Valid custom OLLAMA_MODELS (absent leaf, existing parent) with `export` and quotes
            # -> rewritten canonically, leaf dir created 0750, ReadWritePaths updated
            (fx.root / "srv").mkdir(parents=True, exist_ok=True)
            custom_models = fx.root / "srv/ollama-models"
            env_file.write_text(
                "OLLAMA_HOST=127.0.0.1:11434\n"
                f'export OLLAMA_MODELS="{custom_models}"\n'
            )
            res = fx.run_ollama("reinstall")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(custom_models.is_dir())
            self.assertEqual(custom_models.stat().st_mode & 0o777, 0o750)
            env_lines = env_file.read_text().splitlines()
            models_lines = [line for line in env_lines if "OLLAMA_MODELS" in line and not line.lstrip().startswith("#")]
            self.assertEqual(models_lines, [f"OLLAMA_MODELS={custom_models}"])
            unit = (fx.root / "etc/systemd/system/af-ollama.service").read_text()
            self.assertIn(f"ReadWritePaths={fx.root}/var/lib/ollama -{custom_models}", unit)

            # Valid /mnt/<mount>/ollama-models (when /mnt/<mount> exists) -> accepted
            (fx.root / "mnt/ssd1").mkdir(parents=True, exist_ok=True)
            mnt_models = fx.root / "mnt/ssd1/ollama-models"
            env_file.write_text(f"OLLAMA_HOST=127.0.0.1:11434\nOLLAMA_MODELS={mnt_models}\n")
            res_mnt = fx.run_ollama("reinstall")
            self.assertEqual(res_mnt.returncode, 0, res_mnt.stdout + res_mnt.stderr)
            self.assertTrue(mnt_models.is_dir())

            # Pre-existing ollama-owned directory: accepted, mode NOT rewritten (0755 stays 0755)
            pre_owned = fx.root / "srv/pre-owned-models"
            pre_owned.mkdir(parents=True, exist_ok=True)
            pre_owned.chmod(0o755)
            # Ensure mocked `id -u ollama` matches current process uid so ownership check succeeds deterministically
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                id_bin = directory / "id"
                id_bin.write_text(f"#!/bin/sh\necho {os.getuid()}\n")
                id_bin.chmod(0o755)
            env_file.write_text(f"OLLAMA_HOST=127.0.0.1:11434\nOLLAMA_MODELS={pre_owned}\n")
            (fx.root / "commands.jsonl").write_text("")
            res_owned = fx.run_ollama("reinstall")
            self.assertEqual(res_owned.returncode, 0, res_owned.stdout + res_owned.stderr)
            self.assertEqual(pre_owned.stat().st_mode & 0o777, 0o755)
            self.assertFalse(
                any(c[0] in ("chown", "install") and str(pre_owned) in c for c in fx.commands_list()),
                fx.commands_list(),
            )

            # Pre-existing root-owned shared dir (1777): MUST be refused before mutation, mode/owner untouched.
            # Mock `id` to a UID different from os.getuid() AND mock `stat -c %u` to lie and match `id`
            # so we prove af_ollama_require_existing_models_owner uses os.fstat(fd) rather than `stat -c %u`.
            root_shared = fx.root / "srv/shared-root-dir"
            root_shared.mkdir(parents=True, exist_ok=True)
            root_shared.chmod(0o1777)
            mismatch_uid = 999 if os.getuid() != 999 else 998
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                id_bin = directory / "id"
                id_bin.write_text(f"#!/bin/sh\necho {mismatch_uid}\n")
                id_bin.chmod(0o755)
                stat_bin = directory / "stat"
                stat_bin.write_text(
                    "#!/bin/sh\n"
                    f"if [ \"$1\" = '-c' ] && [ \"$2\" = '%u' ] && [ \"$4\" = '{root_shared}' ]; then echo {mismatch_uid}; exit 0; fi\n"
                    "exec /usr/bin/stat \"$@\"\n"
                )
                stat_bin.chmod(0o755)
            env_file.write_text(f"OLLAMA_HOST=127.0.0.1:11434\nOLLAMA_MODELS={root_shared}\n")
            (fx.root / "commands.jsonl").write_text("")
            res_root_shared = fx.run_ollama("reinstall")
            self.assertNotEqual(res_root_shared.returncode, 0)
            self.assertIn("chown", res_root_shared.stdout + res_root_shared.stderr)
            self.assertIn(f"UID {os.getuid()}", res_root_shared.stdout + res_root_shared.stderr)
            self.assertEqual(root_shared.stat().st_mode & 0o7777, 0o1777)
            mutating = [
                c for c in fx.commands_list()
                if c[0] in ("apt-get", "curl", "wget", "systemctl", "useradd", "usermod", "chown", "install")
            ]
            self.assertEqual(mutating, [])

            # Protected roots, first-level dirs, forbidden trees, /mnt/<single>, /media/<single>,
            # /var/lib/<other>, missing parent, % specifiers, whitespace, symlinks -> refused before mutation
            symlink_target = fx.root / "srv/real-models"
            symlink_target.mkdir(parents=True, exist_ok=True)
            symlink_models = fx.root / "srv/linked-models"
            symlink_models.symlink_to(symlink_target)

            bad_paths = (
                "/",
                "/data",
                f"{fx.root}/srv",
                "/mnt",
                f"{fx.root}/etc",
                "/opt",
                "/usr",
                "/var",
                f"{fx.root}/var/ollama-models",
                "/var/lib",
                f"{fx.root}/var/lib/aetherflow/models",
                f"{fx.root}/var/lib/postgresql/data",
                f"{fx.root}/tmp/ollama-models",
                f"{fx.root}/var/tmp/ollama-models",
                "/var/tmp/ollama-models",
                f"{fx.root}/var/log/ollama-models",
                f"{fx.root}/var/cache/ollama-models",
                f"{fx.root}/var/backups/ollama-models",
                f"{fx.root}/var/www/ollama-models",
                f"{fx.root}/install/ollama-models",
                f"{fx.root}/mnt/ssd1",
                f"{fx.root}/media/usb1",
                "/root",
                f"{fx.root}/home/alice/models",
                f"{fx.root}/var/lib/ollama",
                f"{fx.root}/var/lib/ollama/custom",
                f"{fx.root}/srv/missing-parent/ollama-models",
                "/srv/%t/models",
                "/srv/my models",
                # normpath keeps a leading "//", which must not skip the /etc and /home refusals.
                f"/{fx.root}/etc/ollama-models",
                "//home/alice/models",
                str(symlink_models),
            )
            for bad_models in bad_paths:
                with self.subTest(bad_models=bad_models):
                    env_file.write_text(
                        "OLLAMA_HOST=127.0.0.1:11434\n"
                        f"OLLAMA_MODELS={bad_models}\n"
                    )
                    (fx.root / "commands.jsonl").write_text("")
                    bad = fx.run_ollama("reinstall")
                    self.assertNotEqual(bad.returncode, 0, f"Expected refusal for {bad_models}")
                    mutating = [
                        c for c in fx.commands_list()
                        if c[0] in ("apt-get", "curl", "wget", "systemctl", "useradd", "usermod", "chown", "install")
                    ]
                    self.assertEqual(mutating, [])

    def test_update_reinstall_preserves_models_refuses_downgrade_and_keeps_one_backup(self):
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            model_blob = fx.file("var/lib/ollama/models/blobs/sha256-testmodel", "precious-weights\n")
            env_file = fx.root / "etc/ollama/ollama.env"
            env_file.write_text(
                "OLLAMA_HOST=127.0.0.1:11434\n"
                f"OLLAMA_MODELS={fx.root}/var/lib/ollama/models\n"
                "OLLAMA_MAX_LOADED_MODELS=3\n"
            )

            # Update #1 -> 0.41.0
            fx.configure_release("0.41.0", expected_probe_url="http://127.0.0.1:11434/api/version")
            upd1 = fx.run_ollama("update")
            self.assertEqual(upd1.returncode, 0, upd1.stdout + upd1.stderr)
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.41.0")
            self.assertEqual(model_blob.read_text(), "precious-weights\n")

            # Update #2 -> 0.42.0 -> only ONE retained backup kept for multi-GB Ollama
            fx.configure_release("0.42.0", expected_probe_url="http://127.0.0.1:11434/api/version")
            upd2 = fx.run_ollama("update")
            self.assertEqual(upd2.returncode, 0, upd2.stdout + upd2.stderr)
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.42.0")
            self.assertIn("0.42.0", (fx.root / "opt/ollama/bin/ollama").read_text())
            self.assertEqual(model_blob.read_text(), "precious-weights\n")
            self.assertIn("OLLAMA_MAX_LOADED_MODELS=3", env_file.read_text())
            backups = list((fx.root / "opt").glob("ollama.af-backup.*"))
            self.assertEqual(len(backups), 1, backups)

            # Reinstall same version preserves models and env
            reinst = fx.run_ollama("reinstall")
            self.assertEqual(reinst.returncode, 0, reinst.stdout + reinst.stderr)
            self.assertEqual(model_blob.read_text(), "precious-weights\n")
            self.assertIn("OLLAMA_MAX_LOADED_MODELS=3", env_file.read_text())

            # Downgrade refused unless AF_ALLOW_DOWNGRADE=1
            fx.configure_release("0.40.0")
            down = fx.run_ollama("update", AF_TARGET_VERSION="0.40.0")
            self.assertNotEqual(down.returncode, 0)
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.42.0")
            self.assertEqual(model_blob.read_text(), "precious-weights\n")

    def test_second_ollama_conflict_and_post_readiness_ownership_and_version_verify(self):
        # Pre-start conflicts refused before any mutation (reuse one clean fixture)
        with OllamaFixture() as fx:
            # Active upstream ollama.service
            (fx.root / "active-ollama.service").touch()
            res = fx.run_ollama("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/ollama").exists())
            self.assertEqual([c for c in fx.commands_list() if c[0] in ("apt-get", "curl", "useradd")], [])
            (fx.root / "active-ollama.service").unlink()

            # Enabled upstream ollama.service
            (fx.root / "commands.jsonl").write_text("")
            (fx.root / "enabled-ollama.service").touch()
            res = fx.run_ollama("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertEqual([c for c in fx.commands_list() if c[0] in ("apt-get", "curl", "useradd")], [])
            (fx.root / "enabled-ollama.service").unlink()

            # Foreign PID holding port 11434 on pre-start
            (fx.root / "commands.jsonl").write_text("")
            fx.set_ss_config(
                prestart_output='LISTEN 0 4096 127.0.0.1:11434 0.0.0.0:* users:(("ollama",pid=9999,fd=3))',
            )
            res = fx.run_ollama("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/ollama").exists())
            self.assertEqual([c for c in fx.commands_list() if c[0] in ("apt-get", "curl", "useradd")], [])

            # Post-readiness foreign PID on fresh install (empty prestart, foreign postready) -> rolls back
            fx.set_ss_config(
                prestart_output="",
                postready_output='LISTEN 0 4096 127.0.0.1:11434 0.0.0.0:* users:(("ollama",pid=7777,fd=3))',
            )
            res = fx.run_ollama("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/ollama").exists())

        # Update checks: pre-start foreign PID rejected, and /api/version mismatch rolls back
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            fx.configure_release("0.41.0")
            fx.set_ss_config(
                override_output='LISTEN 0 4096 127.0.0.1:11434 0.0.0.0:* users:(("ollama",pid=8888,fd=3))',
            )
            res_pre = fx.run_ollama("update")
            self.assertNotEqual(res_pre.returncode, 0)
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")

            # Reset ss to normal (unit PID 123 owns 11434), simulate stale /api/version response -> rolls back
            fx.set_ss_config()
            fx.configure_release("0.41.0", running_version="0.40.23")
            res_ver = fx.run_ollama("update")
            self.assertNotEqual(res_ver.returncode, 0)
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")
            self.assertTrue((fx.root / "active-af-ollama.service").exists())

    def test_disk_space_preflight_fails_before_mutation(self):
        with OllamaFixture() as fx:
            # 99999 MB (~100 GB) fails if smaller, or mock df to report low free space (512 MB = 524288 KB)
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                df_bin = directory / "df"
                df_bin.write_text(
                    "#!/bin/sh\n"
                    "case \"$1\" in\n"
                    "  -PT) printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/mock ext4 1048576 524288 524288 50%% /\\n' ;;\n"
                    "  -Pk) printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/mock 1048576 524288 524288 50%% /\\n' ;;\n"
                    "  -Pi) printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/mock 100000 1000 99000 1%% /\\n' ;;\n"
                    "  *) exec /usr/bin/df \"$@\" ;;\n"
                    "esac\n"
                )
                df_bin.chmod(0o755)
            res = fx.run_ollama("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Insufficient free disk space", res.stdout + res.stderr)
            mutating = [
                c for c in fx.commands_list()
                if c[0] in ("apt-get", "curl", "wget", "useradd", "usermod", "chown", "install")
                or (c[0] == "systemctl" and len(c) > 1 and c[1] not in ("is-active", "is-enabled", "show"))
            ]
            self.assertEqual(mutating, [])

    def test_checksum_mismatch_and_missing_digest_fail_before_mutation(self):
        with OllamaFixture() as fx:
            fx.configure_release("0.40.23", include_asset_digest=True, corrupt_asset_digest=True)
            res = fx.run_ollama("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/ollama").exists())
            self.assertFalse(fx.lock.exists())

        with OllamaFixture() as fx:
            fx.configure_release("0.40.23", include_asset_digest=False, include_sha256sum=False)
            res = fx.run_ollama("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/ollama").exists())
            self.assertFalse(fx.lock.exists())

        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            (fx.root / "commands.jsonl").write_text("")
            fx.configure_release("0.41.0", include_asset_digest=True, corrupt_rocm_sha256=True)
            res = fx.run_ollama("update", AF_OLLAMA_ROCM="1")
            self.assertNotEqual(res.returncode, 0)
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")
            self.assertFalse(any(c[0] == "systemctl" and "stop" in c for c in fx.commands_list()))

    def test_malicious_archive_entries_rejected_before_mutation_main_and_rocm(self):
        main_cases = (
            ("traversal", [("../escape.txt", b"evil", 0o644), ("bin/ollama", b"x", 0o755)]),
            ("absolute", [("/etc/pwned", b"evil", 0o644), ("bin/ollama", b"x", 0o755)]),
            ("escaping-symlink", [("lib/ollama/bad.so", None, 0o777, "../../../etc/passwd"), ("bin/ollama", b"x", 0o755)]),
            ("hardlink", [("bin/ollama", b"x", 0o755), ("lib/ollama/hl.so", None, 0o644, "bin/ollama", "hardlink")]),
        )
        with OllamaFixture() as fx:
            for label, entries in main_cases:
                with self.subTest(archive="main", case=label):
                    fx.configure_release("0.40.23", main_entries=entries)
                    res = fx.run_ollama("install")
                    self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                    self.assertFalse((fx.root / "opt/ollama").exists())
                    self.assertFalse(fx.lock.exists())

        rocm_cases = (
            ("rocm-hardlink", [("lib/ollama/rocm/hl.so", None, 0o644, "/etc/passwd", "hardlink")]),
            ("rocm-escaping-symlink", [("lib/ollama/rocm/bad.so", None, 0o777, "../../../../etc/passwd")]),
        )
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            for label, rocm_entries in rocm_cases:
                with self.subTest(archive="rocm", case=label):
                    fx.configure_release("0.41.0", rocm_entries=rocm_entries)
                    res = fx.run_ollama("update", AF_OLLAMA_ROCM="1")
                    self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                    self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")

    def test_failed_activation_rolls_back_fresh_and_update(self):
        with OllamaFixture() as fx:
            res = fx.run_ollama("install", AF_FIXTURE_FAILURE="readiness")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/ollama").exists())
            self.assertFalse((fx.root / "usr/local/bin/ollama").exists())
            self.assertFalse((fx.root / "usr/local/bin/ollama").is_symlink())
            self.assertFalse((fx.root / "etc/systemd/system/af-ollama.service").exists())
            self.assertFalse((fx.root / "etc/ollama/ollama.env").exists())

        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            model_blob = fx.file("var/lib/ollama/models/blobs/sha256-keep", "keep-me\n")
            prev_bin = (fx.root / "opt/ollama/bin/ollama").read_text()
            prev_env = (fx.root / "etc/ollama/ollama.env").read_text()
            prev_unit = (fx.root / "etc/systemd/system/af-ollama.service").read_text()

            fx.configure_release("0.41.0")
            failed = fx.run_ollama("update", AF_FIXTURE_FAILURE="readiness")
            self.assertNotEqual(failed.returncode, 0)
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")
            self.assertEqual((fx.root / "opt/ollama/bin/ollama").read_text(), prev_bin)
            self.assertEqual((fx.root / "etc/ollama/ollama.env").read_text(), prev_env)
            self.assertEqual((fx.root / "etc/systemd/system/af-ollama.service").read_text(), prev_unit)
            self.assertEqual(model_blob.read_text(), "keep-me\n")
            self.assertTrue((fx.root / "active-af-ollama.service").exists())

    def test_retained_uninstall_delete_data_userdel_symlink_safety_and_foreign_cli(self):
        # Foreign /usr/local/bin/ollama preserved across install and uninstall
        with OllamaFixture() as fx:
            foreign_cli = fx.file("usr/local/bin/ollama", "#!/bin/sh\necho foreign\n")
            foreign_cli.chmod(0o755)
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            self.assertFalse(foreign_cli.is_symlink())
            self.assertEqual(foreign_cli.read_text(), "#!/bin/sh\necho foreign\n")

            rem = fx.run_ollama("remove", DELETE_DATA="false")
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertTrue(foreign_cli.is_file())
            self.assertEqual(foreign_cli.read_text(), "#!/bin/sh\necho foreign\n")

        # Retained uninstall vs DELETE_DATA=true (with userdel + single daemon-reload + custom LOGFILE)
        with OllamaFixture() as fx:
            fx.set_existing_accounts(users=("ollama",), groups=("ollama",))
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            fx.configure_release("0.41.0")
            self.assertEqual(fx.run_ollama("update").returncode, 0)
            self.assertTrue(list((fx.root / "opt").glob("ollama.af-backup.*")))

            model_blob = fx.file("var/lib/ollama/models/blobs/sha256-retained", "weights\n")
            env_file = fx.root / "etc/ollama/ollama.env"
            env_before = env_file.read_text()

            (fx.root / "commands.jsonl").write_text("")
            rem_log = fx.root / "var/log/aetherflow/custom-remove-ollama.log"
            rem = fx.run_ollama("remove", DELETE_DATA="false", LOGFILE=str(rem_log))
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertTrue(rem_log.is_file())
            self.assertFalse((fx.root / "opt/ollama").exists())
            self.assertFalse((fx.root / "usr/local/bin/ollama").exists())
            self.assertFalse((fx.root / "usr/local/bin/ollama").is_symlink())
            self.assertFalse((fx.root / "etc/systemd/system/af-ollama.service").exists())
            self.assertFalse(fx.lock.exists())
            self.assertTrue((fx.root / "install/.ollama.retained").is_file())
            self.assertEqual(model_blob.read_text(), "weights\n")
            self.assertEqual(env_file.read_text(), env_before)
            cmds = fx.commands_list()
            self.assertFalse(any(c[0] == "userdel" for c in cmds))
            # No redundant daemon-reload (only once via purge_systemd_unit)
            self.assertEqual(cmds.count(["systemctl", "daemon-reload"]), 1, cmds)

            # Explicit purge (DELETE_DATA=true) calls userdel/groupdel and removes everything
            (fx.root / "commands.jsonl").write_text("")
            purge = fx.run_ollama("remove", DELETE_DATA="true")
            self.assertEqual(purge.returncode, 0, purge.stdout + purge.stderr)
            self.assertFalse((fx.root / "var/lib/ollama").exists())
            self.assertFalse((fx.root / "etc/ollama").exists())
            self.assertFalse(list((fx.root / "opt").glob("ollama.af-backup.*")))
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "install/.ollama.retained").exists())
            purge_cmds = fx.commands_list()
            self.assertIn(["userdel", "ollama"], purge_cmds)
            self.assertIn(["groupdel", "ollama"], purge_cmds)

        # Symlinked /opt/ollama at removal unlinks only the symlink, leaving target untouched
        with OllamaFixture() as fx:
            outside = fx.root / "srv/unrelated-tree"
            outside.mkdir(parents=True, exist_ok=True)
            outside_ver = outside / ".af-version"
            outside_ver.write_text("do-not-delete\n")
            outside_data = outside / "precious.txt"
            outside_data.write_text("still-here\n")
            opt_ollama = fx.root / "opt/ollama"
            opt_ollama.symlink_to(outside, target_is_directory=True)

            rem = fx.run_ollama("remove", DELETE_DATA="false")
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertFalse(opt_ollama.is_symlink())
            self.assertFalse(opt_ollama.exists())
            self.assertEqual(outside_ver.read_text(), "do-not-delete\n")
            self.assertEqual(outside_data.read_text(), "still-here\n")

    def test_download_wall_clock_budget_and_stale_dir_sweep(self):
        # Dynamic wall-clock budget clamps max_time to (3600 - elapsed - 900) / 2 and fails early when too small
        with OllamaFixture() as fx:
            res = fx.run_ollama("install", AF_OLLAMA_TEST_ELAPSED_SECS="1500", AF_DOWNLOAD_MAX_TIME="9999")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            dl_cmds = [c for c in fx.commands_list() if c[0] == "curl" and any("ollama-linux-amd64.tar.zst" in a for a in c[1:])]
            self.assertTrue(dl_cmds)
            budget = int(dl_cmds[0][dl_cmds[0].index("--max-time") + 1])
            self.assertLessEqual(budget, 600)
            self.assertGreaterEqual(budget, 590)
            self.assertEqual(dl_cmds[0][dl_cmds[0].index("--retry-max-time") + 1], str(budget))

            # Insufficient remaining wall-clock budget (< 300 s per attempt after 900 s reserve) fails early
            (fx.root / "commands.jsonl").write_text("")
            res_low = fx.run_ollama("reinstall", AF_OLLAMA_TEST_ELAPSED_SECS="2200")
            self.assertNotEqual(res_low.returncode, 0)
            self.assertIn("Insufficient remaining wall-clock budget", res_low.stdout + res_low.stderr)
            self.assertFalse(
                any(c[0] == "curl" and any("ollama-linux-amd64.tar.zst" in a for a in c[1:]) for c in fx.commands_list())
            )

        # Stale-dir sweep removes root-owned non-symlink stage/work dirs, skips symlinks and non-root dirs
        with OllamaFixture() as fx:
            scratch_root = fx.root / "var/tmp/aetherflow-scratch"
            scratch_root.mkdir(parents=True, exist_ok=True)
            stale_stage = fx.root / "opt/.ollama-stage.OLD111"
            stale_stage.mkdir(parents=True, exist_ok=True)
            (stale_stage / "leftover").write_text("old\n")

            stale_work = scratch_root / "ollama-work.OLD222"
            stale_work.mkdir(parents=True, exist_ok=True)
            (stale_work / "leftover.tar").write_text("old\n")

            symlink_target = fx.root / "srv/precious-stage-target"
            symlink_target.mkdir(parents=True, exist_ok=True)
            (symlink_target / "keep.txt").write_text("untouched\n")
            stale_symlink = fx.root / "opt/.ollama-stage.SYMLNK"
            stale_symlink.symlink_to(symlink_target, target_is_directory=True)

            foreign_stage = fx.root / "opt/.ollama-stage.FORGN1"
            foreign_stage.mkdir(parents=True, exist_ok=True)
            (foreign_stage / "keep.txt").write_text("foreign\n")
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                stat_bin = directory / "stat"
                stat_bin.write_text(
                    "#!/bin/sh\n"
                    f"if [ \"$1\" = '-c' ] && [ \"$2\" = '%u' ] && [ \"$4\" = '{foreign_stage}' ]; then echo 65534; exit 0; fi\n"
                    "exec /usr/bin/stat \"$@\"\n"
                )
                stat_bin.chmod(0o755)

            # A directory touched recently may belong to a run still in progress and must be kept.
            recent_work = scratch_root / "ollama-work.RECENT"
            recent_work.mkdir(parents=True, exist_ok=True)
            old_time = time.time() - 6 * 3600
            for stale in (stale_stage, stale_work, stale_stage.parent / ".ollama-stage.FORGN1"):
                if stale.exists():
                    os.utime(stale, (old_time, old_time))
            res = fx.run_ollama("install", AF_JOB_SCRATCH_ROOT=str(scratch_root))
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(recent_work.is_dir())
            self.assertFalse(stale_stage.exists())
            self.assertFalse(stale_work.exists())
            self.assertTrue(stale_symlink.is_symlink())
            self.assertEqual((symlink_target / "keep.txt").read_text(), "untouched\n")
            self.assertTrue(foreign_stage.is_dir())
            self.assertEqual((foreign_stage / "keep.txt").read_text(), "foreign\n")

    def test_auto_detected_rocm_keeps_full_main_download_budget(self):
        with OllamaFixture() as fx:
            fx.kfd_present.parent.mkdir(parents=True, exist_ok=True)
            fx.kfd_present.touch()
            res = fx.run_ollama("install", AF_OLLAMA_KFD_DEVICE=str(fx.kfd_present))
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            curl_cmds = [c for c in fx.commands_list() if c[0] == "curl" and "--max-time" in c]
            main = [c for c in curl_cmds if any(a.endswith("ollama-linux-amd64.tar.zst") for a in c[1:])]
            rocm = [c for c in curl_cmds if any("rocm" in a for a in c[1:])]
            self.assertTrue(main and rocm, curl_cmds)
            # Optional (auto-detected) ROCm must not shrink the main archive budget.
            # (real elapsed seconds shave a little off max_safe = (3600 - elapsed - 900) / 2)
            self.assertGreater(int(main[0][main[0].index("--max-time") + 1]), 900)
            self.assertEqual(rocm[0][rocm[0].index("--max-time") + 1], "450")

    def test_group_writable_or_symlinked_scratch_root_is_refused(self):
        with OllamaFixture() as fx:
            writable_root = fx.root / "var/tmp/shared-scratch"
            writable_root.mkdir(parents=True, exist_ok=True)
            writable_root.chmod(0o777)
            real_root = fx.root / "var/tmp/real-scratch"
            real_root.mkdir(parents=True, exist_ok=True)
            real_root.chmod(0o700)
            linked_root = fx.root / "var/tmp/linked-scratch"
            linked_root.symlink_to(real_root, target_is_directory=True)
            for bad_root in (writable_root, linked_root):
                with self.subTest(scratch_root=str(bad_root)):
                    (fx.root / "commands.jsonl").write_text("")
                    res = fx.run_ollama("install", AF_JOB_SCRATCH_ROOT=str(bad_root))
                    self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                    self.assertIn("Scratch root", res.stdout + res.stderr)
                    self.assertFalse(list(writable_root.glob("ollama-work.*")))
                    self.assertFalse(list(real_root.glob("ollama-work.*")))

    def test_disk_preflight_same_fs_combined_and_rocm_auto_fallback(self):
        def _install_df_mock(fx, avail_mb):
            avail_kb = avail_mb * 1024
            total_kb = avail_kb * 2
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                df_bin = directory / "df"
                df_bin.write_text(
                    "#!/bin/sh\n"
                    "case \"$1\" in\n"
                    f"  -PT) printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/mock ext4 {total_kb} {avail_kb} {avail_kb} 50%% /\\n' ;;\n"
                    f"  -Pk) printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/mock {total_kb} {avail_kb} {avail_kb} 50%% /\\n' ;;\n"
                    "  -Pi) printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/mock 100000 1000 99000 1%% /\\n' ;;\n"
                    "  *) exec /usr/bin/df \"$@\" ;;\n"
                    "esac\n"
                )
                df_bin.chmod(0o755)

        # Same filesystem: 13000 MB fails base install (requires 7168 + 6144 = 13312 MB combined);
        # 13500 MB passes base install.
        with OllamaFixture() as fx:
            _install_df_mock(fx, 13000)
            res = fx.run_ollama("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Insufficient free disk space", res.stdout + res.stderr)

            # Different filesystems (`stat -c %d` returns distinct device IDs):
            # 6000 MB fails /opt (requires 6144 MB), while 7500 MB passes both scratch (7168) and /opt (6144).
            opt_dir = str(fx.root / "opt")
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                stat_bin = directory / "stat"
                stat_bin.write_text(
                    "#!/bin/sh\n"
                    "if [ \"$1\" = '-c' ] && [ \"$2\" = '%d' ]; then\n"
                    f"  case \"$4\" in '{opt_dir}'*) echo 200 ;; *) echo 100 ;; esac\n"
                    "  exit 0\n"
                    "fi\n"
                    "exec /usr/bin/stat \"$@\"\n"
                )
                stat_bin.chmod(0o755)
            _install_df_mock(fx, 6000)
            res_diff_low = fx.run_ollama("install")
            self.assertNotEqual(res_diff_low.returncode, 0)
            self.assertIn("Insufficient free disk space", res_diff_low.stdout + res_diff_low.stderr)

            _install_df_mock(fx, 7500)
            res_diff = fx.run_ollama("install")
            self.assertEqual(res_diff.returncode, 0, res_diff.stdout + res_diff.stderr)

        # JetPack 6 on same filesystem requires 7168 + 8192 = 15360 MB combined:
        # 15000 MB fails, 15500 MB passes.
        with OllamaFixture() as fx:
            fx.set_arch("arm64")
            fx.file("etc/nv_tegra_release", "# R36 (release), REVISION: 3.0\n")
            fx.configure_release("0.40.23", arch="arm64", include_rocm=False, include_jetpack6=True)
            _install_df_mock(fx, 15000)
            res_jp_low = fx.run_ollama("install")
            self.assertNotEqual(res_jp_low.returncode, 0)
            self.assertIn("Insufficient free disk space", res_jp_low.stdout + res_jp_low.stderr)

            _install_df_mock(fx, 15500)
            res_jp_ok = fx.run_ollama("install")
            self.assertEqual(res_jp_ok.returncode, 0, res_jp_ok.stdout + res_jp_ok.stderr)

        # Auto-detected ROCm falls back to base-only with warning when space is between
        # base (13312 MB) and ROCm (7168 + 12288 = 19456 MB).
        with OllamaFixture() as fx:
            _install_df_mock(fx, 15000)
            fx.kfd_present.parent.mkdir(parents=True, exist_ok=True)
            fx.kfd_present.touch()
            res_auto = fx.run_ollama("install", AF_OLLAMA_KFD_DEVICE=str(fx.kfd_present))
            self.assertEqual(res_auto.returncode, 0, res_auto.stdout + res_auto.stderr)
            self.assertIn("falling back to base", res_auto.stdout + res_auto.stderr)
            self.assertFalse((fx.root / "opt/ollama/lib/ollama/rocm_v7_2").exists())

            # Explicit AF_OLLAMA_ROCM=1 does NOT fall back: fails at 19000 MB (< 19456), passes at 19600 MB
            _install_df_mock(fx, 19000)
            (fx.root / "commands.jsonl").write_text("")
            res_explicit = fx.run_ollama("reinstall", AF_OLLAMA_ROCM="1")
            self.assertNotEqual(res_explicit.returncode, 0)
            self.assertIn("Insufficient free disk space", res_explicit.stdout + res_explicit.stderr)

            _install_df_mock(fx, 19600)
            res_explicit_ok = fx.run_ollama("reinstall", AF_OLLAMA_ROCM="1")
            self.assertEqual(res_explicit_ok.returncode, 0, res_explicit_ok.stdout + res_explicit_ok.stderr)
            self.assertTrue((fx.root / "opt/ollama/lib/ollama/rocm_v7_2/libggml-hip.so").is_file())

    def test_ss_unavailable_proc_fallback_and_upstream_activating_reloading(self):
        # Upstream ollama.service in activating or reloading state is refused before mutation
        for state in ("activating", "reloading"):
            with self.subTest(upstream_state=state):
                with OllamaFixture() as fx:
                    old = "    elif operation == 'is-active':\n"
                    patch = (
                        "    elif operation == 'is-active':\n"
                        f"        if names == ['ollama.service']:\n"
                        f"            if '--quiet' not in arguments and '-q' not in arguments:\n"
                        f"                print({state!r})\n"
                        "            sys.exit(3)\n"
                    )
                    for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                        sc = directory / "systemctl"
                        sc.write_text(sc.read_text().replace(old, patch, 1))
                    res = fx.run_ollama("install")
                    self.assertNotEqual(res.returncode, 0)
                    self.assertIn(state, res.stdout + res.stderr)
                    self.assertEqual([c for c in fx.commands_list() if c[0] in ("apt-get", "curl", "useradd")], [])

        # ss unavailable -> /proc/net/tcp{,6} fallback
        with OllamaFixture() as fx:
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                ss_bin = directory / "ss"
                if ss_bin.exists() or ss_bin.is_symlink():
                    ss_bin.unlink()

            proc_root = fx.root / "fake-proc"
            (proc_root / "net").mkdir(parents=True, exist_ok=True)
            header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            # Port 11434 == 0x2CAA
            line_v4 = "   0: 0100007F:2CAA 00000000:0000 0A 00000000:00000000 00:00000000 00000000   999        0 55555 1 0\n"
            line_v6 = "   0: 00000000000000000000000001000000:2CAA 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000   999        0 66666 1 0\n"

            # 1) Prestart with foreign listener in /proc/net/tcp while af-ollama inactive -> refused before mutation
            (proc_root / "net/tcp").write_text(header + line_v4)
            (proc_root / "net/tcp6").write_text(header)
            res_foreign = fx.run_ollama("install", AF_PROC_ROOT=str(proc_root))
            self.assertNotEqual(res_foreign.returncode, 0)
            self.assertIn("/proc/net/tcp", res_foreign.stdout + res_foreign.stderr)
            self.assertEqual([c for c in fx.commands_list() if c[0] in ("apt-get", "curl", "useradd")], [])

            # 2) Prestart clean, postready owned by unit PID 123 (hook systemctl restart to populate proc/net/tcp + fd)
            (proc_root / "net/tcp").write_text(header)
            (proc_root / "net/tcp6").write_text(header)
            fd_dir = proc_root / "123/fd"
            fd_dir.mkdir(parents=True, exist_ok=True)
            (fd_dir / "3").symlink_to("socket:[55555]")
            old_mark = "(root / ('active-' + service_unit)).touch()"
            new_mark = (
                "(root / ('active-' + service_unit)).touch()\n"
                "                if service_unit == 'af-ollama.service' and os.environ.get('AF_PROC_WRITE_ON_START') == '1':\n"
                f"                    (pathlib.Path(os.environ['AF_PROC_ROOT']) / 'net/tcp').write_text({(header + line_v4)!r})"
            )
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                sc = directory / "systemctl"
                sc.write_text(sc.read_text().replace(old_mark, new_mark, 1))
            res_ok = fx.run_ollama("install", AF_PROC_ROOT=str(proc_root), AF_PROC_WRITE_ON_START="1")
            self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)

            # 3) ALL listening inodes on 11434 must belong to unit: add second unowned inode in tcp6 -> refused!
            (proc_root / "net/tcp").write_text(header + line_v4)
            (proc_root / "net/tcp6").write_text(header + line_v6)
            res_partial = fx.run_ollama("reinstall", AF_PROC_ROOT=str(proc_root))
            self.assertNotEqual(res_partial.returncode, 0)
            self.assertIn("66666", res_partial.stdout + res_partial.stderr)

            # Adding socket:[66666] to PID 123's fds makes ALL inodes owned -> succeeds
            (fd_dir / "4").symlink_to("socket:[66666]")
            res_all_owned = fx.run_ollama("reinstall", AF_PROC_ROOT=str(proc_root))
            self.assertEqual(res_all_owned.returncode, 0, res_all_owned.stdout + res_all_owned.stderr)

            # 4) Neither ss nor /proc/net/tcp{,6} readable -> prints warning and completes
            empty_proc = fx.root / "empty-proc"
            empty_proc.mkdir(parents=True, exist_ok=True)
            res_warn = fx.run_ollama("reinstall", AF_PROC_ROOT=str(empty_proc))
            self.assertEqual(res_warn.returncode, 0, res_warn.stdout + res_warn.stderr)
            self.assertIn("ss is unavailable", res_warn.stdout + res_warn.stderr)

    def test_staged_dir_cleaned_up_when_stage_app_archive_fails_before_mv(self):
        with OllamaFixture() as fx:
            # Simulate a failure inside stage_app_archive between its EXIT trap takeover and mv -T
            # inside the disposable fixture copy of common.sh (never the real repo).
            marker = '    mkdir "$AF_ARCHIVE_BACKUP/release"\n'
            patched = 0
            for rel in ("packages/common.sh", "opt/AetherFlow/packages/common.sh"):
                common_copy = fx.root / rel
                src = common_copy.read_text()
                if marker in src:
                    common_copy.write_text(src.replace(marker, '    mkdir "$AF_ARCHIVE_BACKUP/release"\n    return 1\n', 1))
                    patched += 1
            self.assertGreater(patched, 0)

            res = fx.run_ollama("install")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(list((fx.root / "opt").glob(".ollama-stage.*")))
            self.assertFalse(fx.lock.exists())

    def test_remover_mountpoint_precheck_keep_home_and_retention_logs(self):
        with OllamaFixture() as fx:
            fx.set_existing_accounts(users=("ollama",), groups=("ollama",))
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            fx.configure_release("0.41.0")
            self.assertEqual(fx.run_ollama("update").returncode, 0)
            self.assertTrue(list((fx.root / "opt").glob("ollama.af-backup.*")))

            # Configure a custom OLLAMA_MODELS outside /var/lib/ollama and an unrelated /home/ollama
            (fx.root / "srv").mkdir(parents=True, exist_ok=True)
            custom_models = fx.root / "srv/custom-models"
            custom_models.mkdir(parents=True, exist_ok=True)
            (fx.root / "etc/ollama/ollama.env").write_text(
                f"OLLAMA_HOST=127.0.0.1:11434\nOLLAMA_MODELS={custom_models}\n"
            )
            unrelated_home = fx.file("home/ollama/unrelated.txt", "keep-home-file\n")

            # Install a logging mock `mountpoint` so we can verify primary /proc/self/mountinfo
            # does NOT call `mountpoint` and fallback DOES call it when mountinfo is unreadable.
            models_mount = str(fx.root / "var/lib/ollama/models")
            mp_log = fx.root / "mountpoint-calls.log"
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                mp_bin = directory / "mountpoint"
                mp_bin.write_text(
                    "#!/bin/sh\n"
                    f"printf '%s\\n' \"$*\" >> '{mp_log}'\n"
                    f"for arg in \"$@\"; do if [ \"$arg\" = '{models_mount}' ]; then exit 0; fi; done\n"
                    "exit 1\n"
                )
                mp_bin.chmod(0o755)

            # 1a) Primary /proc/self/mountinfo check (via AF_TEST_MOUNTINFO) refuses mount under /var/lib/ollama
            #     BEFORE any mutation without invoking `mountpoint`.
            mountinfo_models = fx.file(
                "fake-mountinfo-models",
                f"22 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n"
                f"45 22 0:42 / {models_mount} rw,relatime - nfs4 server:/models rw\n",
            )
            (fx.root / "commands.jsonl").write_text("")
            res_mp = fx.run_ollama("remove", DELETE_DATA="true", AF_TEST_MOUNTINFO=str(mountinfo_models))
            self.assertNotEqual(res_mp.returncode, 0)
            self.assertIn("mounted filesystem", res_mp.stdout + res_mp.stderr)
            self.assertIn(models_mount, res_mp.stdout + res_mp.stderr)
            self.assertFalse(mp_log.exists(), "Primary mountinfo check must not invoke mountpoint")
            self.assertTrue((fx.root / "opt/ollama/bin/ollama").is_file())
            self.assertTrue((fx.root / "etc/systemd/system/af-ollama.service").is_file())
            self.assertTrue(fx.lock.is_file())
            self.assertEqual([c for c in fx.commands_list() if c[0] in ("systemctl", "userdel", "groupdel")], [])

            # 1b) Mountinfo octal unescaping (\040 -> space) detects mountpoints containing spaces
            spaced_escaped = f"{models_mount}/disk\\040one"
            mountinfo_spaced = fx.file(
                "fake-mountinfo-spaced",
                f"22 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n"
                f"46 22 0:43 / {spaced_escaped} rw,relatime - ext4 /dev/sdb1 rw\n",
            )
            (fx.root / "commands.jsonl").write_text("")
            res_spaced = fx.run_ollama("remove", DELETE_DATA="true", AF_TEST_MOUNTINFO=str(mountinfo_spaced))
            self.assertNotEqual(res_spaced.returncode, 0)
            self.assertIn(f"{models_mount}/disk one", res_spaced.stdout + res_spaced.stderr)
            self.assertFalse(mp_log.exists(), "Primary mountinfo check must not invoke mountpoint")
            self.assertEqual([c for c in fx.commands_list() if c[0] in ("systemctl", "userdel", "groupdel")], [])

            # 1c) Unreadable mountinfo falls back to `mountpoint -q` and still refuses BEFORE any mutation
            (fx.root / "commands.jsonl").write_text("")
            res_fb = fx.run_ollama(
                "remove",
                DELETE_DATA="true",
                AF_TEST_MOUNTINFO=str(fx.root / "nonexistent-mountinfo"),
            )
            self.assertNotEqual(res_fb.returncode, 0)
            self.assertIn("mounted filesystem", res_fb.stdout + res_fb.stderr)
            self.assertTrue(mp_log.exists(), "Fallback must invoke mountpoint when mountinfo is unreadable")
            self.assertEqual([c for c in fx.commands_list() if c[0] in ("systemctl", "userdel", "groupdel")], [])

            # Clean mountinfo (no mounts under /var/lib/ollama or /etc/ollama) for remaining checks
            mp_log.unlink(missing_ok=True)
            mountinfo_clean = fx.file(
                "fake-mountinfo-clean",
                "22 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n",
            )

            # 2) DELETE_DATA=false logs retained custom OLLAMA_MODELS and retained /opt/ollama.af-backup.* paths
            res_keep = fx.run_ollama("remove", DELETE_DATA="false", AF_TEST_MOUNTINFO=str(mountinfo_clean))
            self.assertEqual(res_keep.returncode, 0, res_keep.stdout + res_keep.stderr)
            keep_out = res_keep.stdout + res_keep.stderr
            self.assertIn(str(custom_models), keep_out)
            self.assertIn("ollama.af-backup.", keep_out)

            # 3) DELETE_DATA=true purges /var/lib/ollama, logs retained custom OLLAMA_MODELS, and keeps /home/ollama
            (fx.root / "commands.jsonl").write_text("")
            res_purge = fx.run_ollama("remove", DELETE_DATA="true", AF_TEST_MOUNTINFO=str(mountinfo_clean))
            self.assertEqual(res_purge.returncode, 0, res_purge.stdout + res_purge.stderr)
            mp_calls = mp_log.read_text().splitlines() if mp_log.exists() else []
            self.assertFalse(
                any(models_mount in call for call in mp_calls),
                f"Clean mountinfo pre-check must not traverse subdirectories with mountpoint: {mp_calls}",
            )
            self.assertIn(str(custom_models), res_purge.stdout + res_purge.stderr)
            self.assertTrue(custom_models.is_dir())
            self.assertEqual(unrelated_home.read_text(), "keep-home-file\n")
            purge_cmds = fx.commands_list()
            self.assertIn(["userdel", "ollama"], purge_cmds)
            self.assertIn(["groupdel", "ollama"], purge_cmds)

    def test_models_dir_symlink_outside_data_root_refused_preplant_race_and_remover_safe(self):
        # 1) Pre-planted /var/lib/ollama/models -> <outside dir>: refused before mutation,
        #    outside dir mode/owner/contents untouched.
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            outside = fx.root / "srv/outside-etc-like"
            outside.mkdir(parents=True, exist_ok=True)
            outside.chmod(0o755)
            sentinel = outside / "passwd.sentinel"
            sentinel.write_text("root:x:0:0:root:/root:/bin/bash\n")
            before_stat = os.lstat(outside)

            models_dir = fx.root / "var/lib/ollama/models"
            shutil.rmtree(models_dir)
            models_dir.symlink_to(outside, target_is_directory=True)

            (fx.root / "commands.jsonl").write_text("")
            fx.configure_release("0.41.0")
            res_pre = fx.run_ollama("update")
            self.assertNotEqual(res_pre.returncode, 0, res_pre.stdout + res_pre.stderr)
            pre_out = res_pre.stdout + res_pre.stderr
            self.assertIn(str(models_dir), pre_out)
            self.assertIn("OLLAMA_MODELS=", pre_out)
            self.assertIn(str(fx.root / "etc/ollama/ollama.env"), pre_out)
            after_stat = os.lstat(outside)
            self.assertEqual(after_stat.st_mode & 0o7777, 0o755)
            self.assertEqual((after_stat.st_uid, after_stat.st_gid), (before_stat.st_uid, before_stat.st_gid))
            self.assertEqual(sentinel.read_text(), "root:x:0:0:root:/root:/bin/bash\n")
            mutating = [
                c for c in fx.commands_list()
                if c[0] in ("apt-get", "curl", "wget", "systemctl", "useradd", "usermod", "chown", "install")
            ]
            self.assertEqual(mutating, [])

        # 2) Mid-install race: /var/lib/ollama/models swapped to symlink -> <outside dir>
        #    AFTER preflight passes (during download while service is running) ->
        #    stage_app_archive stops service first, O_NOFOLLOW walker refuses post-stop,
        #    outside dir mode/owner/contents untouched, update rolls back cleanly.
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            outside = fx.root / "srv/outside-race-target"
            outside.mkdir(parents=True, exist_ok=True)
            outside.chmod(0o755)
            sentinel = outside / "keep.txt"
            sentinel.write_text("untouched-by-race\n")
            before_stat = os.lstat(outside)

            models_dir = fx.root / "var/lib/ollama/models"
            # Hook mocked `systemctl stop` (inside stage_app_archive) to simulate the service user
            # having swapped /var/lib/ollama/models -> outside after preflight passed.
            old_stop = "(root / ('active-' + unit)).unlink(missing_ok=True)"
            race_patch = (
                "(root / ('active-' + unit)).unlink(missing_ok=True)\n"
                "            if unit == 'af-ollama.service' and os.environ.get('AF_TEST_PLANT_MODELS_SYMLINK'):\n"
                "                _m = root / 'var/lib/ollama/models'\n"
                "                if _m.is_symlink() or _m.is_file(): _m.unlink()\n"
                "                elif _m.is_dir(): shutil.rmtree(_m)\n"
                "                _m.symlink_to(os.environ['AF_TEST_PLANT_MODELS_SYMLINK'], target_is_directory=True)"
            )
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                sc = directory / "systemctl"
                src = sc.read_text()
                self.assertIn(old_stop, src)
                sc.write_text(src.replace(old_stop, race_patch, 1))

            (fx.root / "commands.jsonl").write_text("")
            fx.configure_release("0.41.0")
            res_race = fx.run_ollama("update", AF_TEST_PLANT_MODELS_SYMLINK=str(outside))
            self.assertNotEqual(res_race.returncode, 0, res_race.stdout + res_race.stderr)
            self.assertIn("symlink", (res_race.stdout + res_race.stderr).lower())
            after_stat = os.lstat(outside)
            self.assertEqual(after_stat.st_mode & 0o7777, 0o755)
            self.assertEqual((after_stat.st_uid, after_stat.st_gid), (before_stat.st_uid, before_stat.st_gid))
            self.assertEqual(sentinel.read_text(), "untouched-by-race\n")
            # Rolled back to 0.40.23 and restarted
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")
            self.assertTrue((fx.root / "active-af-ollama.service").exists())

            # Verify install -d was never passed var/lib/ollama/models and ran only AFTER systemctl stop
            cmds = fx.commands_list()
            self.assertFalse(
                any(c[0] == "install" and str(models_dir) in c for c in cmds),
                cmds,
            )
            stop_idxs = [i for i, c in enumerate(cmds) if c[0] == "systemctl" and "stop" in c]
            data_install_idxs = [
                i for i, c in enumerate(cmds) if c[0] == "install" and str(fx.root / "var/lib/ollama") in c
            ]
            self.assertTrue(stop_idxs and data_install_idxs, cmds)
            self.assertLess(stop_idxs[0], data_install_idxs[0], cmds)

            # 3) Remover DELETE_DATA=true with /var/lib/ollama/models -> <outside dir>
            #    unlinks the symlink and removes /var/lib/ollama without touching <outside dir>.
            self.assertTrue(models_dir.is_symlink())
            rem = fx.run_ollama("remove", DELETE_DATA="true")
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertFalse((fx.root / "var/lib/ollama").exists())
            after_rem_stat = os.lstat(outside)
            self.assertEqual(after_rem_stat.st_mode & 0o7777, 0o755)
            self.assertEqual((after_rem_stat.st_uid, after_rem_stat.st_gid), (before_stat.st_uid, before_stat.st_gid))
            self.assertEqual(sentinel.read_text(), "untouched-by-race\n")

        # 4) Custom OLLAMA_MODELS: absent leaf uses `chown -h`, and mid-install symlink race
        #    at custom OLLAMA_MODELS refuses without modifying outside target.
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            (fx.root / "srv").mkdir(parents=True, exist_ok=True)
            custom_leaf = fx.root / "srv/custom-models-r5"
            env_file = fx.root / "etc/ollama/ollama.env"
            env_file.write_text(f"OLLAMA_HOST=127.0.0.1:11434\nOLLAMA_MODELS={custom_leaf}\n")
            (fx.root / "commands.jsonl").write_text("")
            res_custom = fx.run_ollama("reinstall")
            self.assertEqual(res_custom.returncode, 0, res_custom.stdout + res_custom.stderr)
            self.assertTrue(custom_leaf.is_dir())
            self.assertEqual(custom_leaf.stat().st_mode & 0o777, 0o750)
            cmds = fx.commands_list()
            self.assertIn(["chown", "-h", "ollama:ollama", "--", str(custom_leaf)], cmds)
            self.assertFalse(
                any(c[0] == "install" and str(fx.root / "var/lib/ollama/models") in c for c in cmds),
                cmds,
            )

            # Mid-install symlink race on custom OLLAMA_MODELS leaf
            outside_custom = fx.root / "srv/outside-custom-target"
            outside_custom.mkdir(parents=True, exist_ok=True)
            outside_custom.chmod(0o755)
            custom_sentinel = outside_custom / "secret.txt"
            custom_sentinel.write_text("do-not-touch\n")
            before_custom_stat = os.lstat(outside_custom)
            raced_leaf = fx.root / "srv/raced-custom-leaf"
            env_file.write_text(f"OLLAMA_HOST=127.0.0.1:11434\nOLLAMA_MODELS={raced_leaf}\n")

            old_stop = "(root / ('active-' + unit)).unlink(missing_ok=True)"
            custom_race_patch = (
                "(root / ('active-' + unit)).unlink(missing_ok=True)\n"
                "            if unit == 'af-ollama.service' and os.environ.get('AF_TEST_PLANT_CUSTOM_SYMLINK'):\n"
                "                _c = pathlib.Path(os.environ['AF_TEST_PLANT_CUSTOM_PATH'])\n"
                "                if not _c.exists() and not _c.is_symlink():\n"
                "                    _c.symlink_to(os.environ['AF_TEST_PLANT_CUSTOM_SYMLINK'], target_is_directory=True)"
            )
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                sc = directory / "systemctl"
                src = sc.read_text()
                self.assertIn(old_stop, src)
                sc.write_text(src.replace(old_stop, custom_race_patch, 1))

            fx.configure_release("0.41.0")
            res_custom_race = fx.run_ollama(
                "update",
                AF_TEST_PLANT_CUSTOM_PATH=str(raced_leaf),
                AF_TEST_PLANT_CUSTOM_SYMLINK=str(outside_custom),
            )
            self.assertNotEqual(res_custom_race.returncode, 0, res_custom_race.stdout + res_custom_race.stderr)
            after_custom_stat = os.lstat(outside_custom)
            self.assertEqual(after_custom_stat.st_mode & 0o7777, 0o755)
            self.assertEqual(
                (after_custom_stat.st_uid, after_custom_stat.st_gid),
                (before_custom_stat.st_uid, before_custom_stat.st_gid),
            )
            self.assertEqual(custom_sentinel.read_text(), "do-not-touch\n")
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")
            self.assertTrue((fx.root / "active-af-ollama.service").exists())

    def test_data_dir_xdev_ownership_skips_owned_hardlinks_and_mountpoints(self):
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            owned_blob = fx.file("var/lib/ollama/models/blobs/sha256-already-owned", "weights\n")

            # 1) Already-owned files/dirs are NOT chowned again (ctime preserved, zero chown commands on /var/lib/ollama)
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                id_bin = directory / "id"
                id_bin.write_text(
                    "#!/bin/sh\n"
                    f"if [ \"$1\" = '-g' ]; then echo {os.getgid()}; else echo {os.getuid()}; fi\n"
                )
                id_bin.chmod(0o755)
            blob_ctime_before = os.lstat(owned_blob).st_ctime_ns
            models_ctime_before = os.lstat(fx.root / "var/lib/ollama/models").st_ctime_ns
            (fx.root / "commands.jsonl").write_text("")
            fx.configure_release("0.41.0")
            upd_owned = fx.run_ollama("update")
            self.assertEqual(upd_owned.returncode, 0, upd_owned.stdout + upd_owned.stderr)
            data_root_str = str(fx.root / "var/lib/ollama")
            data_chowns = [
                c for c in fx.commands_list()
                if c[0] == "chown" and any(data_root_str in arg for arg in c[1:])
            ]
            self.assertEqual(data_chowns, [], f"Already-owned entries must not be chowned again: {data_chowns}")
            self.assertEqual(os.lstat(owned_blob).st_ctime_ns, blob_ctime_before)
            self.assertEqual(os.lstat(fx.root / "var/lib/ollama/models").st_ctime_ns, models_ctime_before)

            # 2) Unowned files ARE chowned, hardlinked non-dirs are SKIPPED with count warning,
            #    and a mocked mount point under models is NOT crossed and does NOT abort the update.
            mismatch_id = 9999 if os.getuid() != 9999 and os.getgid() != 9999 else 9998
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                id_bin = directory / "id"
                id_bin.write_text(f"#!/bin/sh\necho {mismatch_id}\n")
                id_bin.chmod(0o755)

            unowned_blob = fx.file("var/lib/ollama/models/blobs/sha256-unowned", "new-weights\n")
            hl_outside = fx.file("srv/outside-hardlink-src", "shared-inode\n")
            hl_inside = fx.root / "var/lib/ollama/models/blobs/sha256-hardlink"
            os.link(hl_outside, hl_inside)
            mnt_dir = fx.root / "var/lib/ollama/models/nfs-mount"
            mnt_inner = fx.file("var/lib/ollama/models/nfs-mount/ro-blob", "nfs-data\n")
            mountinfo_sub = fx.file(
                "fake-mountinfo-submount",
                f"22 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n"
                f"49 22 0:49 / {mnt_dir} ro,relatime - nfs4 server:/ro-models ro\n",
            )

            (fx.root / "commands.jsonl").write_text("")
            fx.configure_release("0.42.0")
            upd_xdev = fx.run_ollama("update", AF_TEST_MOUNTINFO=str(mountinfo_sub))
            self.assertEqual(upd_xdev.returncode, 0, upd_xdev.stdout + upd_xdev.stderr)
            out_xdev = upd_xdev.stdout + upd_xdev.stderr
            self.assertIn("Skipping mount point", out_xdev)
            self.assertIn(str(mnt_dir), out_xdev)
            self.assertIn("Skipped 1 hardlinked", out_xdev)

            cmds = fx.commands_list()
            self.assertIn(["chown", "-h", "ollama:ollama", "--", str(unowned_blob)], cmds)
            self.assertFalse(
                any(c[0] == "chown" and str(hl_inside) in c for c in cmds),
                f"Hardlinked file must not be chowned: {cmds}",
            )
            self.assertFalse(
                any(c[0] == "chown" and (str(mnt_dir) in c or str(mnt_inner) in c) for c in cmds),
                f"Mount point and its contents must not be chowned: {cmds}",
            )

            # 3) A mount point directly at /var/lib/ollama/models also does not abort reinstall
            mountinfo_models_root = fx.file(
                "fake-mountinfo-models-root",
                f"22 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n"
                f"50 22 0:50 / {fx.root / 'var/lib/ollama/models'} ro,relatime - nfs4 server:/models ro\n",
            )
            (fx.root / "commands.jsonl").write_text("")
            reinst_mp = fx.run_ollama("reinstall", AF_TEST_MOUNTINFO=str(mountinfo_models_root))
            self.assertEqual(reinst_mp.returncode, 0, reinst_mp.stdout + reinst_mp.stderr)
            models_str = str(fx.root / "var/lib/ollama/models")
            self.assertFalse(
                any(c[0] == "chown" and any(models_str in arg for arg in c[1:]) for c in fx.commands_list()),
                fx.commands_list(),
            )

    def test_ensure_dir_nofollow_direct_edge_cases_and_grandparent_race(self):
        # Extract the exact af_ollama_ensure_dir_nofollow function from installpackage-ollama
        installer_lines = (ROOT / "packages/package/install/installpackage-ollama").read_text().splitlines()
        start_idx = next(i for i, l in enumerate(installer_lines) if l == "af_ollama_ensure_dir_nofollow() {")
        end_idx = next(i for i in range(start_idx + 1, len(installer_lines)) if installer_lines[i] == "}")
        fn_src = "\n".join(installer_lines[start_idx : end_idx + 1])

        import tempfile

        with tempfile.TemporaryDirectory(prefix="af-ollama-walker-", dir="/var/tmp") as td:
            base = Path(td)
            harness = base / "call-walker.sh"
            harness.write_text(
                "#!/bin/bash\n"
                "set -euo pipefail\n"
                "print_error() { printf 'ERROR: %s\\n' \"$*\" >&2; }\n"
                "print_warn() { printf 'WARN: %s\\n' \"$*\" >&2; }\n"
                + fn_src
                + "\n"
                + 'af_ollama_ensure_dir_nofollow "$@"\n'
            )
            harness.chmod(0o755)
            current_user = subprocess.check_output(["id", "-un"], text=True).strip()
            clean_env = {
                "PATH": "/usr/local/bin:/usr/bin:/bin",
                "HOME": str(base),
            }

            def run_walker(base_dir, rel_path, mode="0750", owner=current_user, create_only="1"):
                return subprocess.run(
                    ["bash", str(harness), str(base_dir), rel_path, mode, owner, create_only],
                    env=clean_env,
                    capture_output=True,
                    text=True,
                    timeout=15,
                )

            work = base / "work"
            work.mkdir()

            # 1) create_only=1 against existing dir, regular file, and FIFO
            existing_dir = work / "existing-dir"
            existing_dir.mkdir()
            r_dir = run_walker(work, "existing-dir", create_only="1")
            self.assertNotEqual(r_dir.returncode, 0)
            self.assertIn("already exists", r_dir.stderr)
            self.assertIn(str(existing_dir), r_dir.stderr)

            existing_file = work / "existing-file"
            existing_file.write_text("file\n")
            r_file = run_walker(work, "existing-file", create_only="1")
            self.assertNotEqual(r_file.returncode, 0)
            self.assertIn("already exists", r_file.stderr)
            self.assertIn(str(existing_file), r_file.stderr)

            existing_fifo = work / "existing-fifo"
            os.mkfifo(existing_fifo)
            r_fifo = run_walker(work, "existing-fifo", create_only="1")
            self.assertNotEqual(r_fifo.returncode, 0)
            self.assertIn("already exists", r_fifo.stderr)
            self.assertIn(str(existing_fifo), r_fifo.stderr)

            # 2) rel_path starting with '/' or containing '//' refused
            for bad_rel in ("/leading-slash", "a//b", "trailing/"):
                with self.subTest(bad_rel=bad_rel):
                    r_bad = run_walker(work, bad_rel, create_only="0")
                    self.assertNotEqual(r_bad.returncode, 0)
                    self.assertIn("Unsafe relative directory path", r_bad.stderr)

            # 3) Symlinked ancestor of a custom parent refused before creating leaf
            outside = base / "outside"
            (outside / "b").mkdir(parents=True)
            srv = base / "srv"
            srv.mkdir()
            (srv / "a").symlink_to(outside, target_is_directory=True)
            r_sym_anc = run_walker(srv / "a/b", "leaf", create_only="1")
            self.assertNotEqual(r_sym_anc.returncode, 0)
            self.assertIn("Refusing symlink or non-directory component", r_sym_anc.stderr)
            self.assertIn(str(srv / "a"), r_sym_anc.stderr)
            self.assertFalse((outside / "b/leaf").exists())

            # 4) fchown OSError cleanup when running unprivileged: newly created dir is rmdir'd, no traceback
            if os.geteuid() != 0:
                r_eperm = run_walker(work, "rollback-on-fchown-err", owner="root", create_only="1")
                self.assertNotEqual(r_eperm.returncode, 0)
                self.assertIn("Failed to set ownership or permissions", r_eperm.stderr)
                self.assertNotIn("Traceback", r_eperm.stderr)
                self.assertFalse((work / "rollback-on-fchown-err").exists())

        # 5) Full-installer grandparent symlink race for custom OLLAMA_MODELS (srv/a/b/leaf with a -> outside)
        with OllamaFixture() as fx:
            self.assertEqual(fx.run_ollama("install").returncode, 0)
            outside_gp = fx.root / "srv/outside-gp-target"
            (outside_gp / "b").mkdir(parents=True, exist_ok=True)
            outside_gp.chmod(0o755)
            (outside_gp / "b").chmod(0o755)
            gp_sentinel = outside_gp / "b/sentinel.txt"
            gp_sentinel.write_text("untouched-grandparent\n")

            gp_a = fx.root / "srv/a"
            (gp_a / "b").mkdir(parents=True, exist_ok=True)
            gp_leaf = gp_a / "b/leaf"
            env_file = fx.root / "etc/ollama/ollama.env"
            env_file.write_text(f"OLLAMA_HOST=127.0.0.1:11434\nOLLAMA_MODELS={gp_leaf}\n")

            old_stop = "(root / ('active-' + unit)).unlink(missing_ok=True)"
            gp_race_patch = (
                "(root / ('active-' + unit)).unlink(missing_ok=True)\n"
                "            if unit == 'af-ollama.service' and os.environ.get('AF_TEST_SWAP_GP_A'):\n"
                "                _a = pathlib.Path(os.environ['AF_TEST_SWAP_GP_A'])\n"
                "                if _a.is_dir() and not _a.is_symlink(): shutil.rmtree(_a)\n"
                "                if not _a.exists() and not _a.is_symlink():\n"
                "                    _a.symlink_to(os.environ['AF_TEST_SWAP_GP_TARGET'], target_is_directory=True)"
            )
            for directory in (fx.commands, fx.root / "usr/bin", fx.root / "usr/sbin"):
                sc = directory / "systemctl"
                src = sc.read_text()
                self.assertIn(old_stop, src)
                sc.write_text(src.replace(old_stop, gp_race_patch, 1))

            fx.configure_release("0.41.0")
            res_gp = fx.run_ollama(
                "update",
                AF_TEST_SWAP_GP_A=str(gp_a),
                AF_TEST_SWAP_GP_TARGET=str(outside_gp),
            )
            self.assertNotEqual(res_gp.returncode, 0, res_gp.stdout + res_gp.stderr)
            gp_out = res_gp.stdout + res_gp.stderr
            self.assertIn("Refusing symlink or non-directory component", gp_out)
            self.assertIn(str(gp_a), gp_out)
            self.assertFalse((outside_gp / "b/leaf").exists())
            self.assertEqual(gp_sentinel.read_text(), "untouched-grandparent\n")
            self.assertEqual((fx.root / "opt/ollama/.af-version").read_text().strip(), "0.40.23")
            self.assertTrue((fx.root / "active-af-ollama.service").exists())


if __name__ == "__main__":
    unittest.main()
