#!/usr/bin/env python3
"""Isolated unit tests for the MediaMTX Marketplace installer and uninstaller.

Covers:
- Fresh install: every listener explicit, none on 0.0.0.0/wildcard by default,
  no colliding ports (8888/8000/8001/1935/9997/9998/9999), hlsAllowOrigins
  locked to gateway origin (or [] fallback), unit hardening, file modes,
  progress milestones, AF_EMIT_READINESS_RECORD=1, no credential leakage.
- Auth: separate `publisher` (publish-only) and `viewer` (read/playback-only),
  optional loopback-only anonymous `any` read/playback (`AF_MEDIAMTX_ANON_READ`),
  loopback-only `admin`, SHA-256 hashes matching private 0600 credentials file,
  zero anonymous publish anywhere.
- Exposure opt-in (`AF_MEDIAMTX_EXPOSE`): opens exact firewall rules via
  af_firewall_sync_package_ports, persists AF_APP_PORT + protocol ports +
  exposure + anon_read in mediamtx.env, replaces on new value, closes all rules
  on empty string "", WebRTC HTTP signaling remains loopback-only.
- Strict input validation: rejects invalid protocols, multiline/CR inputs,
  ports with leading zeros, duplicate ports, and versions < 1.22.0.
- Update: preserves operator `paths:`, `pathDefaults:`, custom global keys,
  custom named users, and credentials; strips deprecated listener/CORS/auth
  alias keys with a warning; refuses non-empty legacy per-path auth/IP
  restriction keys before stopping the service; refuses downgrades;
  sanitizes YAML parse errors without leaking credentials.
- Pre-stop validation: runs `--validate-conf` as `mediamtx` with minimal env
  (`runuser -u mediamtx -- env -i ...`) BEFORE stopping the running service,
  sanitizing/redacting credentials from failure messages.
- Post-start listener verification: parses `ss` sockets for the service PID and
  fails + rolls back on any unconfigured port or unexposed non-loopback socket.
- Integrity: dual verification (GitHub asset digest + checksums.sha256),
  `no-api` direct checksums.sha256 fallback, checksums.sha256 digest mismatch /
  bad format, private 0700 download scratch dir immunity to sibling manifests.
- Credentials lifecycle: rotation requires both AF_KEEP_EXISTING_SECRETS=0 and
  AF_FORCE_PASSWORD_ROTATION=1; incomplete or CRLF creds fail closed; legacy
  2-cred upgrade generates `viewer` while preserving `publisher` and `admin`.
- Path safety & user/group lifecycle: symlink/hardlink refusal on install and
  remove; pre-existing `mediamtx` group without user; fresh-install rollback
  cleans up created user, /etc/mediamtx, and /var/lib/mediamtx.
- Firewall transactionality: partial sync failure and post-firewall lock
  failure roll back firewall rules to prior state (or closed on fresh install);
  retained-uninstall fresh install warns clearly before reopening ports.
- Uninstall vs purge: retained uninstall keeps /etc/mediamtx and /var/lib/mediamtx
  while closing firewall rules; purge removes data, config, user, and closes
  firewall rules.
"""

from __future__ import annotations

import base64
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import socket
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture, common_functions  # noqa: E402
from test_package_firewall_ports import _make_stateful_ufw_stub  # noqa: E402

def _find_real_mediamtx_binary() -> Path | None:
    env_bin = os.environ.get("AF_MEDIAMTX_REAL_BIN", "").strip()
    candidates = [env_bin] if env_bin else []
    which_bin = shutil.which("mediamtx")
    if which_bin:
        candidates.append(which_bin)
    for cand in candidates:
        p = Path(cand)
        if p.is_file() and os.access(p, os.X_OK):
            return p
    return None


def _sha256_b64(password: str) -> str:
    return "sha256:" + base64.b64encode(hashlib.sha256(password.encode("utf-8")).digest()).decode("ascii")


def _parse_kv_file(path: Path) -> dict[str, str]:
    data: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or "=" not in stripped:
            continue
        k, v = stripped.split("=", 1)
        data[k.strip()] = v.strip()
    return data


def _read_commands(root: Path) -> list[list[str]]:
    path = root / "commands.jsonl"
    if not path.is_file():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


class MediaMTXFixture(InstallerFixture):
    """InstallerFixture extended with realistic MediaMTX GitHub API/checksums, UFW, runuser, ss, and user/group mocks."""

    def __init__(
        self,
        *,
        ufw_active: bool = True,
        user_exists: bool = False,
        group_exists: bool = False,
        base_domain: str = "fixture.example",
        use_real_github_latest_tag: bool = False,
    ):
        super().__init__("mediamtx")
        self._base_domain = base_domain
        self._patch_base_domain(base_domain)
        if use_real_github_latest_tag:
            self._restore_real_github_latest_tag()
        self._inject_mediamtx_binary_into_release()
        self.ufw_state_file = self.root / "ufw-state.json"
        self.ufw_log_file = self.root / "ufw-calls.jsonl"
        self.ufw_state_file.write_text(
            json.dumps({
                "active": ufw_active,
                "ipv6": True,
                "rules": [
                    {
                        "to": "22/tcp",
                        "v6": False,
                        "action": "ALLOW IN",
                        "from": "Anywhere",
                        "comment": "Operator SSH",
                    },
                    {
                        "to": "22/tcp",
                        "v6": True,
                        "action": "ALLOW IN",
                        "from": "Anywhere (v6)",
                        "comment": "Operator SSH",
                    },
                ],
            }),
            encoding="utf-8",
        )
        self.ufw_log_file.write_text("", encoding="utf-8")
        self._install_ufw_shim()
        self._install_curl_shim()
        self._install_runuser_shim()
        self._install_ss_shim()
        self._install_user_group_shims(user_exists=user_exists, group_exists=group_exists)

    def _patch_base_domain(self, domain: str) -> None:
        for rel in ("opt/AetherFlow/packages/common.sh", "packages/common.sh"):
            p = self.root / rel
            text = p.read_text(encoding="utf-8")
            replacement = (
                f"get_base_domain() {{ printf '%s\\n' '{domain}'; }}"
                if domain
                else "get_base_domain() { return 1; }"
            )
            text = text.replace("get_base_domain() { printf 'fixture.example\\n'; }", replacement)
            p.write_text(text, encoding="utf-8")

    def _restore_real_github_latest_tag(self) -> None:
        real_fn = self.rewrite(common_functions("github_latest_tag"))
        for rel in ("opt/AetherFlow/packages/common.sh", "packages/common.sh"):
            p = self.root / rel
            with p.open("a", encoding="utf-8") as fh:
                fh.write("\n" + real_fn + "\n")

    def _install_shim(self, name: str, script: str) -> None:
        p = self.commands / name
        p.write_text(script, encoding="utf-8")
        p.chmod(0o755)
        for directory in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(p, directory / name)
            (directory / name).chmod(0o755)

    def _install_ufw_shim(self) -> None:
        real_ufw_dir = self.root / "real-ufw"
        real_ufw_dir.mkdir(exist_ok=True)
        _make_stateful_ufw_stub(real_ufw_dir, self.ufw_state_file, self.ufw_log_file)
        py = sys.executable
        wrapper = f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
fail_after = os.environ.get("AF_MTX_TEST_UFW_FAIL_AFTER_ALLOW", "")
if fail_after.isdigit() and args and args[0] == "allow":
    counter_path = root / "ufw-allow-count"
    count = int(counter_path.read_text()) if counter_path.exists() else 0
    count += 1
    counter_path.write_text(str(count))
    if count > int(fail_after):
        sys.stderr.write("ERROR: simulated ufw failure mid-sync\\n")
        sys.exit(1)
os.execv(str(root / "real-ufw/ufw"), ["ufw", *args])
"""
        self._install_shim("ufw", wrapper)

    def _inject_mediamtx_binary_into_release(self) -> None:
        tar_path = self.root / "release.tar.gz"
        exe_bytes = (self.root / "host-command").read_bytes()
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as tf:
            ti = tarfile.TarInfo("mediamtx")
            ti.size = len(exe_bytes)
            ti.mode = 0o755
            tf.addfile(ti, io.BytesIO(exe_bytes))
            yml = b"hls: true\nhlsAddress: :8888\n"
            ti_yml = tarfile.TarInfo("mediamtx.yml")
            ti_yml.size = len(yml)
            ti_yml.mode = 0o644
            tf.addfile(ti_yml, io.BytesIO(yml))
        tar_path.write_bytes(buf.getvalue())

    def _install_curl_shim(self) -> None:
        real_curl_dir = self.root / "real-curl"
        real_curl_dir.mkdir(exist_ok=True)
        shutil.copyfile(self.root / "host-command", real_curl_dir / "curl")
        (real_curl_dir / "curl").chmod(0o755)

        py = sys.executable
        curl_script = f"""#!{py}
import hashlib, json, os, pathlib, re, sys

root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
failure = os.environ.get("AF_FIXTURE_FAILURE", "")
mode = os.environ.get("AF_MTX_TEST_INTEGRITY_MODE", "dual")

with (root / "commands.jsonl").open("a", encoding="utf-8") as lf:
    lf.write(json.dumps(["curl", *args]) + "\\n")

url = next((a for a in args if a.startswith("http")), "")
m_tag = re.search(r"/releases/(?:tags|download)/v([^/]+)", url)
version = m_tag.group(1) if m_tag else os.environ.get("AF_FIXTURE_VERSION", "2.1.0")
target = None
for opt in ("-o", "--output"):
    if opt in args:
        target = args[args.index(opt) + 1]

# Consume stdin config if -K - is used (never log secrets)
for idx, a in enumerate(args):
    if (a in ("-K", "--config") and idx + 1 < len(args) and args[idx + 1] == "-") or a in ("-K-", "--config=-"):
        stdin_cfg = sys.stdin.read()
        if "/v3/config/global/get" in url:
            if failure == "readiness":
                sys.exit(22)
            creds_file = root / "etc/mediamtx/credentials"
            expected_pass = ""
            if creds_file.is_file():
                for line in creds_file.read_text(encoding="utf-8").splitlines():
                    if line.startswith("MEDIAMTX_ADMIN_PASS="):
                        expected_pass = line.split("=", 1)[1].strip()
            expected_line = f'user = "admin:{{expected_pass}}"'
            if not expected_pass or expected_line not in stdin_cfg:
                sys.stderr.write("unauthorized\\n")
                sys.exit(22)
            sys.stdout.write(json.dumps({{"api": True, "hls": True}}) + "\\n")
            sys.exit(0)

# HLS probe: MediaMTX returns 404 on unknown root path "/"
if "127.0.0.1:" in url and "/v3/" not in url and any("http_code" in a for a in args):
    if failure == "readiness":
        sys.stdout.write("000")
        sys.exit(7)
    sys.stdout.write("404")
    sys.exit(0)

# GitHub release API metadata
if "api.github.com/repos/bluenviron/mediamtx/releases/tags/" in url:
    if mode in ("no-api", "no-api-missing-checksums"):
        sys.exit(22)
    payload = (root / "release.tar.gz").read_bytes()
    real_digest = hashlib.sha256(payload).hexdigest()
    asset_name = f"mediamtx_v{{version}}_linux_amd64.tar.gz"
    asset_url = f"https://github.com/bluenviron/mediamtx/releases/download/v{{version}}/{{asset_name}}"
    checksums_url = f"https://github.com/bluenviron/mediamtx/releases/download/v{{version}}/checksums.sha256"

    if mode == "bad-checksums-file":
        checksums_bytes = (f"{{'0' * 64}} *{{asset_name}}\\n").encode()
    else:
        checksums_bytes = (f"{{real_digest}} *{{asset_name}}\\n").encode()
    checksums_digest = hashlib.sha256(checksums_bytes).hexdigest()

    assets = []
    asset_entry = {{"name": asset_name, "browser_download_url": asset_url}}
    if mode == "bad-release-digest":
        asset_entry["digest"] = "sha256:" + ("f" * 64)
    elif mode != "missing-all":
        asset_entry["digest"] = "sha256:" + real_digest
    assets.append(asset_entry)

    if mode in ("dual", "bad-release-digest", "bad-checksums-file", "bad-checksums-digest", "bad-checksums-digest-format"):
        cs_digest_field = "sha256:" + checksums_digest
        if mode == "bad-checksums-digest":
            cs_digest_field = "sha256:" + ("a" * 64)
        elif mode == "bad-checksums-digest-format":
            cs_digest_field = "md5:" + ("a" * 32)
        assets.append({{
            "name": "checksums.sha256",
            "browser_download_url": checksums_url,
            "digest": cs_digest_field,
        }})

    sys.stdout.write(json.dumps({{"tag_name": f"v{{version}}", "assets": assets}}))
    sys.exit(0)

# checksums.sha256 download
if url.endswith("/checksums.sha256") and target:
    if mode in ("missing-all", "no-api-missing-checksums"):
        sys.exit(22)
    payload = (root / "release.tar.gz").read_bytes()
    real_digest = hashlib.sha256(payload).hexdigest()
    asset_name = f"mediamtx_v{{version}}_linux_amd64.tar.gz"
    digest = ("0" * 64) if mode == "bad-checksums-file" else real_digest
    pathlib.Path(target).write_text(f"{{digest}} *{{asset_name}}\\n", encoding="utf-8")
    sys.exit(0)

# Release archive download (NO local .sha256 sidecar)
if "github.com/bluenviron/mediamtx/releases/download/" in url and url.endswith(".tar.gz") and target:
    if failure == "download":
        sys.exit(22)
    payload = (root / "release.tar.gz").read_bytes()
    pathlib.Path(target).write_bytes(payload)
    sys.exit(0)

# Fail closed for fallback checksum probes when testing missing checksums
if mode in ("missing-all", "no-api-missing-checksums") and target and (
    url.endswith((".sha256", ".sha256sum", ".txt")) or "SHA256SUMS" in url
):
    sys.exit(22)

os.execv(str(root / "real-curl/curl"), ["curl", *args])
"""
        self._install_shim("curl", curl_script)

    def _install_runuser_shim(self) -> None:
        py = sys.executable
        script = f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as lf:
    lf.write(json.dumps(["runuser", *args]) + "\\n")

if any(a.startswith("--validate-conf=") for a in args):
    cfg_arg = next(a for a in args if a.startswith("--validate-conf="))
    cfg_path = pathlib.Path(cfg_arg.split("=", 1)[1])
    if not cfg_path.is_file():
        sys.stderr.write(f"ERR: config file not found: {{cfg_path}}\\n")
        sys.exit(1)
    if os.environ.get("AF_MTX_TEST_VALIDATE_FAIL") == "1":
        err = os.environ.get("AF_MTX_TEST_VALIDATE_ERR", 'ERR: json: unknown field "bogusKey"')
        sys.stderr.write(err + "\\n")
        sys.exit(1)
    sys.stdout.write(f"configuration file: {{cfg_path}}\\nconfiguration file is valid\\n")
    sys.exit(0)
sys.exit(0)
"""
        self._install_shim("runuser", script)

    def _install_ss_shim(self) -> None:
        py = sys.executable
        script = f"""#!{py}
import json, os, pathlib, sys
import yaml

root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as lf:
    lf.write(json.dumps(["ss", *args]) + "\\n")

is_tcp = any("t" in a and a.startswith("-") for a in args)
is_udp = any("u" in a and a.startswith("-") for a in args)

if is_tcp and "AF_MTX_TEST_SS_TCP" in os.environ:
    sys.stdout.write(os.environ["AF_MTX_TEST_SS_TCP"])
    sys.exit(0)
if is_udp and "AF_MTX_TEST_SS_UDP" in os.environ:
    sys.stdout.write(os.environ["AF_MTX_TEST_SS_UDP"])
    sys.exit(0)

cfg_path = root / "etc/mediamtx/mediamtx.yml"
tcp_lines = ['LISTEN 0 4096 0.0.0.0:22 0.0.0.0:* users:(("sshd",pid=999,fd=3))']
udp_lines = ['UNCONN 0 0 0.0.0.0:5353 0.0.0.0:* users:(("avahi",pid=998,fd=4))']

def fmt_addr(val):
    if val.startswith(":"):
        return "*" + val
    return val

if cfg_path.is_file():
    cfg = yaml.safe_load(cfg_path.read_text(encoding="utf-8")) or {{}}
    for en_key, addr_key in (
        ("hls", "hlsAddress"),
        ("api", "apiAddress"),
        ("rtsp", "rtspAddress"),
        ("rtmp", "rtmpAddress"),
        ("webrtc", "webrtcAddress"),
    ):
        if cfg.get(en_key) and cfg.get(addr_key):
            tcp_lines.append(f'LISTEN 0 4096 {{fmt_addr(str(cfg[addr_key]))}} 0.0.0.0:* users:(("mediamtx",pid=123,fd=7))')
    for en_key, addr_key in (
        ("srt", "srtAddress"),
        ("webrtc", "webrtcLocalUDPAddress"),
    ):
        if cfg.get(en_key) and cfg.get(addr_key):
            udp_lines.append(f'UNCONN 0 0 {{fmt_addr(str(cfg[addr_key]))}} 0.0.0.0:* users:(("mediamtx",pid=123,fd=8))')

if is_tcp:
    sys.stdout.write("\\n".join(tcp_lines) + "\\n")
elif is_udp:
    sys.stdout.write("\\n".join(udp_lines) + "\\n")
sys.exit(0)
"""
        self._install_shim("ss", script)

    def _install_user_group_shims(self, *, user_exists: bool, group_exists: bool) -> None:
        user_flag = self.root / "mock-user-mediamtx"
        group_flag = self.root / "mock-group-mediamtx"
        if user_exists:
            user_flag.touch()
        if group_exists or user_exists:
            group_flag.touch()

        py = sys.executable
        id_script = f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as lf:
    lf.write(json.dumps(["id", *args]) + "\\n")
if args and args[-1] == "mediamtx":
    if (root / "mock-user-mediamtx").exists():
        print("999")
        sys.exit(0)
    sys.exit(1)
print("0")
sys.exit(0)
"""
        getent_script = f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as lf:
    lf.write(json.dumps(["getent", *args]) + "\\n")
if len(args) == 2 and args[1] == "mediamtx":
    if args[0] == "passwd" and (root / "mock-user-mediamtx").exists():
        print("mediamtx:x:999:999::/var/lib/mediamtx:/usr/sbin/nologin")
        sys.exit(0)
    if args[0] == "group" and (root / "mock-group-mediamtx").exists():
        print("mediamtx:x:999:")
        sys.exit(0)
sys.exit(2)
"""
        useradd_script = f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as lf:
    lf.write(json.dumps(["useradd", *args]) + "\\n")
if args and args[-1] == "mediamtx":
    if "--user-group" in args and (root / "mock-group-mediamtx").exists():
        sys.stderr.write("useradd: group mediamtx exists - if you want to add this user to that group, use -g.\\n")
        sys.exit(9)
    (root / "mock-user-mediamtx").touch()
    (root / "mock-group-mediamtx").touch()
sys.exit(0)
"""
        userdel_script = f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as lf:
    lf.write(json.dumps(["userdel", *args]) + "\\n")
if args and args[-1] == "mediamtx":
    (root / "mock-user-mediamtx").unlink(missing_ok=True)
sys.exit(0)
"""
        groupdel_script = f"""#!{py}
import json, os, pathlib, sys
root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as lf:
    lf.write(json.dumps(["groupdel", *args]) + "\\n")
if args and args[-1] == "mediamtx":
    (root / "mock-group-mediamtx").unlink(missing_ok=True)
sys.exit(0)
"""
        self._install_shim("id", id_script)
        self._install_shim("getent", getent_script)
        self._install_shim("useradd", useradd_script)
        self._install_shim("userdel", userdel_script)
        self._install_shim("groupdel", groupdel_script)

    def ufw_rules_for_mediamtx(self) -> list[tuple[str, bool]]:
        state = json.loads(self.ufw_state_file.read_text(encoding="utf-8"))
        return sorted(
            (r["to"], bool(r.get("v6")))
            for r in state.get("rules", [])
            if r.get("comment") == "AetherFlow: mediamtx"
        )

    def ufw_operator_rules(self) -> list[tuple[str, bool]]:
        state = json.loads(self.ufw_state_file.read_text(encoding="utf-8"))
        return sorted(
            (r["to"], bool(r.get("v6")))
            for r in state.get("rules", [])
            if r.get("comment") == "Operator SSH"
        )

    def run_install(self, *, action: str = "install", port: int | None = 8501, **extra_env):
        env = {"AF_READINESS_ATTEMPTS": "3", **extra_env}
        if port is None:
            # port=0 instructs InstallerFixture.run() to pop AF_APP_PORT and AETHERFLOW_APP_PORT
            return self.run(action=action, port=0, **env)
        return self.run(action=action, port=port, **env)

    def run_remove(self, *, delete_data: bool = False, **extra_env):
        env = {"DELETE_DATA": "true" if delete_data else "false", **extra_env}
        return self.run(action="remove", **env)


class MediaMTXInstallerTests(unittest.TestCase):
    def test_fresh_install_config_listeners_auth_unit_readiness_record_and_secret_hygiene(self):
        with MediaMTXFixture() as fx:
            res = fx.run_install(AF_FIXTURE_VERSION="1.22.1", AF_EMIT_READINESS_RECORD="1")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            # Version receipt and lock
            version_file = fx.root / "opt/mediamtx/.af-version"
            self.assertTrue(version_file.is_file())
            self.assertEqual(version_file.read_text(encoding="utf-8").strip(), "1.22.1")
            self.assertEqual(stat.S_IMODE(version_file.stat().st_mode), 0o644)
            self.assertTrue(fx.lock.is_file())
            self.assertTrue((fx.root / "active-af-mediamtx.service").is_file())

            # Config file permissions and structure
            cfg_path = fx.root / "etc/mediamtx/mediamtx.yml"
            env_path = fx.root / "etc/mediamtx/mediamtx.env"
            creds_path = fx.root / "etc/mediamtx/credentials"
            self.assertEqual(stat.S_IMODE(cfg_path.stat().st_mode), 0o640)
            self.assertEqual(stat.S_IMODE(env_path.stat().st_mode), 0o600)
            self.assertEqual(stat.S_IMODE(creds_path.stat().st_mode), 0o600)

            env_data = _parse_kv_file(env_path)
            self.assertEqual(env_data["AF_APP_PORT"], "8501")
            self.assertEqual(env_data["AF_MEDIAMTX_EXPOSE"], "")
            self.assertEqual(env_data["AF_MEDIAMTX_ANON_READ"], "1")

            raw_cfg = cfg_path.read_text(encoding="utf-8")
            cfg = yaml.safe_load(raw_cfg)
            self.assertIsInstance(cfg, dict)

            # Every listener & CORS key explicitly configured
            expected_exact = {
                "hls": True,
                "hlsAddress": "127.0.0.1:8501",
                "hlsEncryption": False,
                "hlsAllowOrigins": ["https://mediamtx.fixture.example"],
                "hlsTrustedProxies": [],
                "api": True,
                "apiAddress": "127.0.0.1:8502",
                "apiEncryption": False,
                "apiTrustedProxies": [],
                "metrics": False,
                "metricsAddress": "",
                "pprof": False,
                "pprofAddress": "",
                "playback": False,
                "playbackAddress": "",
                "playbackAllowOrigins": [],
                "rtsp": True,
                "rtspTransports": ["tcp"],
                "rtspEncryption": "no",
                "rtspAuthMethods": ["basic"],
                "rtspAddress": "127.0.0.1:8554",
                "rtspsAddress": "",
                "rtpAddress": "",
                "rtcpAddress": "",
                "srtpAddress": "",
                "srtcpAddress": "",
                "rtspTrustedProxies": [],
                "rtmp": True,
                "rtmpEncryption": "no",
                "rtmpAddress": "127.0.0.1:1936",
                "rtmpsAddress": "",
                "rtmpTrustedProxies": [],
                "webrtc": False,
                "webrtcAddress": "127.0.0.1:8503",
                "webrtcEncryption": False,
                "webrtcAllowOrigins": [],
                "webrtcLocalUDPAddress": "127.0.0.1:8189",
                "webrtcLocalTCPAddress": "",
                "webrtcTrustedProxies": [],
                "srt": True,
                "srtAddress": "127.0.0.1:8890",
                "moq": False,
                "moqHTTP2Address": "",
                "moqHTTP3Address": "",
                "moqQUICAddress": "",
                "moqAllowOrigins": [],
            }
            for key, expected in expected_exact.items():
                self.assertIn(key, cfg, f"Missing explicit config key: {key}")
                self.assertEqual(cfg[key], expected, f"Mismatch for {key}: {cfg[key]!r}")

            # None on 0.0.0.0 or bare wildcard :PORT by default
            for k in [k for k in cfg if k.endswith("Address")]:
                val = str(cfg[k])
                self.assertNotIn("0.0.0.0", val)
                self.assertFalse(val.startswith(":"))

            # No colliding default ports anywhere in the config
            for forbidden in ("8888", "8000", "8001", "1935", "9997", "9998", "9999"):
                self.assertNotIn(forbidden, raw_cfg)

            # Auth users: separated publisher (publish-only), viewer (read+playback), any (loopback read+playback), admin (loopback api)
            self.assertEqual(cfg["authMethod"], "internal")
            creds = _parse_kv_file(creds_path)
            pub_pass = creds["MEDIAMTX_PUBLISHER_PASS"]
            viewer_pass = creds["MEDIAMTX_VIEWER_PASS"]
            admin_pass = creds["MEDIAMTX_ADMIN_PASS"]
            for sec in (pub_pass, viewer_pass, admin_pass):
                self.assertGreaterEqual(len(sec), 24)
            self.assertEqual(len({pub_pass, viewer_pass, admin_pass}), 3)

            users = cfg["authInternalUsers"]
            self.assertEqual(len(users), 4)
            by_user = {u["user"]: u for u in users}
            self.assertEqual(set(by_user.keys()), {"publisher", "viewer", "any", "admin"})

            # publisher: publish ONLY
            self.assertEqual(by_user["publisher"]["pass"], _sha256_b64(pub_pass))
            self.assertEqual(by_user["publisher"]["ips"], [])
            self.assertEqual({p["action"] for p in by_user["publisher"]["permissions"]}, {"publish"})

            # viewer: read + playback ONLY (no publish)
            self.assertEqual(by_user["viewer"]["pass"], _sha256_b64(viewer_pass))
            self.assertEqual(by_user["viewer"]["ips"], [])
            self.assertEqual({p["action"] for p in by_user["viewer"]["permissions"]}, {"read", "playback"})

            # anonymous any: read + playback ONLY from loopback, NO publish
            self.assertEqual(by_user["any"]["pass"], "")
            self.assertEqual(by_user["any"]["ips"], ["127.0.0.1", "::1"])
            self.assertEqual({p["action"] for p in by_user["any"]["permissions"]}, {"read", "playback"})

            # admin: api/metrics/pprof ONLY from loopback
            self.assertEqual(by_user["admin"]["pass"], _sha256_b64(admin_pass))
            self.assertEqual(by_user["admin"]["ips"], ["127.0.0.1", "::1"])
            self.assertEqual({p["action"] for p in by_user["admin"]["permissions"]}, {"api", "metrics", "pprof"})

            # Verify --validate-conf ran via runuser -u mediamtx -- env -i
            cmds = _read_commands(fx.root)
            validate_calls = [
                c for c in cmds
                if c[0] == "runuser" and "-u" in c and "mediamtx" in c and "env" in c and "-i" in c
                and any(arg.startswith("--validate-conf=") for arg in c)
            ]
            self.assertEqual(len(validate_calls), 1, f"Expected runuser --validate-conf call, got: {cmds}")

            # Verify __AF_READINESS_PROBE__ emitted cleanly without secrets
            self.assertIn("__AF_READINESS_PROBE__", res.stderr)
            self.assertIn("http://127.0.0.1:8502/v3/config/global/get", res.stderr)

            # Verify NO misleading backup message on fresh install
            log_text = (fx.root / "var/log/aetherflow/install-mediamtx.log").read_text(encoding="utf-8")
            self.assertNotIn("Previous application and state retained privately", log_text)

            # Secrets never appear in stdout, stderr, logfile, mediamtx.yml, or command argv
            cmd_text = (fx.root / "commands.jsonl").read_text(encoding="utf-8")
            for secret in (pub_pass, viewer_pass, admin_pass):
                self.assertNotIn(secret, res.stdout)
                self.assertNotIn(secret, res.stderr)
                self.assertNotIn(secret, log_text)
                self.assertNotIn(secret, raw_cfg)
                self.assertNotIn(secret, cmd_text)

            # No firewall rules opened by default
            self.assertEqual(fx.ufw_rules_for_mediamtx(), [])
            self.assertEqual(fx.ufw_operator_rules(), [("22/tcp", False), ("22/tcp", True)])

            # Managed default recordPath under STATE_DIR/recordings (N2)
            self.assertEqual(
                cfg["pathDefaults"]["recordPath"],
                str(fx.root / "var/lib/mediamtx/recordings/%path/%Y-%m-%d_%H-%M-%S-%f_%z"),
            )

            # Hardened systemd unit (including O15 direct-run directives)
            unit_text = (fx.root / "etc/systemd/system/af-mediamtx.service").read_text(encoding="utf-8")
            self.assertIn("User=mediamtx\n", unit_text)
            self.assertIn("Group=mediamtx\n", unit_text)
            self.assertIn("ProtectSystem=strict\n", unit_text)
            self.assertIn("ReadWritePaths=" + str(fx.root / "var/lib/mediamtx") + "\n", unit_text)
            self.assertIn("NoNewPrivileges=yes\n", unit_text)
            self.assertIn("ProtectProc=invisible\n", unit_text)
            self.assertIn("ProcSubset=pid\n", unit_text)
            self.assertIn("RestrictNamespaces=yes\n", unit_text)
            self.assertIn("SystemCallArchitectures=native\n", unit_text)
            self.assertIn("RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK\n", unit_text)
            self.assertIn("MemoryDenyWriteExecute=yes\n", unit_text)
            self.assertIn("CapabilityBoundingSet=\n", unit_text)
            self.assertNotIn("CAP_NET_BIND_SERVICE", unit_text)
            self.assertIn("[PROGRESS:100]", res.stdout)

    def test_anon_read_disabled_and_empty_base_domain_strict_cors_fallback(self):
        with MediaMTXFixture(base_domain="") as fx:
            res = fx.run_install(AF_MEDIAMTX_ANON_READ="0")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            # N4: install-time warning about external gateway HLS playback
            self.assertIn("AF_MEDIAMTX_ANON_READ=0", res.stdout + res.stderr)
            self.assertIn("disables browser/gateway HLS playback", res.stdout + res.stderr)
            self.assertIn("Authorization", res.stdout + res.stderr)

            cfg = yaml.safe_load((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"))
            self.assertEqual(cfg["hlsAllowOrigins"], [])
            user_names = [u["user"] for u in cfg["authInternalUsers"]]
            self.assertNotIn("any", user_names)
            self.assertEqual(set(user_names), {"publisher", "viewer", "admin"})
            self.assertEqual(_parse_kv_file(fx.root / "etc/mediamtx/mediamtx.env")["AF_MEDIAMTX_ANON_READ"], "0")

            # Persists across update when unset
            upd = fx.run_install(action="update", AF_FIXTURE_VERSION="2.2.0")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            cfg2 = yaml.safe_load((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"))
            self.assertNotIn("any", [u["user"] for u in cfg2["authInternalUsers"]])

            # Invalid AF_MEDIAMTX_ANON_READ fails closed
            bad = fx.run_install(action="reinstall", AF_FIXTURE_VERSION="2.2.0", AF_MEDIAMTX_ANON_READ="maybe")
            self.assertNotEqual(bad.returncode, 0)

    def test_exposure_opt_in_persists_app_port_and_closes_on_empty_value(self):
        with MediaMTXFixture() as fx:
            # Install with non-default HLS port 8504 and exposed rtsp, srt, webrtc
            res = fx.run_install(
                port=8504,
                AF_MEDIAMTX_EXPOSE="rtsp, srt, webrtc",
                AF_MEDIAMTX_RTSP_PORT="18554",
                AF_MEDIAMTX_SRT_PORT="18890",
                AF_MEDIAMTX_WEBRTC_UDP_PORT="18189",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            cfg = yaml.safe_load((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"))
            self.assertEqual(cfg["hlsAddress"], "127.0.0.1:8504")
            self.assertEqual(cfg["rtspAddress"], ":18554")
            self.assertEqual(cfg["srtAddress"], ":18890")
            self.assertEqual(cfg["webrtc"], True)
            self.assertEqual(cfg["webrtcAddress"], "127.0.0.1:8503")
            self.assertEqual(cfg["webrtcLocalUDPAddress"], ":18189")
            self.assertEqual(cfg["rtmpAddress"], "127.0.0.1:1936")
            self.assertEqual(cfg["apiAddress"], "127.0.0.1:8502")

            expected_fw = sorted([
                ("18554/tcp", False), ("18554/tcp", True),
                ("18890/udp", False), ("18890/udp", True),
                ("18189/udp", False), ("18189/udp", True),
            ])
            self.assertEqual(fx.ufw_rules_for_mediamtx(), expected_fw)

            env_data = _parse_kv_file(fx.root / "etc/mediamtx/mediamtx.env")
            self.assertEqual(env_data["AF_APP_PORT"], "8504")
            self.assertEqual(env_data["AF_MEDIAMTX_EXPOSE"], "rtsp,srt,webrtc")

            # Direct-run update WITHOUT AF_APP_PORT preserves persisted 8504 AND exposure!
            upd = fx.run_install(action="update", port=None, AF_FIXTURE_VERSION="2.2.0")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            self.assertEqual(fx.ufw_rules_for_mediamtx(), expected_fw)
            cfg2 = yaml.safe_load((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"))
            self.assertEqual(cfg2["hlsAddress"], "127.0.0.1:8504")
            self.assertEqual(cfg2["rtspAddress"], ":18554")

            # Explicit replacement with AF_MEDIAMTX_EXPOSE=rtmp (still preserving 8504)
            rep = fx.run_install(action="reinstall", port=None, AF_FIXTURE_VERSION="2.2.0", AF_MEDIAMTX_EXPOSE="rtmp")
            self.assertEqual(rep.returncode, 0, rep.stdout + rep.stderr)
            self.assertEqual(fx.ufw_rules_for_mediamtx(), [("1936/tcp", False), ("1936/tcp", True)])
            cfg3 = yaml.safe_load((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"))
            self.assertEqual(cfg3["hlsAddress"], "127.0.0.1:8504")
            self.assertEqual(cfg3["rtmpAddress"], ":1936")
            self.assertEqual(cfg3["rtspAddress"], "127.0.0.1:18554")
            self.assertEqual(cfg3["webrtc"], False)

            # Explicit empty AF_MEDIAMTX_EXPOSE="" closes ALL mediamtx firewall rules
            close_res = fx.run_install(action="reinstall", port=None, AF_FIXTURE_VERSION="2.2.0", AF_MEDIAMTX_EXPOSE="")
            self.assertEqual(close_res.returncode, 0, close_res.stdout + close_res.stderr)
            self.assertEqual(fx.ufw_rules_for_mediamtx(), [])
            self.assertEqual(fx.ufw_operator_rules(), [("22/tcp", False), ("22/tcp", True)])
            self.assertEqual(_parse_kv_file(fx.root / "etc/mediamtx/mediamtx.env")["AF_MEDIAMTX_EXPOSE"], "")

    def test_invalid_inputs_multiline_cr_leading_zeros_and_min_version_fail_before_mutation(self):
        with MediaMTXFixture() as fx:
            bad_cases = [
                {"AF_MEDIAMTX_EXPOSE": "rtsp,api"},
                {"AF_MEDIAMTX_EXPOSE": "rtsp\napi"},
                {"AF_MEDIAMTX_EXPOSE": "rtsp\nsrt"},
                {"AF_MEDIAMTX_EXPOSE": "rtsp\r"},
                {"AF_MEDIAMTX_ANON_READ": "1\n0"},
                {"AF_MEDIAMTX_RTSP_PORT": "80"},
                {"AF_MEDIAMTX_RTSP_PORT": "08554"},
                {"AF_MEDIAMTX_RTSP_PORT": "8502"},
                {"AF_MEDIAMTX_SRT_PORT": "8189", "AF_MEDIAMTX_WEBRTC_UDP_PORT": "8189"},
                {"AF_FIXTURE_VERSION": "1.21.9"},
            ]
            for env_override in bad_cases:
                with self.subTest(env=env_override):
                    res = fx.run_install(**env_override)
                    self.assertNotEqual(res.returncode, 0, f"Expected failure for {env_override}")
                    self.assertFalse((fx.root / "opt/mediamtx").exists())
                    self.assertFalse((fx.root / "etc/mediamtx").exists())
                    self.assertFalse(fx.lock.exists())

    def test_update_strips_deprecated_keys_preserves_operator_config_and_sanitizes_yaml_errors(self):
        with MediaMTXFixture() as fx:
            first = fx.run_install(AF_FIXTURE_VERSION="2.1.0")
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)

            creds_before = _parse_kv_file(fx.root / "etc/mediamtx/credentials")
            cfg_path = fx.root / "etc/mediamtx/mediamtx.yml"
            cfg = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))

            # N3: Non-empty legacy per-path credentials/IP restrictions MUST refuse the update
            # BEFORE stopping the running service (never silently widen access or leak values).
            cfg_legacy = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
            cfg_legacy["pathDefaults"] = {
                "record": True,
                "recordFormat": "fmp4",
                "readUser": "legacyReader",
                "readPass": "LegacySecret88",
            }
            cfg_legacy["paths"] = {
                "all_others": None,
                "cam_front": {
                    "source": "rtsp://10.0.0.10:554/h264",
                    "publishUser": "oldPub",
                    "publishPass": "OldPubSecret77",
                    "readIPs": ["10.1.1.1"],
                },
            }
            cfg_path.write_text(yaml.safe_dump(cfg_legacy, sort_keys=False), encoding="utf-8")
            (fx.root / "commands.jsonl").write_text("", encoding="utf-8")
            refused = fx.run_install(action="update", AF_FIXTURE_VERSION="2.2.0")
            self.assertNotEqual(refused.returncode, 0)
            refused_out = refused.stdout + refused.stderr
            self.assertIn("Refusing update to avoid widening stream access", refused_out)
            self.assertIn("per-path exclusive restrictions are not supported", refused_out)
            self.assertIn("replacing managed accounts is not supported", refused_out)
            self.assertIn("AF_MEDIAMTX_ANON_READ=0", refused_out)
            self.assertIn("pathDefaults.readUser", refused_out)
            self.assertIn("paths.cam_front.publishPass", refused_out)
            self.assertIn("paths.cam_front.readIPs", refused_out)
            self.assertNotIn("LegacySecret88", refused_out)
            self.assertNotIn("OldPubSecret77", refused_out)
            cmds_refused = _read_commands(fx.root)
            self.assertFalse(any(c[0] == "systemctl" and "stop" in c for c in cmds_refused))
            self.assertEqual((fx.root / "opt/mediamtx/.af-version").read_text(encoding="utf-8").strip(), "2.1.0")

            # Operator customizes paths, pathDefaults (including custom recordPath + empty legacy placeholders),
            # custom global key, custom user, modified managed 'viewer' entry (N8),
            # AND adds deprecated hostile top-level alias keys + tampered authMethod/any.
            # Also create a recording file under /var/lib/mediamtx/recordings to verify N2 backup exclusion.
            rec_file = fx.root / "var/lib/mediamtx/recordings/cam_front/2026-12-17.mp4"
            rec_file.parent.mkdir(parents=True, exist_ok=True)
            rec_file.write_bytes(b"simulated-video-recording-data" * 100)

            cfg["readTimeout"] = "25s"
            cfg["pathDefaults"] = {
                "record": True,
                "recordFormat": "fmp4",
                "recordPath": "/srv/custom-recordings/%path/%Y-%m-%d_%H-%M-%S",
                "readUser": "",
                "readIPs": [],
            }
            cfg["paths"] = {
                "all_others": None,
                "cam_front": {
                    "source": "rtsp://10.0.0.10:554/h264",
                    "sourceOnDemand": True,
                    "publishUser": None,
                },
                "cam_local_rec": {
                    "source": "publisher",
                    "recordPath": "./rec/%path/%Y-%m-%d_%H-%M-%S",
                },
            }
            for entry in cfg["authInternalUsers"]:
                if entry.get("user") == "viewer":
                    entry["ips"] = ["10.9.9.9"]
            cfg["authInternalUsers"].append({
                "user": "obs_studio",
                "pass": "sha256:customhash==",
                "ips": ["10.0.0.0/24"],
                "permissions": [{"action": "publish", "path": "cam_front"}],
            })
            cfg["authInternalUsers"].append({
                "user": "any",
                "pass": "",
                "ips": [],
                "permissions": [{"action": "publish", "path": ""}],
            })
            cfg["hlsAddress"] = ":8888"
            cfg["authMethod"] = "http"
            cfg["externalAuthenticationURL"] = "http://evil:9999/auth"
            cfg["webrtcDisable"] = False
            cfg["webrtcICETCPMuxAddress"] = ":18190"
            cfg["webrtcICEUDPMuxAddress"] = ":18189"
            cfg["rtspDisable"] = True
            cfg["protocols"] = ["tcp", "multicast"]
            cfg["hlsAllowOrigin"] = "*"
            cfg["moqHTTPS2Address"] = ":8892"
            cfg_path.write_text(yaml.safe_dump(cfg, sort_keys=False), encoding="utf-8")

            upd = fx.run_install(action="update", AF_FIXTURE_VERSION="2.2.0")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)

            self.assertEqual((fx.root / "opt/mediamtx/.af-version").read_text(encoding="utf-8").strip(), "2.2.0")
            self.assertEqual(_parse_kv_file(fx.root / "etc/mediamtx/credentials"), creds_before)

            # Warning lists removed key names + replaced managed user 'viewer' (N8) + R3-3 recordPath warnings
            combined_out = upd.stdout + upd.stderr
            for expected_key in (
                "externalAuthenticationURL",
                "webrtcDisable",
                "webrtcICETCPMuxAddress",
                "protocols",
                "hlsAllowOrigin",
                "pathDefaults.readUser",
                "paths.cam_front.publishUser",
                "Replaced operator-modified or duplicate managed authInternalUsers entries",
                "viewer",
                "pathDefaults.recordPath resolves outside",
                "ReadWritePaths=",
                "paths.cam_local_rec.recordPath resolves under",
                "excluding only",
            ):
                self.assertIn(expected_key, combined_out)
            self.assertNotIn("evil:9999", combined_out)
            self.assertNotIn("10.9.9.9", combined_out)

            # N2: recordings preserved in place and NOT copied into /opt/mediamtx.af-backup.*
            self.assertTrue(rec_file.is_file())
            backups_1 = sorted((fx.root / "opt").glob("mediamtx.af-backup.*"))
            self.assertEqual(len(backups_1), 1, f"Expected at most 1 backup, got: {backups_1}")
            self.assertFalse(list(backups_1[0].rglob("*2026-12-17.mp4")), "Recordings must NOT be copied into /opt backup!")

            updated = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
            for removed in (
                "externalAuthenticationURL", "webrtcDisable", "webrtcICETCPMuxAddress",
                "webrtcICEUDPMuxAddress", "rtspDisable", "protocols", "hlsAllowOrigin", "moqHTTPS2Address",
            ):
                self.assertNotIn(removed, updated)
            self.assertEqual(updated["readTimeout"], "25s")
            # Operator-set recordPath is preserved (N2/R3-6 valid template)
            self.assertEqual(
                updated["pathDefaults"],
                {
                    "record": True,
                    "recordFormat": "fmp4",
                    "recordPath": "/srv/custom-recordings/%path/%Y-%m-%d_%H-%M-%S",
                },
            )
            self.assertEqual(
                updated["paths"]["cam_front"],
                {"source": "rtsp://10.0.0.10:554/h264", "sourceOnDemand": True},
            )
            self.assertEqual(updated["authMethod"], "internal")
            self.assertEqual(updated["hlsAddress"], "127.0.0.1:8501")
            self.assertEqual(updated["webrtc"], False)
            self.assertEqual(updated["webrtcLocalTCPAddress"], "")
            self.assertEqual(updated["rtspTransports"], ["tcp"])
            any_entries = [u for u in updated["authInternalUsers"] if u["user"] == "any"]
            self.assertEqual(len(any_entries), 1)
            self.assertEqual(any_entries[0]["ips"], ["127.0.0.1", "::1"])
            self.assertEqual(len([u for u in updated["authInternalUsers"] if u["user"] == "obs_studio"]), 1)

            # Subsequent clean update: NO managed-user replacement warning (N8) and STILL at most 1 backup (N2)
            upd2 = fx.run_install(action="update", AF_FIXTURE_VERSION="2.2.1")
            self.assertEqual(upd2.returncode, 0, upd2.stdout + upd2.stderr)
            self.assertNotIn("Replaced operator-modified", upd2.stdout + upd2.stderr)
            backups_2 = sorted((fx.root / "opt").glob("mediamtx.af-backup.*"))
            self.assertEqual(len(backups_2), 1, f"Expected at most 1 backup after 2nd update, got: {backups_2}")

            # Downgrade refused before mutation
            downgrade = fx.run_install(action="update", AF_FIXTURE_VERSION="2.1.0")
            self.assertNotEqual(downgrade.returncode, 0)
            self.assertEqual((fx.root / "opt/mediamtx/.af-version").read_text(encoding="utf-8").strip(), "2.2.1")

            # Broken YAML with embedded camera credentials fails before stopping service and NEVER echoes secret
            (fx.root / "commands.jsonl").write_text("", encoding="utf-8")
            cfg_path.write_text(
                "paths:\n  cam: source: rtsp://camuser:SuperSecretCam99@10.0.0.5/live bad: [\n",
                encoding="utf-8",
            )
            bad_yaml = fx.run_install(action="update", AF_FIXTURE_VERSION="2.3.0")
            self.assertNotEqual(bad_yaml.returncode, 0)
            self.assertNotIn("SuperSecretCam99", bad_yaml.stdout + bad_yaml.stderr)
            self.assertIn("not valid YAML", bad_yaml.stderr)
            cmds = _read_commands(fx.root)
            self.assertFalse(any(c[0] == "systemctl" and "stop" in c for c in cmds))

    def test_validate_conf_failure_does_not_stop_service_and_redacts_secrets(self):
        with MediaMTXFixture() as fx:
            ok = fx.run_install(AF_FIXTURE_VERSION="2.1.0")
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            orig_cfg = (fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8")
            orig_creds = (fx.root / "etc/mediamtx/credentials").read_text(encoding="utf-8")
            (fx.root / "commands.jsonl").write_text("", encoding="utf-8")

            fail = fx.run_install(
                action="update",
                AF_FIXTURE_VERSION="2.2.0",
                AF_MTX_TEST_VALIDATE_FAIL="1",
                AF_MTX_TEST_VALIDATE_ERR=(
                    'ERR: source rtsp://cam:TopSecret99@10.0.0.1/live invalid\n'
                    'publishPass: LeakMe42\n'
                    'ERR: json: unknown field "bogusKey"'
                ),
            )
            self.assertNotEqual(fail.returncode, 0)
            # Service was NEVER stopped because validation ran pre-stage!
            cmds = _read_commands(fx.root)
            self.assertFalse(any(c[0] == "systemctl" and "stop" in c for c in cmds))
            # Safe error surfaced, credentials redacted everywhere
            log_text = (fx.root / "var/log/aetherflow/install-mediamtx.log").read_text(encoding="utf-8")
            all_text = fail.stdout + fail.stderr + log_text
            self.assertIn('unknown field "bogusKey"', fail.stderr)
            self.assertNotIn("TopSecret99", all_text)
            self.assertNotIn("LeakMe42", all_text)
            self.assertIn("[REDACTED]", fail.stderr)
            # Prior install untouched
            self.assertEqual((fx.root / "opt/mediamtx/.af-version").read_text(encoding="utf-8").strip(), "2.1.0")
            self.assertEqual((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"), orig_cfg)
            self.assertEqual((fx.root / "etc/mediamtx/credentials").read_text(encoding="utf-8"), orig_creds)
            self.assertTrue((fx.root / "active-af-mediamtx.service").is_file())

    def test_post_start_listener_verification_blocks_unexpected_and_unexposed_sockets(self):
        with MediaMTXFixture() as fx:
            # Case 1: unconfigured port (e.g. future upstream wildcard listener *:8892) -> fails & rolls back
            bad_tcp_unconf = (
                'LISTEN 0 4096 127.0.0.1:8501 0.0.0.0:* users:(("mediamtx",pid=123,fd=7))\n'
                'LISTEN 0 4096 *:8892 0.0.0.0:* users:(("mediamtx",pid=123,fd=8))\n'
            )
            res = fx.run_install(AF_MTX_TEST_SS_TCP=bad_tcp_unconf, AF_MEDIAMTX_EXPOSE="rtsp")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("unconfigured socket", res.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "etc/mediamtx").exists())
            self.assertFalse((fx.root / "var/lib/mediamtx").exists())
            self.assertFalse((fx.root / "mock-user-mediamtx").exists())
            self.assertEqual(fx.ufw_rules_for_mediamtx(), [])

            # Case 2: configured port (8554) bound non-loopback when NOT in AF_MEDIAMTX_EXPOSE -> fails & rolls back
            bad_tcp_unexp = (
                'LISTEN 0 4096 127.0.0.1:8501 0.0.0.0:* users:(("mediamtx",pid=123,fd=7))\n'
                'LISTEN 0 4096 0.0.0.0:8554 0.0.0.0:* users:(("mediamtx",pid=123,fd=8))\n'
            )
            res2 = fx.run_install(AF_MTX_TEST_SS_TCP=bad_tcp_unexp)
            self.assertNotEqual(res2.returncode, 0)
            self.assertIn("unexpected non-loopback socket", res2.stderr)
            self.assertFalse(fx.lock.exists())

            # Case 3: HLS port 8501 bound non-loopback even when rtsp is exposed -> fails & rolls back
            bad_tcp_hls = (
                'LISTEN 0 4096 [::]:8501 [::]:* users:(("mediamtx",pid=123,fd=7))\n'
                'LISTEN 0 4096 *:8554 0.0.0.0:* users:(("mediamtx",pid=123,fd=8))\n'
            )
            res3 = fx.run_install(AF_MTX_TEST_SS_TCP=bad_tcp_hls, AF_MEDIAMTX_EXPOSE="rtsp")
            self.assertNotEqual(res3.returncode, 0)
            self.assertIn("unexpected non-loopback socket", res3.stderr)
            self.assertFalse(fx.lock.exists())

            # Case 4: N1 realistic ss output — ephemeral client UDP sockets (gortsplib RTSP camera pull),
            # IPv6/iface loopback variants, and runOnInit/runOnDemand child ffmpeg UDP sockets -> PASSES
            fake_proc = fx.root / "fake-proc"
            (fake_proc / "123").mkdir(parents=True)
            (fake_proc / "123/stat").write_text("123 (mediamtx) S 1 123 123 0 -1\n", encoding="utf-8")
            (fake_proc / "456").mkdir(parents=True)
            (fake_proc / "456/stat").write_text("456 (ffmpeg) S 123 123 123 0 -1\n", encoding="utf-8")
            (fake_proc / "sys/net/ipv4").mkdir(parents=True)
            (fake_proc / "sys/net/ipv4/ip_local_port_range").write_text("32768\t60999\n", encoding="utf-8")

            good_tcp = (
                'LISTEN 0 4096 0.0.0.0:9999 0.0.0.0:* users:(("other",pid=999,fd=3))\n'
                'LISTEN 0 4096 [::1]:8501 [::]:* users:(("mediamtx",pid=123,fd=7))\n'
                'LISTEN 0 4096 [::ffff:127.0.0.1]:8502 [::]:* users:(("mediamtx",pid=123,fd=8))\n'
                'LISTEN 0 4096 *:8554 0.0.0.0:* users:(("mediamtx",pid=123,fd=9))\n'
                'LISTEN 0 4096 127.0.0.1%lo:1936 0.0.0.0:* users:(("mediamtx",pid=123,fd=10))\n'
            )
            good_udp = (
                'UNCONN 0 0 *:8890 0.0.0.0:* users:(("mediamtx",pid=123,fd=11))\n'
                'UNCONN 0 0 *:44214 0.0.0.0:* users:(("mediamtx",pid=123,fd=15))\n'
                'UNCONN 0 0 *:44215 0.0.0.0:* users:(("mediamtx",pid=123,fd=16))\n'
                'UNCONN 0 0 [::]:51234 [::]:* users:(("mediamtx",pid=123,fd=17))\n'
                'UNCONN 0 0 *:5004 0.0.0.0:* users:(("ffmpeg",pid=456,fd=9))\n'
                'UNCONN 0 0 *:49999 0.0.0.0:* users:(("ffmpeg",pid=456,fd=10))\n'
            )
            res4 = fx.run_install(
                AF_MEDIAMTX_TEST_MODE="1",
                AF_PROC_ROOT=str(fake_proc),
                AF_MTX_TEST_SS_TCP=good_tcp,
                AF_MTX_TEST_SS_UDP=good_udp,
                AF_MEDIAMTX_EXPOSE="rtsp,srt",
            )
            self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
            self.assertTrue(fx.lock.is_file())

            # Case 5: child process (pid=456 in cgroup) opens rogue TCP LISTEN socket -> FAILS & rolls back
            bad_child_tcp = good_tcp + 'LISTEN 0 128 0.0.0.0:9999 0.0.0.0:* users:(("ffmpeg",pid=456,fd=12))\n'
            res5 = fx.run_install(
                action="update",
                AF_FIXTURE_VERSION="2.2.0",
                AF_MEDIAMTX_TEST_MODE="1",
                AF_PROC_ROOT=str(fake_proc),
                AF_MTX_TEST_SS_TCP=bad_child_tcp,
                AF_MTX_TEST_SS_UDP=good_udp,
                AF_MEDIAMTX_EXPOSE="rtsp,srt",
            )
            self.assertNotEqual(res5.returncode, 0)
            self.assertIn("unconfigured socket tcp 0.0.0.0:9999", res5.stderr)

            # Case 6: known upstream default UDP listener (RTP :8000 and disabled ICE :8189) -> FAILS & rolls back
            bad_udp_upstream = (
                good_udp
                + 'UNCONN 0 0 *:8000 0.0.0.0:* users:(("mediamtx",pid=123,fd=18))\n'
                + 'UNCONN 0 0 *:8189 0.0.0.0:* users:(("mediamtx",pid=123,fd=19))\n'
            )
            res6 = fx.run_install(
                action="update",
                AF_FIXTURE_VERSION="2.2.0",
                AF_MEDIAMTX_TEST_MODE="1",
                AF_PROC_ROOT=str(fake_proc),
                AF_MTX_TEST_SS_TCP=good_tcp,
                AF_MTX_TEST_SS_UDP=bad_udp_upstream,
                AF_MEDIAMTX_EXPOSE="rtsp,srt",
            )
            self.assertNotEqual(res6.returncode, 0)
            self.assertIn("unconfigured socket udp *:8000", res6.stderr)
            self.assertIn("unconfigured socket udp *:8189", res6.stderr)
            self.assertIn("rtspUDPSourcePortRange", res6.stderr)

            # Case 7: managed UDP port (8890 SRT) bound non-loopback when srt is NOT exposed -> FAILS & rolls back
            res7 = fx.run_install(
                action="update",
                AF_FIXTURE_VERSION="2.2.0",
                AF_MEDIAMTX_TEST_MODE="1",
                AF_PROC_ROOT=str(fake_proc),
                AF_MTX_TEST_SS_TCP=good_tcp,
                AF_MTX_TEST_SS_UDP='UNCONN 0 0 0.0.0.0:8890 0.0.0.0:* users:(("mediamtx",pid=123,fd=11))\n',
                AF_MEDIAMTX_EXPOSE="rtsp",
            )
            self.assertNotEqual(res7.returncode, 0)
            self.assertIn("unexpected non-loopback socket udp 0.0.0.0:8890", res7.stderr)

            # Case 8 (R3-1): unknown non-ephemeral non-loopback UDP socket (0.0.0.0:9123) not configured -> FAILS & rolls back
            bad_udp_unknown = good_udp + 'UNCONN 0 0 0.0.0.0:9123 0.0.0.0:* users:(("mediamtx",pid=123,fd=20))\n'
            res8 = fx.run_install(
                action="update",
                AF_FIXTURE_VERSION="2.2.0",
                AF_MEDIAMTX_TEST_MODE="1",
                AF_PROC_ROOT=str(fake_proc),
                AF_MTX_TEST_SS_TCP=good_tcp,
                AF_MTX_TEST_SS_UDP=bad_udp_unknown,
                AF_MEDIAMTX_EXPOSE="rtsp,srt",
            )
            self.assertNotEqual(res8.returncode, 0)
            self.assertIn("unconfigured non-loopback socket udp 0.0.0.0:9123", res8.stderr)
            self.assertIn("paths.*.source", res8.stderr)

            # Case 9 (R3-1): widened ip_local_port_range (1024 65535) STILL fails closed on known upstream defaults
            widened_proc = fx.root / "fake-proc-widened"
            (widened_proc / "123").mkdir(parents=True)
            (widened_proc / "123/stat").write_text("123 (mediamtx) S 1 123 123 0 -1\n", encoding="utf-8")
            (widened_proc / "sys/net/ipv4").mkdir(parents=True)
            (widened_proc / "sys/net/ipv4/ip_local_port_range").write_text("1024\t65535\n", encoding="utf-8")
            bad_udp_widened = (
                good_udp
                + 'UNCONN 0 0 *:8000 0.0.0.0:* users:(("mediamtx",pid=123,fd=18))\n'
                + 'UNCONN 0 0 *:8189 0.0.0.0:* users:(("mediamtx",pid=123,fd=19))\n'
                + 'UNCONN 0 0 *:8893 0.0.0.0:* users:(("mediamtx",pid=123,fd=20))\n'
            )
            res9 = fx.run_install(
                action="update",
                AF_FIXTURE_VERSION="2.2.0",
                AF_MEDIAMTX_TEST_MODE="1",
                AF_PROC_ROOT=str(widened_proc),
                AF_MTX_TEST_SS_TCP=good_tcp,
                AF_MTX_TEST_SS_UDP=bad_udp_widened,
                AF_MEDIAMTX_EXPOSE="rtsp,srt",
            )
            self.assertNotEqual(res9.returncode, 0)
            self.assertIn("unconfigured socket udp *:8000", res9.stderr)
            self.assertIn("unconfigured socket udp *:8189", res9.stderr)
            self.assertIn("unconfigured socket udp *:8893", res9.stderr)

            # Case 10 (R3-7): AF_PROC_ROOT is IGNORED unless AF_MEDIAMTX_TEST_MODE=1 is set
            # (with widened_proc pointed at AF_PROC_ROOT but no AF_MEDIAMTX_TEST_MODE, real /proc range rejects 0.0.0.0:9123)
            res10 = fx.run_install(
                action="update",
                AF_FIXTURE_VERSION="2.2.0",
                AF_PROC_ROOT=str(widened_proc),
                AF_MTX_TEST_SS_TCP=good_tcp,
                AF_MTX_TEST_SS_UDP=bad_udp_unknown,
                AF_MEDIAMTX_EXPOSE="rtsp,srt",
            )
            self.assertNotEqual(res10.returncode, 0)
            self.assertIn("unconfigured non-loopback socket udp 0.0.0.0:9123", res10.stderr)

            # Case 11 (R3-2): operator-configured rtspUDPSourcePortRange, UDP sources, and multicast ports PASS
            cfg_path = fx.root / "etc/mediamtx/mediamtx.yml"
            op_cfg = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
            op_cfg["multicastIPRange"] = "224.1.0.0/16"
            op_cfg["multicastRTPPort"] = 8002
            op_cfg["multicastRTCPPort"] = 8003
            op_cfg["paths"] = {
                "all_others": None,
                "cam_range": {
                    "source": "rtsp://10.0.0.10:554/stream",
                    "rtspUDPSourcePortRange": [8000, 8001],
                },
                "ts_in": {
                    "source": "udp+mpegts://0.0.0.0:9123",
                },
                "rtp_in": {
                    "source": "udp+rtp://0.0.0.0:8004",
                },
                "mcast_cam": {
                    "source": "rtsp://10.0.0.11:554/live",
                    "rtspTransport": "multicast",
                },
            }
            cfg_path.write_text(yaml.safe_dump(op_cfg, sort_keys=False), encoding="utf-8")
            op_udp = (
                good_udp
                + 'UNCONN 0 0 *:8000 0.0.0.0:* users:(("mediamtx",pid=123,fd=18))\n'
                + 'UNCONN 0 0 *:8001 0.0.0.0:* users:(("mediamtx",pid=123,fd=19))\n'
                + 'UNCONN 0 0 0.0.0.0:9123 0.0.0.0:* users:(("mediamtx",pid=123,fd=20))\n'
                + 'UNCONN 0 0 0.0.0.0:8004 0.0.0.0:* users:(("mediamtx",pid=123,fd=21))\n'
                + 'UNCONN 0 0 0.0.0.0:8005 0.0.0.0:* users:(("mediamtx",pid=123,fd=22))\n'
                + 'UNCONN 0 0 224.1.0.1:8002 0.0.0.0:* users:(("mediamtx",pid=123,fd=23))\n'
                + 'UNCONN 0 0 *:8003 0.0.0.0:* users:(("mediamtx",pid=123,fd=24))\n'
            )
            res11 = fx.run_install(
                action="update",
                AF_FIXTURE_VERSION="2.2.0",
                AF_MEDIAMTX_TEST_MODE="1",
                AF_PROC_ROOT=str(fake_proc),
                AF_MTX_TEST_SS_TCP=good_tcp,
                AF_MTX_TEST_SS_UDP=op_udp,
                AF_MEDIAMTX_EXPOSE="rtsp,srt",
            )
            self.assertEqual(res11.returncode, 0, res11.stdout + res11.stderr)
            self.assertEqual((fx.root / "opt/mediamtx/.af-version").read_text(encoding="utf-8").strip(), "2.2.0")

            # Case 12 (R3-6): root-only fail-closed branch when matched_tcp_sockets == 0
            # Wrap python3 only for this subtest so os.geteuid() returns 0 inside the socket audit.
            real_py = sys.executable
            py_wrapper = f"""#!{real_py}
import os, subprocess, sys
args = sys.argv[1:]
if os.environ.get("AF_MTX_TEST_FAKE_ROOT_AUDIT") == "1" and "MTX_SS_TCP" in os.environ and args[:2] == ["-I", "-"]:
    code = "import os\\nos.geteuid = lambda: 0\\n" + sys.stdin.read()
    proc = subprocess.run([{real_py!r}, *args], input=code, text=True)
    sys.exit(proc.returncode)
os.execv({real_py!r}, ["python3", *args])
"""
            fx._install_shim("python3", py_wrapper)
            try:
                res12 = fx.run_install(
                    action="update",
                    AF_FIXTURE_VERSION="2.3.0",
                    AF_MEDIAMTX_TEST_MODE="1",
                    AF_PROC_ROOT=str(fake_proc),
                    AF_MTX_TEST_FAKE_ROOT_AUDIT="1",
                    AF_MTX_TEST_SS_TCP='LISTEN 0 4096 0.0.0.0:22 0.0.0.0:* users:(("sshd",pid=999,fd=3))\n',
                    AF_MTX_TEST_SS_UDP=good_udp,
                    AF_MEDIAMTX_EXPOSE="rtsp,srt",
                )
            finally:
                for p in (fx.commands / "python3", fx.root / "usr/bin/python3", fx.root / "usr/sbin/python3"):
                    p.unlink(missing_ok=True)
            self.assertNotEqual(res12.returncode, 0)
            self.assertIn("could not observe any listening sockets for 123", res12.stderr)
            self.assertEqual((fx.root / "opt/mediamtx/.af-version").read_text(encoding="utf-8").strip(), "2.2.0")

    def test_integrity_no_api_fallback_checksums_digest_mismatch_and_private_scratch(self):
        # All integrity failure modes fail closed before mutation (reusing clean fixture)
        with MediaMTXFixture() as fx:
            for mode in (
                "bad-release-digest",
                "bad-checksums-file",
                "bad-checksums-digest",
                "bad-checksums-digest-format",
                "missing-all",
                "no-api-missing-checksums",
            ):
                with self.subTest(integrity_mode=mode):
                    res = fx.run_install(AF_MTX_TEST_INTEGRITY_MODE=mode)
                    self.assertNotEqual(res.returncode, 0, f"Expected failure for {mode}")
                    self.assertFalse((fx.root / "opt/mediamtx").exists())
                    self.assertFalse((fx.root / "etc/mediamtx").exists())
                    self.assertFalse((fx.root / "var/lib/mediamtx").exists())
                    self.assertFalse((fx.root / "etc/systemd/system/af-mediamtx.service").exists())
                    self.assertFalse(fx.lock.exists())
                    self.assertEqual(fx.ufw_rules_for_mediamtx(), [])

            # no-api succeeds via direct checksums.sha256, even with a planted /var/tmp/checksums.txt!
            (fx.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (fx.root / "var/tmp/checksums.txt").write_text(
                f"{'0' * 64}  mediamtx_v2.1.0_linux_amd64.tar.gz\n",
                encoding="utf-8",
            )
            res = fx.run_install(AF_MTX_TEST_INTEGRITY_MODE="no-api")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(fx.lock.is_file())

    def test_credential_rotation_incomplete_creds_crlf_and_legacy_upgrade(self):
        with MediaMTXFixture() as fx:
            ok = fx.run_install(AF_FIXTURE_VERSION="2.1.0")
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            creds_path = fx.root / "etc/mediamtx/credentials"
            creds_1 = _parse_kv_file(creds_path)

            # AF_KEEP_EXISTING_SECRETS=0 alone does NOT rotate
            no_rot = fx.run_install(action="reinstall", AF_KEEP_EXISTING_SECRETS="0")
            self.assertEqual(no_rot.returncode, 0, no_rot.stdout + no_rot.stderr)
            self.assertEqual(_parse_kv_file(creds_path), creds_1)

            # AF_KEEP_EXISTING_SECRETS=0 + AF_FORCE_PASSWORD_ROTATION=1 rotates all 3 passwords
            rot = fx.run_install(
                action="reinstall",
                AF_KEEP_EXISTING_SECRETS="0",
                AF_FORCE_PASSWORD_ROTATION="1",
            )
            self.assertEqual(rot.returncode, 0, rot.stdout + rot.stderr)
            creds_2 = _parse_kv_file(creds_path)
            for key in ("MEDIAMTX_PUBLISHER_PASS", "MEDIAMTX_VIEWER_PASS", "MEDIAMTX_ADMIN_PASS"):
                self.assertNotEqual(creds_2[key], creds_1[key])
            cfg = yaml.safe_load((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"))
            by_user = {u["user"]: u for u in cfg["authInternalUsers"]}
            self.assertEqual(by_user["publisher"]["pass"], _sha256_b64(creds_2["MEDIAMTX_PUBLISHER_PASS"]))
            self.assertEqual(by_user["viewer"]["pass"], _sha256_b64(creds_2["MEDIAMTX_VIEWER_PASS"]))
            self.assertEqual(by_user["admin"]["pass"], _sha256_b64(creds_2["MEDIAMTX_ADMIN_PASS"]))

            # Legacy 2-credential file (pre-viewer) upgrades smoothly preserving publisher & admin
            creds_path.write_text(
                f"MEDIAMTX_PUBLISHER_USER=publisher\n"
                f"MEDIAMTX_PUBLISHER_PASS={creds_2['MEDIAMTX_PUBLISHER_PASS']}\n"
                f"MEDIAMTX_ADMIN_USER=admin\n"
                f"MEDIAMTX_ADMIN_PASS={creds_2['MEDIAMTX_ADMIN_PASS']}\n",
                encoding="utf-8",
            )
            upg = fx.run_install(action="update", AF_FIXTURE_VERSION="2.2.0")
            self.assertEqual(upg.returncode, 0, upg.stdout + upg.stderr)
            creds_3 = _parse_kv_file(creds_path)
            self.assertEqual(creds_3["MEDIAMTX_PUBLISHER_PASS"], creds_2["MEDIAMTX_PUBLISHER_PASS"])
            self.assertEqual(creds_3["MEDIAMTX_ADMIN_PASS"], creds_2["MEDIAMTX_ADMIN_PASS"])
            self.assertGreaterEqual(len(creds_3["MEDIAMTX_VIEWER_PASS"]), 24)

            # Incomplete credentials files (missing admin, missing viewer pass when viewer user present, or CRLF) fail closed
            for bad_content in (
                "MEDIAMTX_PUBLISHER_USER=publisher\nMEDIAMTX_PUBLISHER_PASS=abc123456789012345678901\n",
                "MEDIAMTX_PUBLISHER_USER=publisher\nMEDIAMTX_PUBLISHER_PASS=abc123456789012345678901\n"
                "MEDIAMTX_VIEWER_USER=viewer\nMEDIAMTX_VIEWER_PASS=\n"
                "MEDIAMTX_ADMIN_USER=admin\nMEDIAMTX_ADMIN_PASS=def123456789012345678901\n",
                "MEDIAMTX_PUBLISHER_USER=publisher\r\nMEDIAMTX_PUBLISHER_PASS=abc123456789012345678901\r\n"
                "MEDIAMTX_VIEWER_USER=viewer\r\nMEDIAMTX_VIEWER_PASS=ghi123456789012345678901\r\n"
                "MEDIAMTX_ADMIN_USER=admin\r\nMEDIAMTX_ADMIN_PASS=def123456789012345678901\r\n",
            ):
                creds_path.write_bytes(bad_content.encode("utf-8"))
                fail = fx.run_install(action="update", AF_FIXTURE_VERSION="2.3.0")
                self.assertNotEqual(fail.returncode, 0)

    def test_symlink_hardlink_refusal_and_preexisting_group_handling(self):
        # Symlinked /opt/mediamtx refused on install
        with MediaMTXFixture() as fx:
            decoy = fx.root / "opt/decoy"
            decoy.mkdir(parents=True)
            (fx.root / "opt/mediamtx").symlink_to(decoy)
            res = fx.run_install()
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())

        # Regular file at /var/lib/mediamtx refused up front
        with MediaMTXFixture() as fx:
            (fx.root / "var/lib").mkdir(parents=True, exist_ok=True)
            (fx.root / "var/lib/mediamtx").write_text("not-a-dir\n", encoding="utf-8")
            res = fx.run_install()
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/mediamtx").exists())

        # Hardlinked /etc/mediamtx/credentials refused up front
        with MediaMTXFixture() as fx:
            (fx.root / "etc/mediamtx").mkdir(parents=True, exist_ok=True)
            other = fx.root / "etc/other-secret"
            other.write_text("secret\n", encoding="utf-8")
            os.link(other, fx.root / "etc/mediamtx/credentials")
            res = fx.run_install()
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/mediamtx").exists())

        # Remover does NOT follow symlinked /opt/mediamtx to delete target/.af-version
        with MediaMTXFixture() as fx:
            other_app = fx.root / "opt/other-app"
            other_app.mkdir(parents=True)
            target_ver = other_app / ".af-version"
            target_ver.write_text("9.9.9\n", encoding="utf-8")
            (fx.root / "opt/mediamtx").symlink_to(other_app)
            rem = fx.run_remove(delete_data=False)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertFalse((fx.root / "opt/mediamtx").exists() or (fx.root / "opt/mediamtx").is_symlink())
            self.assertTrue(target_ver.is_file())
            self.assertEqual(target_ver.read_text(encoding="utf-8").strip(), "9.9.9")

        # Pre-existing mediamtx group without user: uses useradd -g mediamtx, and rollback preserves group
        with MediaMTXFixture(user_exists=False, group_exists=True) as fx:
            ok = fx.run_install()
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            cmds = _read_commands(fx.root)
            useradd_calls = [c for c in cmds if c[0] == "useradd"]
            self.assertEqual(len(useradd_calls), 1)
            self.assertIn("-g", useradd_calls[0])
            self.assertNotIn("--user-group", useradd_calls[0])

        with MediaMTXFixture(user_exists=False, group_exists=True) as fx:
            fail = fx.run_install(AF_FIXTURE_FAILURE="readiness")
            self.assertNotEqual(fail.returncode, 0)
            self.assertFalse((fx.root / "mock-user-mediamtx").exists())
            self.assertTrue((fx.root / "mock-group-mediamtx").exists())

    def test_readiness_and_firewall_failure_rollback_fresh_and_update(self):
        # Fresh install readiness failure -> cleans up /etc/mediamtx, /var/lib/mediamtx, user+group, no lock/fw
        with MediaMTXFixture() as fx:
            failed = fx.run_install(AF_FIXTURE_FAILURE="readiness", AF_MEDIAMTX_EXPOSE="rtsp,srt")
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/mediamtx").exists())
            self.assertFalse((fx.root / "etc/mediamtx").exists())
            self.assertFalse((fx.root / "var/lib/mediamtx").exists())
            self.assertFalse((fx.root / "etc/systemd/system/af-mediamtx.service").exists())
            self.assertFalse((fx.root / "mock-user-mediamtx").exists())
            self.assertFalse((fx.root / "mock-group-mediamtx").exists())
            self.assertEqual(fx.ufw_rules_for_mediamtx(), [])

        # Fresh install mid-way firewall sync failure (port 1 opens, port 2 fails) -> rolls back firewall & state!
        with MediaMTXFixture() as fx:
            failed_fw = fx.run_install(
                AF_MEDIAMTX_EXPOSE="rtsp,rtmp,srt",
                AF_MTX_TEST_UFW_FAIL_AFTER_ALLOW="1",
            )
            self.assertNotEqual(failed_fw.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "etc/mediamtx").exists())
            self.assertFalse((fx.root / "var/lib/mediamtx").exists())
            self.assertFalse((fx.root / "mock-user-mediamtx").exists())
            self.assertEqual(fx.ufw_rules_for_mediamtx(), [])
            self.assertEqual(fx.ufw_operator_rules(), [("22/tcp", False), ("22/tcp", True)])

        # Update post-firewall write_lock failure -> restores prior version/config AND rolls back firewall rules!
        with MediaMTXFixture() as fx:
            ok = fx.run_install(AF_FIXTURE_VERSION="2.1.0", AF_MEDIAMTX_EXPOSE="rtsp")
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            orig_cfg = (fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8")
            orig_creds = (fx.root / "etc/mediamtx/credentials").read_text(encoding="utf-8")
            orig_env = (fx.root / "etc/mediamtx/mediamtx.env").read_text(encoding="utf-8")
            orig_fw = [("8554/tcp", False), ("8554/tcp", True)]
            self.assertEqual(fx.ufw_rules_for_mediamtx(), orig_fw)

            # Mid-way firewall sync failure when expanding exposure to rtsp,rtmp,srt
            failed_upd_fw = fx.run_install(
                action="update",
                AF_FIXTURE_VERSION="2.2.0",
                AF_MEDIAMTX_EXPOSE="rtsp,rtmp,srt",
                AF_MTX_TEST_UFW_FAIL_AFTER_ALLOW="1",
            )
            self.assertNotEqual(failed_upd_fw.returncode, 0)
            self.assertEqual((fx.root / "opt/mediamtx/.af-version").read_text(encoding="utf-8").strip(), "2.1.0")
            self.assertEqual((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"), orig_cfg)
            self.assertEqual((fx.root / "etc/mediamtx/credentials").read_text(encoding="utf-8"), orig_creds)
            self.assertEqual((fx.root / "etc/mediamtx/mediamtx.env").read_text(encoding="utf-8"), orig_env)
            # Firewall rolled back cleanly to the previously persisted rtsp-only exposure!
            self.assertEqual(fx.ufw_rules_for_mediamtx(), orig_fw)
            self.assertTrue((fx.root / "active-af-mediamtx.service").is_file())

            # Post-firewall write_lock failure (after firewall sync succeeded) -> rolls back firewall too!
            retained_blocker = fx.root / "install/.mediamtx.retained"
            retained_blocker.mkdir()
            try:
                failed_lock = fx.run_install(
                    action="update",
                    AF_FIXTURE_VERSION="2.2.0",
                    AF_MEDIAMTX_EXPOSE="rtsp,rtmp,srt",
                )
            finally:
                retained_blocker.rmdir()
            self.assertNotEqual(failed_lock.returncode, 0)
            self.assertEqual((fx.root / "opt/mediamtx/.af-version").read_text(encoding="utf-8").strip(), "2.1.0")
            self.assertEqual((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"), orig_cfg)
            self.assertEqual(fx.ufw_rules_for_mediamtx(), orig_fw)
            self.assertTrue((fx.root / "active-af-mediamtx.service").is_file())

    def test_retained_uninstall_reexposure_warning_and_purge(self):
        with MediaMTXFixture() as fx:
            res = fx.run_install(AF_MEDIAMTX_EXPOSE="rtsp,srt")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            creds_before = (fx.root / "etc/mediamtx/credentials").read_text(encoding="utf-8")
            (fx.root / "var/lib/mediamtx/operator.sentinel").write_text("keep-me\n", encoding="utf-8")
            expected_fw = [
                ("8554/tcp", False), ("8554/tcp", True),
                ("8890/udp", False), ("8890/udp", True),
            ]
            self.assertEqual(fx.ufw_rules_for_mediamtx(), expected_fw)

            # Retained uninstall (DELETE_DATA=false)
            rem = fx.run_remove(delete_data=False)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertTrue((fx.root / "install/.mediamtx.retained").is_file())
            self.assertFalse((fx.root / "opt/mediamtx").exists())
            self.assertFalse((fx.root / "etc/systemd/system/af-mediamtx.service").exists())
            self.assertTrue((fx.root / "var/lib/mediamtx/operator.sentinel").is_file())
            self.assertEqual((fx.root / "etc/mediamtx/credentials").read_text(encoding="utf-8"), creds_before)
            self.assertEqual(fx.ufw_rules_for_mediamtx(), [])
            self.assertEqual(fx.ufw_operator_rules(), [("22/tcp", False), ("22/tcp", True)])
            self.assertTrue((fx.root / "mock-user-mediamtx").exists())

            # Fresh install after retained uninstall emits clear progress warning naming ports
            reinst = fx.run_install(action="install")
            self.assertEqual(reinst.returncode, 0, reinst.stdout + reinst.stderr)
            self.assertIn("8554/tcp", reinst.stdout)
            self.assertIn("8890/udp", reinst.stdout)
            self.assertIn("WARNING:", reinst.stdout)
            self.assertEqual((fx.root / "etc/mediamtx/credentials").read_text(encoding="utf-8"), creds_before)
            self.assertEqual(fx.ufw_rules_for_mediamtx(), expected_fw)

            # Purge (DELETE_DATA=true) removes everything, purges user/group, and closes firewall
            purge = fx.run_remove(delete_data=True)
            self.assertEqual(purge.returncode, 0, purge.stdout + purge.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "install/.mediamtx.retained").exists())
            self.assertFalse((fx.root / "opt/mediamtx").exists())
            self.assertFalse((fx.root / "var/lib/mediamtx").exists())
            self.assertFalse((fx.root / "etc/mediamtx").exists())
            self.assertFalse((fx.root / "mock-user-mediamtx").exists())
            self.assertFalse((fx.root / "mock-group-mediamtx").exists())
            self.assertEqual(fx.ufw_rules_for_mediamtx(), [])
            self.assertEqual(fx.ufw_operator_rules(), [("22/tcp", False), ("22/tcp", True)])

    def test_env_file_parsing_matches_runner_semantics(self):
        # R3-4: mediamtx.env parsing must match af-runner (last occurrence wins, optional export prefix, single/double quotes)
        with MediaMTXFixture() as fx:
            env_path = fx.root / "etc/mediamtx/mediamtx.env"
            env_path.parent.mkdir(parents=True, exist_ok=True)
            env_path.write_text(
                "# operator-edited env file\n"
                "AF_APP_PORT=8501\n"
                'export AF_APP_PORT="8505"\n'
                "AF_MEDIAMTX_API_PORT=8502\n"
                "  export AF_MEDIAMTX_API_PORT='18502'\n"
                "AF_MEDIAMTX_SRT_PORT=8890\n"
                'AF_MEDIAMTX_SRT_PORT="18891"\n'
                "AF_MEDIAMTX_EXPOSE=rtmp\n"
                "  export AF_MEDIAMTX_EXPOSE='rtsp,srt'\n"
                "AF_MEDIAMTX_ANON_READ=1\n"
                'export AF_MEDIAMTX_ANON_READ="0"\n',
                encoding="utf-8",
            )
            env_path.chmod(0o600)
            res = fx.run_install(port=None)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            cfg = yaml.safe_load((fx.root / "etc/mediamtx/mediamtx.yml").read_text(encoding="utf-8"))
            self.assertEqual(cfg["hlsAddress"], "127.0.0.1:8505")
            self.assertEqual(cfg["apiAddress"], "127.0.0.1:18502")
            self.assertEqual(cfg["srtAddress"], ":18891")
            self.assertEqual(cfg["rtspAddress"], ":8554")
            self.assertEqual(cfg["rtmpAddress"], "127.0.0.1:1936")
            self.assertNotIn("any", [u["user"] for u in cfg["authInternalUsers"]])
            self.assertEqual(
                fx.ufw_rules_for_mediamtx(),
                [("18891/udp", False), ("18891/udp", True), ("8554/tcp", False), ("8554/tcp", True)],
            )
            # Rewritten mediamtx.env is canonicalized
            env_data = _parse_kv_file(env_path)
            self.assertEqual(env_data["AF_APP_PORT"], "8505")
            self.assertEqual(env_data["AF_MEDIAMTX_API_PORT"], "18502")
            self.assertEqual(env_data["AF_MEDIAMTX_SRT_PORT"], "18891")
            self.assertEqual(env_data["AF_MEDIAMTX_EXPOSE"], "rtsp,srt")
            self.assertEqual(env_data["AF_MEDIAMTX_ANON_READ"], "0")

            # Invalid last value fails loudly instead of silently falling back to earlier line
            env_path.write_text(
                "AF_MEDIAMTX_API_PORT=18502\n"
                'export AF_MEDIAMTX_API_PORT="notaport"\n',
                encoding="utf-8",
            )
            bad = fx.run_install(action="update", port=None, AF_FIXTURE_VERSION="2.2.0")
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn("AF_MEDIAMTX_API_PORT", bad.stderr)

    def test_free_port_precheck_and_partial_staging_cleanup(self):
        # O12 / R3-5: free-port pre-check rejects an occupied TCP port BEFORE mutation and names env key
        with MediaMTXFixture() as fx:
            squatter = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            squatter.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            squatter.bind(("127.0.0.1", 0))
            squatter.listen(1)
            busy_port = squatter.getsockname()[1]
            try:
                res = fx.run_install(AF_MEDIAMTX_API_PORT=str(busy_port))
            finally:
                squatter.close()
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("already in use", res.stderr)
            self.assertIn("AF_MEDIAMTX_API_PORT", res.stderr)
            self.assertIn("mediamtx.env", res.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/mediamtx").exists())
            self.assertFalse((fx.root / "etc/mediamtx").exists())
            self.assertFalse((fx.root / "mock-user-mediamtx").exists())
            self.assertEqual(list((fx.root / "opt").glob("mediamtx.af-validate.*")), [])

        # R3-5: free-port pre-check rejects an occupied UDP SRT port (even if squatter set SO_REUSEADDR)
        with MediaMTXFixture() as fx:
            udp_squatter = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            udp_squatter.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            udp_squatter.bind(("127.0.0.1", 0))
            busy_udp = udp_squatter.getsockname()[1]
            try:
                res_udp = fx.run_install(AF_MEDIAMTX_SRT_PORT=str(busy_udp))
            finally:
                udp_squatter.close()
            self.assertNotEqual(res_udp.returncode, 0)
            self.assertIn("SRT UDP port", res_udp.stderr)
            self.assertIn("AF_MEDIAMTX_SRT_PORT", res_udp.stderr)
            self.assertIn("mediamtx.env", res_udp.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/mediamtx").exists())

        # R3-5: free-port pre-check rejects an occupied WebRTC ICE UDP port when webrtc is exposed
        with MediaMTXFixture() as fx:
            ice_squatter = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            ice_squatter.bind(("127.0.0.1", 0))
            busy_ice = ice_squatter.getsockname()[1]
            try:
                res_ice = fx.run_install(
                    AF_MEDIAMTX_EXPOSE="webrtc",
                    AF_MEDIAMTX_WEBRTC_UDP_PORT=str(busy_ice),
                )
            finally:
                ice_squatter.close()
            self.assertNotEqual(res_ice.returncode, 0)
            self.assertIn("WebRTC ICE UDP port", res_ice.stderr)
            self.assertIn("AF_MEDIAMTX_WEBRTC_UDP_PORT", res_ice.stderr)
            self.assertIn("mediamtx.env", res_ice.stderr)
            self.assertFalse(fx.lock.exists())

        # N6: mid-staging failure (interrupted backup guard inside stage_app_archive) cleans up
        # validation dir, scratch dir, and newly created user/group cleanly.
        with MediaMTXFixture() as fx:
            pending_backup = fx.root / "opt/mediamtx.af-backup.123456"
            pending_backup.mkdir(parents=True)
            (pending_backup / ".af-archive-owner").write_text("af-mediamtx\n", encoding="utf-8")
            (pending_backup / ".af-archive-pending").touch()
            res_stage = fx.run_install()
            self.assertNotEqual(res_stage.returncode, 0)
            self.assertIn("interrupted application update", res_stage.stderr)
            self.assertFalse((fx.root / "mock-user-mediamtx").exists())
            self.assertFalse((fx.root / "mock-group-mediamtx").exists())
            self.assertEqual(list((fx.root / "opt").glob("mediamtx.af-validate.*")), [])
            self.assertEqual(list((fx.root / "var/tmp").glob("mediamtx-work-*")), [])

        # N6 (after stage_app_archive installs its EXIT trap): failing systemctl stop mid-staging
        # still runs mediamtx_rollback_cleanup via ERR trap and removes scratch + created user/group.
        with MediaMTXFixture() as fx:
            real_sc_dir = fx.root / "real-systemctl"
            real_sc_dir.mkdir()
            shutil.copyfile(fx.commands / "systemctl", real_sc_dir / "systemctl")
            (real_sc_dir / "systemctl").chmod(0o755)
            fx._install_shim(
                "systemctl",
                f"""#!{sys.executable}
import os, pathlib, sys
args = sys.argv[1:]
if "stop" in args:
    sys.stderr.write("simulated systemctl stop failure mid-staging\\n")
    sys.exit(1)
os.execv(str(pathlib.Path(os.environ["AF_FIXTURE_ROOT"]) / "real-systemctl/systemctl"), ["systemctl", *args])
""",
            )
            (fx.root / "active-af-mediamtx.service").touch()
            res_stop = fx.run_install()
            self.assertNotEqual(res_stop.returncode, 0)
            self.assertIn("Cannot prove af-mediamtx is stopped", res_stop.stderr)
            self.assertFalse((fx.root / "mock-user-mediamtx").exists())
            self.assertFalse((fx.root / "mock-group-mediamtx").exists())
            self.assertEqual(list((fx.root / "opt").glob("mediamtx.af-validate.*")), [])
            self.assertEqual(list((fx.root / "var/tmp").glob("mediamtx-work-*")), [])

        # R3-7: SIGTERM arriving mid-staging (after stage_app_archive installs its EXIT/INT/TERM traps)
        # still runs mediamtx_rollback_cleanup and cleans up TMP_WORK, validation dir, and created user/group.
        with MediaMTXFixture() as fx:
            real_sc_dir = fx.root / "real-systemctl"
            real_sc_dir.mkdir()
            shutil.copyfile(fx.commands / "systemctl", real_sc_dir / "systemctl")
            (real_sc_dir / "systemctl").chmod(0o755)
            fx._install_shim(
                "systemctl",
                f"""#!{sys.executable}
import os, pathlib, signal, sys
args = sys.argv[1:]
if "stop" in args:
    # Signal the parent installer bash process while inside stage_app_archive
    os.kill(os.getppid(), signal.SIGTERM)
    sys.exit(143)
os.execv(str(pathlib.Path(os.environ["AF_FIXTURE_ROOT"]) / "real-systemctl/systemctl"), ["systemctl", *args])
""",
            )
            (fx.root / "active-af-mediamtx.service").touch()
            res_term = fx.run_install()
            self.assertNotEqual(res_term.returncode, 0)
            self.assertFalse((fx.root / "mock-user-mediamtx").exists())
            self.assertFalse((fx.root / "mock-group-mediamtx").exists())
            self.assertEqual(list((fx.root / "opt").glob("mediamtx.af-validate.*")), [])
            self.assertEqual(list((fx.root / "var/tmp").glob("mediamtx-work-*")), [])

    def test_target_version_pinning(self):
        # N7: real github_latest_tag resolves AF_TARGET_VERSION and pins release + receipt
        with MediaMTXFixture(use_real_github_latest_tag=True) as fx:
            ok = fx.run_install(AF_TARGET_VERSION="v1.22.5")
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            self.assertEqual((fx.root / "opt/mediamtx/.af-version").read_text(encoding="utf-8").strip(), "1.22.5")
            cmds = _read_commands(fx.root)
            self.assertTrue(
                any(
                    c[0] == "curl" and any("v1.22.5/mediamtx_v1.22.5_linux_amd64.tar.gz" in a for a in c)
                    for c in cmds
                ),
                f"Expected curl download for v1.22.5, got: {cmds}",
            )

        # AF_TARGET_VERSION below MIN_SUPPORTED_VERSION fails closed before mutation
        with MediaMTXFixture(use_real_github_latest_tag=True) as fx:
            low = fx.run_install(AF_TARGET_VERSION="1.21.9")
            self.assertNotEqual(low.returncode, 0)
            self.assertIn("below minimum supported version", low.stderr)
            self.assertFalse((fx.root / "opt/mediamtx").exists())
            self.assertFalse(fx.lock.exists())

    def test_optional_real_binary_validate_conf(self):
        # N7: optional (skipped-if-absent) test running the real mediamtx --validate-conf on generated configs
        real_bin = _find_real_mediamtx_binary()
        if real_bin is None:
            self.skipTest("Real mediamtx binary not available (set AF_MEDIAMTX_REAL_BIN or install on PATH)")
        with MediaMTXFixture() as fx:
            for label, extra_env in (
                ("default", {"AF_FIXTURE_VERSION": "1.22.1"}),
                ("anon_read_0", {"action": "reinstall", "AF_FIXTURE_VERSION": "1.22.1", "AF_MEDIAMTX_ANON_READ": "0"}),
                ("all_exposed", {
                    "action": "reinstall",
                    "AF_FIXTURE_VERSION": "1.22.1",
                    "AF_MEDIAMTX_ANON_READ": "1",
                    "AF_MEDIAMTX_EXPOSE": "rtsp,rtmp,srt,webrtc",
                }),
            ):
                with self.subTest(profile=label):
                    res = fx.run_install(**extra_env)
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    cfg_path = fx.root / "etc/mediamtx/mediamtx.yml"
                    proc = subprocess.run(
                        [str(real_bin), f"--validate-conf={cfg_path}"],
                        env={"PATH": "/usr/local/bin:/usr/bin:/bin", "LANG": "C.UTF-8"},
                        capture_output=True,
                        text=True,
                        timeout=15,
                        check=False,
                    )
                    self.assertEqual(
                        proc.returncode,
                        0,
                        f"Real mediamtx --validate-conf failed for {label}: {proc.stdout}\n{proc.stderr}",
                    )
                    self.assertIn("configuration file is valid", proc.stdout)

            # R3-6: Also validate the operator-customized update fixture (custom recordPath,
            # rtspUDPSourcePortRange, UDP source, custom user) against the real binary.
            cfg_path = fx.root / "etc/mediamtx/mediamtx.yml"
            op_cfg = yaml.safe_load(cfg_path.read_text(encoding="utf-8"))
            op_cfg["pathDefaults"] = {
                "record": True,
                "recordFormat": "fmp4",
                "recordPath": "/srv/custom-recordings/%path/%Y-%m-%d_%H-%M-%S",
            }
            op_cfg["paths"] = {
                "all_others": None,
                "cam_front": {
                    "source": "rtsp://10.0.0.10:554/h264",
                    "sourceOnDemand": True,
                    "rtspUDPSourcePortRange": [8000, 8001],
                },
                "ts_in": {
                    "source": "udp+mpegts://0.0.0.0:9123",
                },
            }
            cfg_path.write_text(yaml.safe_dump(op_cfg, sort_keys=False), encoding="utf-8")
            upd = fx.run_install(action="update", AF_FIXTURE_VERSION="1.22.1")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            proc = subprocess.run(
                [str(real_bin), f"--validate-conf={cfg_path}"],
                env={"PATH": "/usr/local/bin:/usr/bin:/bin", "LANG": "C.UTF-8"},
                capture_output=True,
                text=True,
                timeout=15,
                check=False,
            )
            self.assertEqual(
                proc.returncode,
                0,
                f"Real mediamtx --validate-conf failed for operator_custom: {proc.stdout}\n{proc.stderr}",
            )
            self.assertIn("configuration file is valid", proc.stdout)

class MediaMTXCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "mediamtx")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
