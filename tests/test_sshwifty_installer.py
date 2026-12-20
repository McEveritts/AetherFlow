"""Isolated lifecycle, security, integrity, and rollback tests for Sshwifty."""

import hashlib
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture

UPSTREAM_COMMON_FIELDS = frozenset((
    "HostName",
    "SharedKey",
    "DialTimeout",
    "Socks5",
    "Socks5User",
    "Socks5Password",
    "Hooks",
    "HookTimeout",
    "PinnedSSHFingerprints",
    "Servers",
    "Presets",
    "OnlyAllowPresetRemotes",
))
UPSTREAM_SERVER_FIELDS = frozenset((
    "ListenInterface",
    "ListenPort",
    "InitialTimeout",
    "ReadTimeout",
    "WriteTimeout",
    "HeartbeatTimeout",
    "ReadDelay",
    "WriteDelay",
    "AllowedOrigins",
    "TLSCertificateFile",
    "TLSCertificateKeyFile",
    "ServerMessage",
))


def make_sshwifty_tar_gz(
    arch: str = "amd64",
    payload: bytes = b"#!/bin/sh\necho sshwifty-v1\n",
    extra_entries: dict[str, bytes | tuple[str, str]] | None = None,
    include_binary: bool = True,
) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        if include_binary:
            bin_name = f"sshwifty_linux_{arch}"
            ti = tarfile.TarInfo(bin_name)
            ti.size = len(payload)
            ti.mode = 0o755
            tf.addfile(ti, io.BytesIO(payload))

        readme = b"# Sshwifty\n"
        ri = tarfile.TarInfo("README.md")
        ri.size = len(readme)
        ri.mode = 0o644
        tf.addfile(ri, io.BytesIO(readme))

        for name, val in (extra_entries or {}).items():
            if isinstance(val, tuple):
                kind, target = val
                ei = tarfile.TarInfo(name)
                ei.type = tarfile.SYMTYPE if kind == "symlink" else tarfile.LNKTYPE
                ei.linkname = target
                tf.addfile(ei)
            else:
                ei = tarfile.TarInfo(name)
                ei.size = len(val)
                ei.mode = 0o644
                tf.addfile(ei, io.BytesIO(val))
    return buf.getvalue()


class SshwiftyFixture(InstallerFixture):
    """InstallerFixture extended with realistic nirui/sshwifty GitHub releases, account state, and env-leak checks."""

    def __init__(self):
        super().__init__("sshwifty")
        self.scratch_dir = self.root / "var/tmp/af-scratch"
        self.scratch_dir.mkdir(parents=True, exist_ok=True)
        self.accounts_file = self.root / "accounts.json"
        self.set_accounts({}, {})
        self._install_sshwifty_shims()
        self.configure_release()

    def prepare_release(self):
        # SshwiftyFixture serves its own per-release tarballs via configure_release();
        # only write tiny placeholders required by InstallerFixture.run().
        (self.root / "release.tar.gz").write_bytes(b"placeholder")
        (self.root / "influxdb2.tar.gz").write_bytes(b"placeholder")

    def set_accounts(self, passwd: dict[str, dict], group: dict[str, dict]):
        self.accounts_file.write_text(
            json.dumps({"passwd": passwd, "group": group}),
            encoding="utf-8",
        )

    def get_accounts(self) -> dict:
        return json.loads(self.accounts_file.read_text(encoding="utf-8"))

    def _install_shim(self, name: str, script: str):
        path = self.commands / name
        path.write_text(script, encoding="utf-8")
        path.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(path, d / name)
            (d / name).chmod(0o755)

    def _install_sshwifty_shims(self):
        # Stateful account shims (getent, useradd, groupadd, usermod, userdel, groupdel)
        account_helper = (
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "cmd = pathlib.Path(sys.argv[0]).name\n"
            "args = sys.argv[1:]\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps([cmd, *args]) + '\\n')\n"
            "acc_file = root / 'accounts.json'\n"
            "acc = json.loads(acc_file.read_text(encoding='utf-8')) if acc_file.exists() else {'passwd': {}, 'group': {}}\n"
            "if cmd == 'getent':\n"
            "    if len(args) >= 2 and args[0] == 'passwd':\n"
            "        u = acc['passwd'].get(args[1])\n"
            "        if not u: sys.exit(2)\n"
            "        print(f\"{args[1]}:x:{u['uid']}:{u['gid']}::{u.get('home', '/var/lib/sshwifty')}:{u.get('shell', '/usr/sbin/nologin')}\")\n"
            "        sys.exit(0)\n"
            "    if len(args) >= 2 and args[0] == 'group':\n"
            "        g = acc['group'].get(args[1])\n"
            "        if not g: sys.exit(2)\n"
            "        print(f\"{args[1]}:x:{g['gid']}:\")\n"
            "        sys.exit(0)\n"
            "    sys.exit(2)\n"
            "elif cmd == 'useradd':\n"
            "    user = args[-1]\n"
            "    if user in acc['passwd']:\n"
            "        sys.stderr.write(f'useradd: user {user!r} already exists\\n')\n"
            "        sys.exit(9)\n"
            "    gid = 999\n"
            "    if '--user-group' in args or '-U' in args:\n"
            "        if user in acc['group']:\n"
            "            sys.stderr.write(f'useradd: group {user} exists - if you want to add this user to that group, use -g.\\n')\n"
            "            sys.exit(9)\n"
            "        acc['group'][user] = {'gid': 999}\n"
            "    else:\n"
            "        grp = None\n"
            "        for i, a in enumerate(args):\n"
            "            if a in ('-g', '--gid') and i + 1 < len(args):\n"
            "                grp = args[i + 1]\n"
            "        if grp is not None:\n"
            "            if grp not in acc['group']:\n"
            "                sys.stderr.write(f'useradd: group {grp!r} does not exist\\n')\n"
            "                sys.exit(6)\n"
            "            gid = acc['group'][grp]['gid']\n"
            "    shell = '/usr/sbin/nologin'\n"
            "    home = '/var/lib/sshwifty'\n"
            "    for i, a in enumerate(args):\n"
            "        if a in ('-s', '--shell') and i + 1 < len(args): shell = args[i + 1]\n"
            "        if a in ('-d', '--home-dir') and i + 1 < len(args): home = args[i + 1]\n"
            "    acc['passwd'][user] = {'uid': 999, 'gid': gid, 'home': home, 'shell': shell}\n"
            "    acc_file.write_text(json.dumps(acc), encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "elif cmd == 'groupadd':\n"
            "    grp = args[-1]\n"
            "    if grp in acc['group']:\n"
            "        sys.stderr.write(f'groupadd: group {grp!r} already exists\\n')\n"
            "        sys.exit(9)\n"
            "    gid = 999\n"
            "    for i, a in enumerate(args):\n"
            "        if a in ('-g', '--gid') and i + 1 < len(args):\n"
            "            gid = int(args[i + 1])\n"
            "    acc['group'][grp] = {'gid': gid}\n"
            "    acc_file.write_text(json.dumps(acc), encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "elif cmd == 'usermod':\n"
            "    user = args[-1]\n"
            "    if user not in acc['passwd']:\n"
            "        sys.exit(6)\n"
            "    for i, a in enumerate(args):\n"
            "        if a in ('-g', '--gid') and i + 1 < len(args):\n"
            "            g = args[i + 1]\n"
            "            if g.isdigit():\n"
            "                acc['passwd'][user]['gid'] = int(g)\n"
            "            elif g in acc['group']:\n"
            "                acc['passwd'][user]['gid'] = acc['group'][g]['gid']\n"
            "            else:\n"
            "                sys.exit(6)\n"
            "    acc_file.write_text(json.dumps(acc), encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "elif cmd == 'userdel':\n"
            "    user = args[-1]\n"
            "    removed = acc['passwd'].pop(user, None)\n"
            "    # Model Debian/Ubuntu USERGROUPS_ENAB yes: deleting a user also deletes a\n"
            "    # same-named primary group when no other user shares that primary GID.\n"
            "    if removed is not None and user in acc['group'] and acc['group'][user]['gid'] == removed['gid']:\n"
            "        if not any(other['gid'] == removed['gid'] for other in acc['passwd'].values()):\n"
            "            acc['group'].pop(user, None)\n"
            "    acc_file.write_text(json.dumps(acc), encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "elif cmd == 'groupdel':\n"
            "    grp = args[-1]\n"
            "    acc['group'].pop(grp, None)\n"
            "    acc_file.write_text(json.dumps(acc), encoding='utf-8')\n"
            "    sys.exit(0)\n"
        )
        for name in ("getent", "useradd", "groupadd", "usermod", "userdel", "groupdel"):
            self._install_shim(name, account_helper)

        # Wrap apt-get and tar to detect leaked AF_CONFIG_PASS / AF_PASS in child environments
        real_apt_dir = self.root / "real-apt"
        real_apt_dir.mkdir(exist_ok=True)
        shutil.copyfile(self.root / "host-command", real_apt_dir / "apt-get")
        (real_apt_dir / "apt-get").chmod(0o755)
        self._install_shim(
            "apt-get",
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "leaked = [v for v in ('AF_CONFIG_PASS', 'AF_PASS') if v in os.environ]\n"
            "if leaked:\n"
            "    with (root / 'env-leaks.jsonl').open('a') as f:\n"
            "        f.write(json.dumps({'cmd': 'apt-get', 'vars': leaked}) + '\\n')\n"
            "os.execv(str(root / 'real-apt/apt-get'), ['apt-get', *sys.argv[1:]])\n",
        )

        real_tar = shutil.which("tar") or "/usr/bin/tar"
        self._install_shim(
            "tar",
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "leaked = [v for v in ('AF_CONFIG_PASS', 'AF_PASS') if v in os.environ]\n"
            "if leaked:\n"
            "    with (root / 'env-leaks.jsonl').open('a') as f:\n"
            "        f.write(json.dumps({'cmd': 'tar', 'vars': leaked}) + '\\n')\n"
            f"os.execv({real_tar!r}, ['tar', *sys.argv[1:]])\n",
        )

        # systemctl shim supporting `systemctl show -p Environment -- <unit>` by reading the unit
        # file and any .service.d/*.conf drop-ins (matching systemd's Environment= reset semantics),
        # delegating all other operations to InstallerFixture's base systemctl mock.
        real_systemctl_dir = self.root / "real-systemctl"
        real_systemctl_dir.mkdir(exist_ok=True)
        shutil.copyfile(self.root / "host-command", real_systemctl_dir / "systemctl")
        (real_systemctl_dir / "systemctl").chmod(0o755)
        self._install_shim(
            "systemctl",
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, shlex, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "is_show_env = (\n"
            "    len(args) >= 2\n"
            "    and args[0] == 'show'\n"
            "    and ('--property=Environment' in args or any(args[i] == '-p' and i + 1 < len(args) and args[i + 1] == 'Environment' for i in range(len(args))))\n"
            ")\n"
            "if is_show_env:\n"
            "    with (root / 'commands.jsonl').open('a') as f:\n"
            "        f.write(json.dumps(['systemctl', *args]) + '\\n')\n"
            "    unit = next((a for a in reversed(args) if not a.startswith('-')), '')\n"
            "    if unit and not unit.endswith(('.service', '.timer', '.socket')):\n"
            "        unit += '.service'\n"
            "    files = []\n"
            "    unit_file = root / 'etc/systemd/system' / unit\n"
            "    if unit_file.is_file():\n"
            "        files.append(unit_file)\n"
            "    dropin_dir = root / 'etc/systemd/system' / (unit + '.d')\n"
            "    if dropin_dir.is_dir():\n"
            "        files.extend(sorted(p for p in dropin_dir.iterdir() if p.is_file() and p.name.endswith('.conf')))\n"
            "    tokens = []\n"
            "    for fpath in files:\n"
            "        for raw_line in fpath.read_text(encoding='utf-8').splitlines():\n"
            "            line = raw_line.strip()\n"
            "            if line.startswith('Environment='):\n"
            "                val = line[len('Environment='):]\n"
            "                if val == '':\n"
            "                    tokens = []\n"
            "                else:\n"
            "                    tokens.extend(shlex.split(val))\n"
            "    print('Environment=' + ' '.join(shlex.quote(t) for t in tokens))\n"
            "    sys.exit(0)\n"
            "os.execv(str(root / 'real-systemctl/systemctl'), ['systemctl', *args])\n",
        )

        # dpkg shim with AF_TEST_ARCH override
        real_dpkg_dir = self.root / "real-dpkg"
        real_dpkg_dir.mkdir(exist_ok=True)
        shutil.copyfile(self.root / "host-command", real_dpkg_dir / "dpkg")
        (real_dpkg_dir / "dpkg").chmod(0o755)
        self._install_shim(
            "dpkg",
            "#!/usr/bin/env python3\n"
            "import os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "if '--print-architecture' in args:\n"
            "    print(os.environ.get('AF_TEST_ARCH', 'amd64'))\n"
            "    sys.exit(0)\n"
            "os.execv(str(root / 'real-dpkg/dpkg'), ['dpkg', *args])\n",
        )

        # curl shim serving nirui/sshwifty GitHub API, release tarballs, SUM.sha512,
        # env-leak detection, and Host header enforcement for readiness probes.
        real_curl_dir = self.root / "real-curl"
        real_curl_dir.mkdir(exist_ok=True)
        shutil.copyfile(self.root / "host-command", real_curl_dir / "curl")
        (real_curl_dir / "curl").chmod(0o755)
        self._install_shim(
            "curl",
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys, urllib.parse\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "leaked = [v for v in ('AF_CONFIG_PASS', 'AF_PASS') if v in os.environ]\n"
            "if leaked:\n"
            "    with (root / 'env-leaks.jsonl').open('a') as f:\n"
            "        f.write(json.dumps({'cmd': 'curl', 'vars': leaked}) + '\\n')\n"
            "url = next((a for a in args if a.startswith(('http://', 'https://'))), '')\n"
            "target = ''\n"
            "headers = []\n"
            "for i, a in enumerate(args):\n"
            "    if a in ('-o', '--output') and i + 1 < len(args):\n"
            "        target = args[i + 1]\n"
            "    elif a in ('-H', '--header') and i + 1 < len(args):\n"
            "        headers.append(args[i + 1])\n"
            "if url.startswith('http://127.0.0.1:') and os.environ.get('AF_TEST_ENFORCE_HOSTNAME') == '1':\n"
            "    with (root / 'commands.jsonl').open('a') as f:\n"
            "        f.write(json.dumps(['curl', *args]) + '\\n')\n"
            "    if os.environ.get('AF_FIXTURE_FAILURE') == 'readiness':\n"
            "        sys.exit(22)\n"
            "    cfg_file = root / 'etc/sshwifty/sshwifty.conf.json'\n"
            "    expected_host = ''\n"
            "    if cfg_file.is_file():\n"
            "        expected_host = json.loads(cfg_file.read_text(encoding='utf-8')).get('HostName') or ''\n"
            "    if expected_host:\n"
            "        sent_hosts = [h.split(':', 1)[1].strip() for h in headers if h.lower().startswith('host:')]\n"
            "        matched = any(h == expected_host or h.startswith(expected_host + ':') for h in sent_hosts)\n"
            "        if not matched:\n"
            "            sys.stderr.write('curl: (22) The requested URL returned error: 403\\n')\n"
            "            sys.exit(22)\n"
            "    print('<html>Sshwifty</html>')\n"
            "    sys.exit(0)\n"
            "spec_file = root / 'sshwifty-releases.json'\n"
            "if spec_file.exists() and ('/repos/nirui/sshwifty/' in url or '/nirui/sshwifty/releases/download/' in url):\n"
            "    with (root / 'commands.jsonl').open('a') as f:\n"
            "        f.write(json.dumps(['curl', *args]) + '\\n')\n"
            "    if os.environ.get('AF_FIXTURE_FAILURE') == 'download':\n"
            "        sys.stderr.write('curl: (22) The requested URL returned error: 503\\n')\n"
            "        sys.exit(22)\n"
            "    spec = json.loads(spec_file.read_text(encoding='utf-8'))\n"
            "    bare = url.split('?', 1)[0]\n"
            "    api_errors = spec.get('api_errors') or {}\n"
            "    if bare == 'https://api.github.com/repos/nirui/sshwifty/releases/latest':\n"
            "        if 'latest' in api_errors:\n"
            "            sys.stderr.write(api_errors['latest'] + '\\n')\n"
            "            sys.exit(22)\n"
            "        latest_tag = spec['latest']\n"
            "        body = json.dumps(spec['releases'][latest_tag]).encode('utf-8')\n"
            "        if target:\n"
            "            pathlib.Path(target).write_bytes(body)\n"
            "        else:\n"
            "            sys.stdout.buffer.write(body)\n"
            "        sys.exit(0)\n"
            "    if bare.startswith('https://api.github.com/repos/nirui/sshwifty/releases/tags/'):\n"
            "        req_tag = urllib.parse.unquote(bare.split('/releases/tags/', 1)[1])\n"
            "        if req_tag in api_errors:\n"
            "            sys.stderr.write(api_errors[req_tag] + '\\n')\n"
            "            sys.exit(22)\n"
            "        if '*' in api_errors:\n"
            "            sys.stderr.write(api_errors['*'] + '\\n')\n"
            "            sys.exit(22)\n"
            "        if req_tag not in spec['releases']:\n"
            "            sys.stderr.write('curl: (22) The requested URL returned error: 404\\n')\n"
            "            sys.exit(22)\n"
            "        body = json.dumps(spec['releases'][req_tag]).encode('utf-8')\n"
            "        if target:\n"
            "            pathlib.Path(target).write_bytes(body)\n"
            "        else:\n"
            "            sys.stdout.buffer.write(body)\n"
            "        sys.exit(0)\n"
            "    if bare in spec['files']:\n"
            "        payload = (root / spec['files'][bare]).read_bytes()\n"
            "        if target:\n"
            "            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)\n"
            "            pathlib.Path(target).write_bytes(payload)\n"
            "        else:\n"
            "            sys.stdout.buffer.write(payload)\n"
            "        sys.exit(0)\n"
            "    sys.stderr.write('curl: (22) The requested URL returned error: 404\\n')\n"
            "    sys.exit(22)\n"
            "os.execv(str(root / 'real-curl/curl'), ['curl', *args])\n",
        )

    def configure_release(
        self,
        *,
        tag: str = "0.4.15-beta-release-prebuild",
        version_in_asset: str = "0.4.15-beta-release",
        arch: str = "amd64",
        tar_bytes: bytes | None = None,
        corrupt_sha256: bool = False,
        omit_sha256: bool = False,
        include_sum512: bool = True,
        corrupt_sum512: bool = False,
        sum512_text_override: str | None = None,
        draft: bool = False,
        tag_name_override: str | None = None,
        api_errors: dict[str, str] | None = None,
        set_latest: bool = True,
    ) -> dict[str, str]:
        if tar_bytes is None:
            tar_bytes = make_sshwifty_tar_gz(arch=arch, payload=f"#!/bin/sh\necho {tag}\n".encode())

        spec_file = self.root / "sshwifty-releases.json"
        if spec_file.exists():
            spec = json.loads(spec_file.read_text(encoding="utf-8"))
        else:
            spec = {"latest": tag, "releases": {}, "files": {}, "api_errors": {}}

        if api_errors is not None:
            spec["api_errors"] = dict(api_errors)

        effective_tag = tag_name_override if tag_name_override is not None else tag
        asset_name = f"sshwifty_{version_in_asset}_linux_{arch}.tar.gz"
        asset_url = f"https://github.com/nirui/sshwifty/releases/download/{effective_tag}/{asset_name}"
        tar_rel = f"assets/{tag}-{asset_name}"
        tar_path = self.root / tar_rel
        tar_path.parent.mkdir(parents=True, exist_ok=True)
        tar_path.write_bytes(tar_bytes)
        spec["files"][asset_url] = tar_rel

        tar_sha256 = "0" * 64 if corrupt_sha256 else hashlib.sha256(tar_bytes).hexdigest()
        asset_obj = {
            "name": asset_name,
            "browser_download_url": asset_url,
        }
        if not omit_sha256:
            asset_obj["digest"] = f"sha256:{tar_sha256}"

        assets = [asset_obj]
        if include_sum512:
            if sum512_text_override is not None:
                sum_text = sum512_text_override.encode("utf-8")
            else:
                tar_sha512 = "f" * 128 if corrupt_sum512 else hashlib.sha512(tar_bytes).hexdigest()
                sum_text = f"{tar_sha512}  ./{asset_name}\n".encode("utf-8")
            sum_url = f"https://github.com/nirui/sshwifty/releases/download/{effective_tag}/SUM.sha512"
            sum_rel = f"assets/{tag}-SUM.sha512"
            (self.root / sum_rel).write_bytes(sum_text)
            spec["files"][sum_url] = sum_rel
            sum_obj = {
                "name": "SUM.sha512",
                "browser_download_url": sum_url,
                "digest": f"sha256:{hashlib.sha256(sum_text).hexdigest()}",
            }
            assets.append(sum_obj)

        spec["releases"][tag] = {
            "tag_name": effective_tag,
            "name": effective_tag,
            "prerelease": False,
            "draft": draft,
            "assets": assets,
        }
        if set_latest:
            spec["latest"] = tag

        spec_file.write_text(json.dumps(spec), encoding="utf-8")
        return {"asset_name": asset_name, "sha256": hashlib.sha256(tar_bytes).hexdigest()}

    def run_installer(self, action="install", port=8530, extra_env=None):
        env = {"AF_JOB_SCRATCH_ROOT": str(self.scratch_dir)}
        if extra_env:
            env.update(extra_env)
        return self.run(action=action, port=port, **env)

    def run_remover(self, delete_data=False, extra_env=None):
        env = dict(extra_env or {})
        env["DELETE_DATA"] = "true" if delete_data else "false"
        return self.run(action="remove", **env)

    def read_commands(self) -> list[list[str]]:
        cmd_file = self.root / "commands.jsonl"
        if not cmd_file.exists():
            return []
        return [json.loads(line) for line in cmd_file.read_text(encoding="utf-8").splitlines() if line.strip()]

    def scratch_leftovers(self) -> list[str]:
        return sorted(p.name for p in self.scratch_dir.iterdir())


class SshwiftyInstallerTests(unittest.TestCase):
    def _new_fixture(self) -> SshwiftyFixture:
        fx = SshwiftyFixture()
        self.addCleanup(fx.close)
        return fx

    def test_package_automation_registration_beta_channel(self):
        automation = json.loads((ROOT / "config/package_automation.json").read_text(encoding="utf-8"))
        self.assertIn("sshwifty", automation)
        entry = automation["sshwifty"]
        self.assertEqual(entry.get("update_source"), "github")
        self.assertEqual(entry.get("update_channel"), "beta")
        self.assertEqual(entry.get("update_repo"), "nirui/sshwifty")
        self.assertIs(entry.get("require_download_sha256"), True)
        self.assertEqual(entry.get("version_command"), ["cat", "/opt/sshwifty/.af-version"])

    def test_fresh_install_security_posture_perms_schema_and_secret_hygiene(self):
        fx1 = self._new_fixture()
        res1 = fx1.run_installer(port=8530)
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        cfg_path = fx1.root / "etc/sshwifty/sshwifty.conf.json"
        policy_path = fx1.root / "etc/sshwifty/policy.env"
        receipt_path = fx1.root / "etc/sshwifty/shared_key.txt"
        cfg_dir = fx1.root / "etc/sshwifty"
        data_dir = fx1.root / "var/lib/sshwifty"
        runtime_dir = fx1.root / "run/af-sshwifty"
        snapshot_path = runtime_dir / "sshwifty.conf.json"
        bin_path = fx1.root / "opt/sshwifty/sshwifty"
        validator_path = fx1.root / "opt/sshwifty/af-sshwifty-validate"
        ver_path = fx1.root / "opt/sshwifty/.af-version"
        unit_path = fx1.root / "etc/systemd/system/af-sshwifty.service"

        self.assertTrue(cfg_path.is_file())
        self.assertTrue(policy_path.is_file())
        self.assertTrue(receipt_path.is_file())
        self.assertTrue(runtime_dir.is_dir())
        self.assertTrue(snapshot_path.is_file())
        self.assertEqual(snapshot_path.read_bytes(), cfg_path.read_bytes())
        self.assertTrue(bin_path.is_file())
        self.assertTrue(validator_path.is_file())
        self.assertTrue(fx1.lock.is_file())
        self.assertEqual(ver_path.read_text(encoding="utf-8").strip(), "0.4.15-beta-release-prebuild")
        self.assertEqual(fx1.scratch_leftovers(), [])

        # Strict DAC permissions
        self.assertEqual(cfg_dir.stat().st_mode & 0o777, 0o750)
        self.assertEqual(cfg_path.stat().st_mode & 0o777, 0o640)
        self.assertEqual(policy_path.stat().st_mode & 0o777, 0o640)
        self.assertEqual(receipt_path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(data_dir.stat().st_mode & 0o777, 0o750)
        self.assertEqual(runtime_dir.stat().st_mode & 0o777, 0o750)
        self.assertEqual(snapshot_path.stat().st_mode & 0o777, 0o640)
        self.assertEqual(bin_path.stat().st_mode & 0o777, 0o755)
        self.assertEqual(validator_path.stat().st_mode & 0o777, 0o755)
        self.assertEqual(unit_path.stat().st_mode & 0o777, 0o644)

        policy_text = policy_path.read_text(encoding="utf-8")
        self.assertIn("AF_SSHWIFTY_ALLOW_PRESETS=0\n", policy_text)
        self.assertIn("AF_SSHWIFTY_ALLOW_ANY_REMOTE=0\n", policy_text)

        # Installed ExecStartPre=+ validator passes both in snapshot mode and dry-run mode
        env_snap = {k: v for k, v in os.environ.items() if k != "SSHWIFTY_CONFIG"}
        env_snap["SSHWIFTY_CONFIG"] = str(snapshot_path)
        val_res = subprocess.run(
            [
                sys.executable, "-I", "-B", str(validator_path),
                "--mode", "runtime",
                "--config", str(cfg_path),
                "--policy-env", str(policy_path),
                "--expected-port", "8530",
                "--snapshot-out", str(snapshot_path),
                "--service-user", "sshwifty",
                "--service-group", "sshwifty",
            ],
            capture_output=True,
            text=True,
            env=env_snap,
        )
        self.assertEqual(val_res.returncode, 0, val_res.stdout + val_res.stderr)

        env_dry = {k: v for k, v in os.environ.items() if k != "SSHWIFTY_CONFIG"}
        val_dry = subprocess.run(
            [
                sys.executable, "-I", "-B", str(validator_path),
                "--mode", "runtime",
                "--config", str(cfg_path),
                "--policy-env", str(policy_path),
                "--expected-port", "8530",
            ],
            capture_output=True,
            text=True,
            env=env_dry,
        )
        self.assertEqual(val_dry.returncode, 0, val_dry.stdout + val_dry.stderr)

        # Config contents & static upstream Go struct schema verification
        cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
        self.assertTrue(set(cfg.keys()).issubset(UPSTREAM_COMMON_FIELDS))
        self.assertEqual(cfg["HostName"], "")
        self.assertEqual(cfg["Socks5"], "")
        self.assertEqual(cfg["Socks5User"], "")
        self.assertEqual(cfg["Socks5Password"], "")
        self.assertEqual(cfg["Presets"], [])
        self.assertIs(cfg["OnlyAllowPresetRemotes"], True)

        self.assertEqual(len(cfg["Servers"]), 1)
        srv = cfg["Servers"][0]
        self.assertTrue(set(srv.keys()).issubset(UPSTREAM_SERVER_FIELDS))
        self.assertEqual(srv["ListenInterface"], "127.0.0.1")
        self.assertEqual(srv["ListenPort"], 8530)
        self.assertEqual(srv["TLSCertificateFile"], "")
        self.assertEqual(srv["TLSCertificateKeyFile"], "")
        self.assertGreater(srv["InitialTimeout"], 0)
        self.assertGreater(srv["ReadTimeout"], 0)
        self.assertGreater(srv["WriteTimeout"], 0)

        shared_key_1 = cfg["SharedKey"]
        self.assertIsInstance(shared_key_1, str)
        self.assertGreaterEqual(len(shared_key_1), 32)
        receipt_text_1 = receipt_path.read_text(encoding="utf-8")
        self.assertIn(f"SharedKey={shared_key_1}\n", receipt_text_1)
        self.assertIn("deny-all (OnlyAllowPresetRemotes=true, Presets=0)", receipt_text_1)
        self.assertIn("/run/af-sshwifty/sshwifty.conf.json", receipt_text_1)
        self.assertIn("never SIGHUP", receipt_text_1)

        # Secret must never leak to argv, logs, stdout, or stderr
        cmds_raw = (fx1.root / "commands.jsonl").read_text(encoding="utf-8")
        log_raw = (fx1.root / "var/log/aetherflow/install-sshwifty.log").read_text(encoding="utf-8")
        self.assertNotIn(shared_key_1, cmds_raw)
        self.assertNotIn(shared_key_1, log_raw)
        self.assertNotIn(shared_key_1, res1.stdout)
        self.assertNotIn(shared_key_1, res1.stderr)

        # Final progress mentions receipt path and actual effective deny-all posture
        self.assertIn("[PROGRESS:100]", res1.stdout)
        self.assertIn("/etc/sshwifty/shared_key.txt", res1.stdout)
        self.assertIn("OnlyAllowPresetRemotes=true, Presets=0", res1.stdout)

        # Path-specific ownership verification
        cmds = fx1.read_commands()
        self.assertTrue(any(c[0] == "chown" and "root:root" in c and str(receipt_path) in c for c in cmds))
        self.assertTrue(any(c[0] == "chown" and "root:sshwifty" in c and str(cfg_path) in c for c in cmds))
        self.assertTrue(any(c[0] == "chown" and "root:sshwifty" in c and str(policy_path) in c for c in cmds))
        self.assertTrue(any(c[0] == "chown" and "sshwifty:sshwifty" in c and str(data_dir) in c for c in cmds))

        # No double start: enable without --now followed by single restart
        systemctl_cmds = [c for c in cmds if c[0] == "systemctl"]
        self.assertIn(["systemctl", "enable", "af-sshwifty"], systemctl_cmds)
        self.assertFalse(any("--now" in c for c in systemctl_cmds))
        self.assertIn(["systemctl", "restart", "af-sshwifty"], systemctl_cmds)

        # Readiness probe hit http://127.0.0.1:8530/
        self.assertIn("http://127.0.0.1:8530/", cmds_raw)

        # Systemd unit hardening including validated runtime snapshot (R3-1/R3-2), restart bounds (R3-4),
        # --expected-port (R3-5), and KillSignal=SIGINT
        unit = unit_path.read_text(encoding="utf-8")
        self.assertIn("StartLimitIntervalSec=120\n", unit)
        self.assertIn("StartLimitBurst=5\n", unit)
        self.assertIn("User=sshwifty\n", unit)
        self.assertIn("Group=sshwifty\n", unit)
        self.assertIn(f"Environment=SSHWIFTY_CONFIG={snapshot_path}\n", unit)
        self.assertIn(
            f"ExecStartPre=+{fx1.root}/usr/bin/python3 -I -B {validator_path} "
            f"--mode runtime --config {cfg_path} --policy-env {policy_path} "
            f"--expected-port 8530 --snapshot-out {snapshot_path} "
            f"--service-user sshwifty --service-group sshwifty\n",
            unit,
        )
        self.assertNotIn("RuntimeDirectory=", unit)
        self.assertIn(f"ExecStart={bin_path}\n", unit)
        self.assertIn("Restart=on-failure\n", unit)
        self.assertIn("RestartSec=5\n", unit)
        self.assertIn("RestartPreventExitStatus=3\n", unit)
        self.assertIn("KillSignal=SIGINT\n", unit)
        self.assertIn("ProtectSystem=strict\n", unit)
        self.assertIn(f"ReadWritePaths={data_dir}\n", unit)
        self.assertIn("RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX\n", unit)
        self.assertIn("NoNewPrivileges=yes\n", unit)
        self.assertIn("CapabilityBoundingSet=\n", unit)
        self.assertIn("AmbientCapabilities=\n", unit)
        self.assertIn("MemoryDenyWriteExecute=yes\n", unit)

        # Randomness check: second fresh install produces a distinct key
        fx2 = self._new_fixture()
        res2 = fx2.run_installer(port=8530)
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        shared_key_2 = json.loads((fx2.root / "etc/sshwifty/sshwifty.conf.json").read_text(encoding="utf-8"))["SharedKey"]
        self.assertNotEqual(shared_key_1, shared_key_2)

    def test_af_config_pass_and_af_pass_honored_scrubbed_from_children_and_invalid_rejected(self):
        # 1) AF_CONFIG_PASS + AF_PASS both scrubbed before apt-get, curl, tar
        fx = self._new_fixture()
        supplied = "OperatorSuppliedKey!987654321"
        res = fx.run_installer(
            port=8531,
            extra_env={"AF_CONFIG_PASS": supplied, "AF_PASS": "FallbackPassThatMustBeScrubbed"},
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse((fx.root / "env-leaks.jsonl").exists(), "AF_CONFIG_PASS/AF_PASS leaked to child process env")

        cfg = json.loads((fx.root / "etc/sshwifty/sshwifty.conf.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg["SharedKey"], supplied)
        self.assertIn(f"SharedKey={supplied}\n", (fx.root / "etc/sshwifty/shared_key.txt").read_text(encoding="utf-8"))

        cmds_raw = (fx.root / "commands.jsonl").read_text(encoding="utf-8")
        log_raw = (fx.root / "var/log/aetherflow/install-sshwifty.log").read_text(encoding="utf-8")
        self.assertNotIn(supplied, cmds_raw)
        self.assertNotIn(supplied, log_raw)
        self.assertNotIn(supplied, res.stdout)
        self.assertNotIn(supplied, res.stderr)

        # 2) AF_PASS fallback works and is scrubbed from children
        fx_pass = self._new_fixture()
        res_pass = fx_pass.run_installer(port=8532, extra_env={"AF_PASS": "AfPassFallbackSecret!42"})
        self.assertEqual(res_pass.returncode, 0, res_pass.stdout + res_pass.stderr)
        self.assertFalse((fx_pass.root / "env-leaks.jsonl").exists())
        cfg_pass = json.loads((fx_pass.root / "etc/sshwifty/sshwifty.conf.json").read_text(encoding="utf-8"))
        self.assertEqual(cfg_pass["SharedKey"], "AfPassFallbackSecret!42")

        # 3) Whitespace, placeholder, <16-char, low-diversity, and Unicode Cc/Cf/Zs AF_CONFIG_PASS fail closed before mutation
        for label, bad_val in (
            ("whitespace", "   "),
            ("placeholder_upper", "WEB_ACCESS_PASSWORD"),
            ("placeholder_lower", "web_access_password"),
            ("one_char", "x"),
            ("fifteen_chars", "123456789012345"),
            ("padded_short", "a" + " " * 20),
            ("repeated_single_char", "a" * 16),
            ("low_diversity_7_distinct", "abcdefgabcdefgab"),
            ("zwsp_cf_16", "\u200b" * 16),
            ("embedded_cf", "StrongKey123456\u200b"),
            ("embedded_nbsp_zs", "StrongKey123456\u00a0"),
            ("embedded_space_zs", "Strong Key1234567"),
            ("embedded_ctrl_cc", "StrongKey123456\x1b"),
        ):
            with self.subTest(bad_pass=label):
                fx_bad = self._new_fixture()
                bad = fx_bad.run_installer(port=8530, extra_env={"AF_CONFIG_PASS": bad_val})
                self.assertNotEqual(bad.returncode, 0, f"{label} must fail closed")
                self.assertFalse((fx_bad.root / "opt/sshwifty").exists())
                self.assertFalse(fx_bad.lock.exists())

        # 4) Passing an invalid AF_CONFIG_PASS on update against a compliant running service
        # fails closed without stopping the healthy running service.
        bad_upd = fx.run_installer(
            action="update",
            port=8531,
            extra_env={"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": "too-short"},
        )
        self.assertNotEqual(bad_upd.returncode, 0)
        self.assertTrue((fx.root / "active-af-sshwifty.service").exists())

    def test_update_preserves_key_presets_unknown_keys_and_defaults_missing_security_fields(self):
        fx = self._new_fixture()
        first = fx.run_installer(port=8530)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)

        cfg_path = fx.root / "etc/sshwifty/sshwifty.conf.json"
        policy_path = fx.root / "etc/sshwifty/policy.env"
        receipt_path = fx.root / "etc/sshwifty/shared_key.txt"
        cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
        orig_key = cfg["SharedKey"]

        # Operator customizes presets, timeouts, ServerMessage, unknown non-variant key,
        # and explicitly disables OnlyAllowPresetRemotes
        cfg["OnlyAllowPresetRemotes"] = False
        cfg["DialTimeout"] = 15
        cfg["_operator_note"] = "keep-unknown-non-variant-key"
        cfg["Presets"] = [
            {"Title": "Bastion", "Type": "SSH", "Host": "10.0.0.5:22", "Meta": {"Encoding": "utf-8"}}
        ]
        cfg["Servers"][0]["ReadTimeout"] = 300
        cfg["Servers"][0]["ServerMessage"] = "Authorized operators only"
        cfg["Servers"][0]["ListenInterface"] = "0.0.0.0"
        cfg["Servers"][0]["TLSCertificateFile"] = "/etc/ssl/local.crt"
        cfg["Servers"][0]["TLSCertificateKeyFile"] = "/etc/ssl/local.key"
        cfg["Servers"].append({"ListenInterface": "0.0.0.0", "ListenPort": 9999})
        cfg_path.write_text(json.dumps(cfg, indent=2) + "\n", encoding="utf-8")

        fx.configure_release(
            tag="0.4.16-beta-release-prebuild",
            version_in_asset="0.4.16-beta-release",
            tar_bytes=make_sshwifty_tar_gz(payload=b"#!/bin/sh\necho sshwifty-v2\n"),
        )

        # Without policy.env acknowledgements, update refuses cleanly WITHOUT stopping the running service (R3-7)
        refused = fx.run_installer(action="update", port=8540)
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("AF_SSHWIFTY_ALLOW_PRESETS=1", refused.stderr + refused.stdout)
        self.assertTrue((fx.root / "active-af-sshwifty.service").exists())

        # Acknowledging only presets still refuses OnlyAllowPresetRemotes=false
        policy_path.write_text("AF_SSHWIFTY_ALLOW_PRESETS=1\nAF_SSHWIFTY_ALLOW_ANY_REMOTE=0\n", encoding="utf-8")
        policy_path.chmod(0o640)
        refused2 = fx.run_installer(action="update", port=8540)
        self.assertNotEqual(refused2.returncode, 0)
        self.assertIn("AF_SSHWIFTY_ALLOW_ANY_REMOTE=1", refused2.stderr + refused2.stdout)

        # Persisting both acknowledgements in root-owned policy.env allows update to succeed
        policy_path.write_text("AF_SSHWIFTY_ALLOW_PRESETS=1\nAF_SSHWIFTY_ALLOW_ANY_REMOTE=1\n", encoding="utf-8")
        policy_path.chmod(0o640)
        upd = fx.run_installer(
            action="update",
            port=8540,
            extra_env={"AF_CONFIG_PASS": "ignored-when-keeping-secrets"},
        )
        self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)

        updated = json.loads(cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(updated["SharedKey"], orig_key)
        self.assertEqual(updated["Presets"], cfg["Presets"])
        self.assertEqual(updated["_operator_note"], "keep-unknown-non-variant-key")
        self.assertIs(updated["OnlyAllowPresetRemotes"], False)
        self.assertEqual(updated["DialTimeout"], 15)
        self.assertEqual(len(updated["Servers"]), 1)
        self.assertEqual(updated["Servers"][0]["ListenInterface"], "127.0.0.1")
        self.assertEqual(updated["Servers"][0]["ListenPort"], 8540)
        self.assertEqual(updated["Servers"][0]["TLSCertificateFile"], "")
        self.assertEqual(updated["Servers"][0]["TLSCertificateKeyFile"], "")
        self.assertEqual(updated["Servers"][0]["ReadTimeout"], 300)
        self.assertEqual(updated["Servers"][0]["ServerMessage"], "Authorized operators only")
        self.assertEqual((fx.root / "opt/sshwifty/.af-version").read_text(encoding="utf-8").strip(), "0.4.16-beta-release-prebuild")
        self.assertIn("sshwifty-v2", (fx.root / "opt/sshwifty/sshwifty").read_text(encoding="utf-8"))
        # Unit ExecStartPre pins the updated port 8540 and runtime snapshot matches updated config
        self.assertIn("--expected-port 8540", (fx.root / "etc/systemd/system/af-sshwifty.service").read_text(encoding="utf-8"))
        self.assertEqual((fx.root / "run/af-sshwifty/sshwifty.conf.json").read_bytes(), cfg_path.read_bytes())

        combined = upd.stderr + (fx.root / "var/log/aetherflow/install-sshwifty.log").read_text(encoding="utf-8")
        self.assertIn("OnlyAllowPresetRemotes is false", combined)

        # Final progress line and receipt reflect actual effective arbitrary-dialing policy (N6)
        self.assertIn("OnlyAllowPresetRemotes=false, Presets=1", upd.stdout)
        self.assertNotIn("denied by default", upd.stdout)
        receipt_after = receipt_path.read_text(encoding="utf-8")
        self.assertIn("arbitrary remotes enabled (OnlyAllowPresetRemotes=false, Presets=1", receipt_after)

        # Presets-only posture (OnlyAllowPresetRemotes=true, Presets=1, AF_SSHWIFTY_ALLOW_PRESETS=1)
        updated["OnlyAllowPresetRemotes"] = True
        cfg_path.write_text(json.dumps(updated, indent=2) + "\n", encoding="utf-8")
        policy_path.write_text("AF_SSHWIFTY_ALLOW_PRESETS=1\nAF_SSHWIFTY_ALLOW_ANY_REMOTE=0\n", encoding="utf-8")
        policy_path.chmod(0o640)
        upd_presets = fx.run_installer(action="reinstall", port=8540)
        self.assertEqual(upd_presets.returncode, 0, upd_presets.stdout + upd_presets.stderr)
        self.assertIn("OnlyAllowPresetRemotes=true, Presets=1", upd_presets.stdout)
        self.assertIn("presets-only (OnlyAllowPresetRemotes=true, Presets=1", receipt_path.read_text(encoding="utf-8"))

        # Pre-existing config omitting OnlyAllowPresetRemotes and with Presets: null defaults safely
        fx_def = self._new_fixture()
        fx_def.file(
            "etc/sshwifty/sshwifty.conf.json",
            json.dumps({"SharedKey": "ExistingPreconfiguredKey123", "Presets": None, "Servers": []}) + "\n",
        )
        res_def = fx_def.run_installer(port=8530)
        self.assertEqual(res_def.returncode, 0, res_def.stdout + res_def.stderr)
        def_cfg = json.loads((fx_def.root / "etc/sshwifty/sshwifty.conf.json").read_text(encoding="utf-8"))
        self.assertIs(def_cfg["OnlyAllowPresetRemotes"], True)
        self.assertEqual(def_cfg["Presets"], [])
        self.assertEqual(def_cfg["SharedKey"], "ExistingPreconfiguredKey123")
        self.assertIn(
            "SharedKey=ExistingPreconfiguredKey123\n",
            (fx_def.root / "etc/sshwifty/shared_key.txt").read_text(encoding="utf-8"),
        )

    def test_key_rotation_and_rollback_of_config_and_receipt(self):
        fx = self._new_fixture()
        first = fx.run_installer(port=8530)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        cfg_path = fx.root / "etc/sshwifty/sshwifty.conf.json"
        receipt_path = fx.root / "etc/sshwifty/shared_key.txt"
        orig_cfg_text = cfg_path.read_text(encoding="utf-8")
        orig_receipt_text = receipt_path.read_text(encoding="utf-8")

        # 1) Failed rotation rolls back both config and shared_key.txt
        failed_key = "RolledBackKey!ShouldNotPersist"
        r_fail = fx.run_installer(
            action="update",
            port=8530,
            extra_env={
                "AF_KEEP_EXISTING_SECRETS": "0",
                "AF_CONFIG_PASS": failed_key,
                "AF_FIXTURE_FAILURE": "readiness",
            },
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertEqual(cfg_path.read_text(encoding="utf-8"), orig_cfg_text)
        self.assertEqual(receipt_path.read_text(encoding="utf-8"), orig_receipt_text)

        # 2) Successful rotation updates both config and receipt without leaking secret
        rotated_key = "RotatedKey!SecretValue2026"
        r_ok = fx.run_installer(
            action="update",
            port=8530,
            extra_env={"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": rotated_key},
        )
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertEqual(json.loads(cfg_path.read_text(encoding="utf-8"))["SharedKey"], rotated_key)
        self.assertIn(f"SharedKey={rotated_key}\n", receipt_path.read_text(encoding="utf-8"))
        self.assertNotIn(rotated_key, (fx.root / "commands.jsonl").read_text(encoding="utf-8"))
        self.assertNotIn(rotated_key, (fx.root / "var/log/aetherflow/install-sshwifty.log").read_text(encoding="utf-8"))
        self.assertNotIn(rotated_key, r_ok.stdout + r_ok.stderr)

    def test_case_variant_and_duplicate_json_keys_refused_before_mutation(self):
        cases = [
            (
                "sharedkey_variant",
                json.dumps({
                    "SharedKey": "strong-secret-key",
                    "sharedkey": "",
                    "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                }),
                "sharedkey",
            ),
            (
                "onlyallowpresetremotes_variant",
                json.dumps({
                    "SharedKey": "strong-secret-key",
                    "OnlyAllowPresetRemotes": True,
                    "onlyallowpresetremotes": False,
                    "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                }),
                "onlyallowpresetremotes",
            ),
            (
                "servers_variant",
                json.dumps({
                    "SharedKey": "strong-secret-key",
                    "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                    "servers": [{"ListenInterface": "0.0.0.0", "ListenPort": 9999}],
                }),
                "servers",
            ),
            (
                "listeninterface_variant",
                json.dumps({
                    "SharedKey": "strong-secret-key",
                    "Servers": [{"ListenInterface": "127.0.0.1", "listeninterface": "0.0.0.0", "ListenPort": 8530}],
                }),
                "listeninterface",
            ),
            (
                "preset_host_variant",
                json.dumps({
                    "SharedKey": "strong-secret-key",
                    "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                    "Presets": [{"Title": "Box", "Type": "SSH", "host": "10.0.0.5:22"}],
                }),
                "host",
            ),
            (
                "exact_duplicate_top_level",
                '{"SharedKey": "strong-secret-key", "SharedKey": "", "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}]}',
                "SharedKey",
            ),
            (
                "exact_duplicate_server",
                '{"SharedKey": "strong-secret-key", "Servers": [{"ListenInterface": "127.0.0.1", "ListenInterface": "0.0.0.0", "ListenPort": 8530}]}',
                "ListenInterface",
            ),
            (
                "long_s_sharedkey_variant",
                json.dumps(
                    {
                        "SharedKey": "strong-secret-key",
                        "\u017fharedKey": "",
                        "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                    },
                    ensure_ascii=False,
                ),
                "\\u017fharedKey",
            ),
            (
                "kelvin_sharedkey_variant",
                json.dumps(
                    {
                        "SharedKey": "strong-secret-key",
                        "Shared\u212aey": "",
                        "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                    },
                    ensure_ascii=False,
                ),
                "Shared\\u212aey",
            ),
            (
                "long_s_onlyallow_variant",
                json.dumps(
                    {
                        "SharedKey": "strong-secret-key",
                        "OnlyAllowPresetRemotes": True,
                        "OnlyAllowPre\u017fetRemotes": False,
                        "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                    },
                    ensure_ascii=False,
                ),
                "OnlyAllowPre\\u017fetRemotes",
            ),
        ]
        for label, raw_json, expected_key in cases:
            with self.subTest(case=label):
                fx = self._new_fixture()
                fx.file("etc/sshwifty/sshwifty.conf.json", raw_json)
                res = fx.run_installer(port=8530)
                self.assertNotEqual(res.returncode, 0, f"{label} must fail closed")
                self.assertIn(expected_key, res.stderr + res.stdout)
                self.assertFalse((fx.root / "opt/sshwifty").exists(), f"{label} mutated /opt/sshwifty")
                self.assertFalse(fx.lock.exists())

    def test_runtime_validator_execstartpre_enforces_policy_on_every_start(self):
        fx = self._new_fixture()
        res = fx.run_installer(port=8530)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        validator = fx.root / "opt/sshwifty/af-sshwifty-validate"
        cfg_path = fx.root / "etc/sshwifty/sshwifty.conf.json"
        policy_path = fx.root / "etc/sshwifty/policy.env"
        snapshot_path = fx.root / "run/af-sshwifty/sshwifty.conf.json"

        def run_val(extra_env=None, *, expected_port=8530, snapshot_out=None, set_env_snapshot=False):
            env = {k: v for k, v in os.environ.items() if k != "SSHWIFTY_CONFIG"}
            if set_env_snapshot and snapshot_out is not None:
                env["SSHWIFTY_CONFIG"] = str(snapshot_out)
            if extra_env:
                env.update(extra_env)
            cmd = [
                sys.executable, "-I", "-B", str(validator),
                "--mode", "runtime",
                "--config", str(cfg_path),
                "--policy-env", str(policy_path),
            ]
            if expected_port is not None:
                cmd.extend(["--expected-port", str(expected_port)])
            if snapshot_out is not None:
                cmd.extend(["--snapshot-out", str(snapshot_out)])
            return subprocess.run(cmd, capture_output=True, text=True, env=env)

        base_cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(run_val().returncode, 0)
        self.assertEqual(run_val(snapshot_out=snapshot_path, set_env_snapshot=True).returncode, 0)

        # R3-5: Mismatched --expected-port fails closed
        r_bad_port = run_val(expected_port=8599)
        self.assertEqual(r_bad_port.returncode, 3)
        self.assertIn("does not match expected port 8599", r_bad_port.stderr)

        # R3-2: Effective SSHWIFTY_CONFIG mismatch / unset / empty / SSHWIFTY_ENV_RENAMED refused
        for label, env_override, snap_arg in (
            ("snap_unset_env", {}, snapshot_path),
            ("snap_empty_env", {"SSHWIFTY_CONFIG": ""}, snapshot_path),
            ("snap_wrong_path", {"SSHWIFTY_CONFIG": str(cfg_path)}, snapshot_path),
            ("snap_renamed_indirection", {"SSHWIFTY_CONFIG": "SSHWIFTY_ENV_RENAMED:ALT_CFG"}, snapshot_path),
            ("dryrun_wrong_path", {"SSHWIFTY_CONFIG": str(fx.root / "etc/sshwifty/other.json")}, None),
            ("dryrun_empty_env", {"SSHWIFTY_CONFIG": ""}, None),
            ("dryrun_renamed_indirection", {"SSHWIFTY_CONFIG": "SSHWIFTY_ENV_RENAMED:ALT_CFG"}, None),
        ):
            with self.subTest(env_case=label):
                r_env = run_val(extra_env=env_override, snapshot_out=snap_arg, set_env_snapshot=False)
                self.assertEqual(r_env.returncode, 3, f"{label} must fail closed")
                self.assertIn("SSHWIFTY_CONFIG", r_env.stderr)

        # R3-1: Snapshot path must be distinct from --config and never follow symlinks
        r_same = run_val(extra_env={"SSHWIFTY_CONFIG": str(cfg_path)}, snapshot_out=cfg_path)
        self.assertEqual(r_same.returncode, 3)
        self.assertIn("distinct", r_same.stderr)

        sym_run_dir = fx.root / "run/sym-sshwifty"
        real_target_dir = fx.root / "run/real-target"
        real_target_dir.mkdir(parents=True, exist_ok=True)
        sym_run_dir.symlink_to(real_target_dir)
        sym_snap = sym_run_dir / "sshwifty.conf.json"
        r_sym_snap = run_val(extra_env={"SSHWIFTY_CONFIG": str(sym_snap)}, snapshot_out=sym_snap)
        self.assertEqual(r_sym_snap.returncode, 3)

        # Bad configurations must all be rejected by ExecStartPre=+ validator (leaving prior snapshot untouched)
        orig_snap_bytes = snapshot_path.read_bytes()
        bad_configs = [
            ("placeholder_key", {**base_cfg, "SharedKey": "WEB_ACCESS_PASSWORD"}, "WEB_ACCESS_PASSWORD"),
            ("placeholder_lower", {**base_cfg, "SharedKey": "web_access_password"}, "WEB_ACCESS_PASSWORD"),
            ("short_key", {**base_cfg, "SharedKey": "s3cret-key"}, "too short"),
            ("empty_key", {**base_cfg, "SharedKey": ""}, "must not be empty"),
            ("null_key", {**base_cfg, "SharedKey": None}, "non-empty string"),
            ("repeated_char_key", {**base_cfg, "SharedKey": "a" * 16}, "character diversity"),
            ("low_diversity_7", {**base_cfg, "SharedKey": "abcdefgabcdefgab"}, "character diversity"),
            ("zwsp_cf_key", {**base_cfg, "SharedKey": "\u200b" * 16}, "format"),
            ("nbsp_zs_key", {**base_cfg, "SharedKey": "StrongKey123456\u00a0"}, "whitespace"),
            ("ctrl_cc_key", {**base_cfg, "SharedKey": "StrongKey123456\x07"}, "control"),
            ("uppercase_hostname", {**base_cfg, "HostName": "SSHWIFTY.example.com"}, "lower-case"),
            ("uppercase_ipv6_hostname", {**base_cfg, "HostName": "[2001:DB8::1]"}, "lower-case"),
            ("missing_onlyallow", {k: v for k, v in base_cfg.items() if k != "OnlyAllowPresetRemotes"}, "omits OnlyAllowPresetRemotes"),
            ("unack_onlyallow_false", {**base_cfg, "OnlyAllowPresetRemotes": False}, "AF_SSHWIFTY_ALLOW_ANY_REMOTE=1"),
            ("unack_presets", {**base_cfg, "Presets": [{"Title": "Box", "Type": "SSH", "Host": "127.0.0.1:22"}]}, "AF_SSHWIFTY_ALLOW_PRESETS=1"),
            ("non_loopback_iface", {**base_cfg, "Servers": [{**base_cfg["Servers"][0], "ListenInterface": "0.0.0.0"}]}, "ListenInterface"),
            ("alt_loopback_iface", {**base_cfg, "Servers": [{**base_cfg["Servers"][0], "ListenInterface": "127.0.0.2"}]}, "ListenInterface"),
            ("two_servers", {**base_cfg, "Servers": [base_cfg["Servers"][0], base_cfg["Servers"][0]]}, "exactly one"),
            ("tls_cert_set", {**base_cfg, "Servers": [{**base_cfg["Servers"][0], "TLSCertificateFile": "/etc/ssl/c.crt"}]}, "TLSCertificateFile"),
            ("tls_key_set", {**base_cfg, "Servers": [{**base_cfg["Servers"][0], "TLSCertificateKeyFile": "/etc/ssl/c.key"}]}, "TLSCertificateKeyFile"),
            ("bool_port", {**base_cfg, "Servers": [{**base_cfg["Servers"][0], "ListenPort": True}]}, "ListenPort"),
            ("low_port", {**base_cfg, "Servers": [{**base_cfg["Servers"][0], "ListenPort": 80}]}, "ListenPort"),
            ("long_s_key", {**base_cfg, "\u017fharedKey": ""}, "\\u017fharedKey"),
            ("kelvin_key", {**base_cfg, "Shared\u212aey": ""}, "Shared\\u212aey"),
            ("long_s_onlyallow", {**base_cfg, "OnlyAllowPre\u017fetRemotes": False}, "OnlyAllowPre\\u017fetRemotes"),
            ("lower_listen", {**base_cfg, "Servers": [{**base_cfg["Servers"][0], "listeninterface": "127.0.0.2"}]}, "listeninterface"),
        ]
        for label, bad_obj, expected_msg in bad_configs:
            with self.subTest(runtime_bad=label):
                cfg_path.write_text(json.dumps(bad_obj, ensure_ascii=False) + "\n", encoding="utf-8")
                cfg_path.chmod(0o640)
                r = run_val(snapshot_out=snapshot_path, set_env_snapshot=True)
                self.assertEqual(r.returncode, 3, f"{label} must fail runtime validation with exit 3")
                self.assertIn(expected_msg, r.stderr)
                self.assertEqual(snapshot_path.read_bytes(), orig_snap_bytes)

        # Boundary key strength (16 chars, 8 distinct non-whitespace/non-format chars) passes
        cfg_path.write_text(json.dumps({**base_cfg, "SharedKey": "abcdefghabcdefgh"}) + "\n", encoding="utf-8")
        cfg_path.chmod(0o640)
        r_edge_ok = run_val(snapshot_out=snapshot_path, set_env_snapshot=True)
        self.assertEqual(r_edge_ok.returncode, 0, r_edge_ok.stderr)
        self.assertEqual(snapshot_path.read_bytes(), cfg_path.read_bytes())

        # Trailing garbage & exact duplicate key rejected
        cfg_path.write_text(json.dumps(base_cfg) + ' {"SharedKey": ""}\n', encoding="utf-8")
        self.assertNotEqual(run_val().returncode, 0)
        cfg_path.write_text('{"SharedKey":"StrongValidKey123456","SharedKey":"","Servers":[{"ListenInterface":"127.0.0.1","ListenPort":8530}],"OnlyAllowPresetRemotes":true}\n', encoding="utf-8")
        self.assertNotEqual(run_val().returncode, 0)

        # Restore valid config; test policy.env safety and acknowledgements
        cfg_path.write_text(json.dumps(base_cfg) + "\n", encoding="utf-8")
        cfg_path.chmod(0o640)

        # Group-writable / world-writable / malformed / unknown-key policy.env fail closed
        policy_path.chmod(0o660)
        self.assertNotEqual(run_val().returncode, 0)
        policy_path.chmod(0o642)
        self.assertNotEqual(run_val().returncode, 0)
        policy_path.chmod(0o640)
        policy_path.write_text("AF_SSHWIFTY_TYPO=1\n", encoding="utf-8")
        self.assertNotEqual(run_val().returncode, 0)
        policy_path.write_text("AF_SSHWIFTY_ALLOW_PRESETS=1\nAF_SSHWIFTY_ALLOW_PRESETS=0\n", encoding="utf-8")
        self.assertNotEqual(run_val().returncode, 0)

        # Process environment variables alone must NOT bypass persisted policy.env
        policy_path.write_text("AF_SSHWIFTY_ALLOW_PRESETS=0\nAF_SSHWIFTY_ALLOW_ANY_REMOTE=0\n", encoding="utf-8")
        policy_path.chmod(0o640)
        cfg_path.write_text(
            json.dumps({**base_cfg, "OnlyAllowPresetRemotes": False, "Presets": [{"Title": "Local", "Type": "SSH", "Host": "127.0.0.1:22"}]}) + "\n",
            encoding="utf-8",
        )
        r_env_only = run_val({"AF_SSHWIFTY_ALLOW_PRESETS": "1", "AF_SSHWIFTY_ALLOW_ANY_REMOTE": "1"})
        self.assertNotEqual(r_env_only.returncode, 0)

        # Valid acknowledgements permit Presets and OnlyAllowPresetRemotes=false independently
        policy_path.write_text("AF_SSHWIFTY_ALLOW_PRESETS=1\nAF_SSHWIFTY_ALLOW_ANY_REMOTE=0\n", encoding="utf-8")
        cfg_path.write_text(
            json.dumps({**base_cfg, "Presets": [{"Title": "Local", "Type": "SSH", "Host": "127.0.0.1:22"}]}) + "\n",
            encoding="utf-8",
        )
        r_presets = run_val()
        self.assertEqual(r_presets.returncode, 0, r_presets.stderr)

        # Adding OnlyAllowPresetRemotes=false still fails until AF_SSHWIFTY_ALLOW_ANY_REMOTE=1
        cfg_path.write_text(
            json.dumps({**base_cfg, "OnlyAllowPresetRemotes": False, "Presets": [{"Title": "Local", "Type": "SSH", "Host": "127.0.0.1:22"}]}) + "\n",
            encoding="utf-8",
        )
        self.assertNotEqual(run_val().returncode, 0)
        policy_path.write_text("AF_SSHWIFTY_ALLOW_PRESETS=1\nAF_SSHWIFTY_ALLOW_ANY_REMOTE=1\n", encoding="utf-8")
        r_both = run_val()
        self.assertEqual(r_both.returncode, 0, r_both.stderr)

        # Upstream placeholder key is STILL rejected even when both policy.env acknowledgements are enabled
        cfg_path.write_text(
            json.dumps({**base_cfg, "SharedKey": "WEB_ACCESS_PASSWORD", "OnlyAllowPresetRemotes": False, "Presets": [{"Title": "Local", "Type": "SSH", "Host": "127.0.0.1:22"}]}) + "\n",
            encoding="utf-8",
        )
        r_placeholder_acked = run_val()
        self.assertNotEqual(r_placeholder_acked.returncode, 0)
        self.assertIn("WEB_ACCESS_PASSWORD", r_placeholder_acked.stderr)
        cfg_path.write_text(json.dumps(base_cfg) + "\n", encoding="utf-8")

        # R3-3: Operator config file permissions — refuse world-readable, world-writable, group-writable,
        # and unrelated group-readable; accept 0640 and 0600.
        for bad_mode in (0o644, 0o641, 0o642, 0o660, 0o664, 0o666):
            with self.subTest(bad_mode=oct(bad_mode)):
                cfg_path.chmod(bad_mode)
                r_perm = run_val()
                self.assertEqual(r_perm.returncode, 3, f"mode {oct(bad_mode)} must fail runtime validation")
        for good_mode in (0o640, 0o600):
            with self.subTest(good_mode=oct(good_mode)):
                cfg_path.chmod(good_mode)
                r_perm = run_val()
                self.assertEqual(r_perm.returncode, 0, f"mode {oct(good_mode)} must pass: {r_perm.stderr}")

        # Verify unrelated group GID check directly via the emitted validator module (R3-3)
        loader = importlib.machinery.SourceFileLoader("af_sshwifty_validate_mod", str(validator))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        val_mod = importlib.util.module_from_spec(spec)
        loader.exec_module(val_mod)
        file_gid = cfg_path.stat().st_gid
        unrelated_allowed = (0, file_gid + 1)
        cfg_path.chmod(0o640)
        with self.assertRaisesRegex(ValueError, "service group"):
            val_mod.read_regular_nofollow(
                str(cfg_path),
                label="Sshwifty configuration",
                max_bytes=1024 * 1024,
                require_no_group_world_write=True,
                require_no_world_access=True,
                allowed_group_gids=unrelated_allowed,
                service_group_label="sshwifty",
            )
        # 0600 has no group bits, so it passes even when group differs
        cfg_path.chmod(0o600)
        self.assertIsInstance(
            val_mod.read_regular_nofollow(
                str(cfg_path),
                label="Sshwifty configuration",
                max_bytes=1024 * 1024,
                require_no_group_world_write=True,
                require_no_world_access=True,
                allowed_group_gids=unrelated_allowed,
                service_group_label="sshwifty",
            ),
            str,
        )
        cfg_path.chmod(0o640)

    def test_systemd_dropin_sshwifty_config_override_refused_at_install_time(self):
        fx = self._new_fixture()
        first = fx.run_installer(port=8530)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        dropin_dir = fx.root / "etc/systemd/system/af-sshwifty.service.d"
        dropin_dir.mkdir(parents=True, exist_ok=True)
        dropin_file = dropin_dir / "99-override.conf"

        # 1) Drop-ins overriding, clearing, or redirecting SSHWIFTY_CONFIG fail closed on update
        for label, dropin_text in (
            ("override_path", "[Service]\nEnvironment=SSHWIFTY_CONFIG=/etc/sshwifty/staging.json\n"),
            ("clear_env", "[Service]\nEnvironment=\n"),
            ("renamed_indirection", "[Service]\nEnvironment=SSHWIFTY_CONFIG=SSHWIFTY_ENV_RENAMED:ALT\n"),
        ):
            with self.subTest(dropin=label):
                dropin_file.write_text(dropin_text, encoding="utf-8")
                res = fx.run_installer(action="update", port=8530)
                self.assertNotEqual(res.returncode, 0, f"{label} drop-in must fail closed")
                self.assertIn("SSHWIFTY_CONFIG", res.stderr + res.stdout)

        # 2) Benign drop-in (no SSHWIFTY_CONFIG override) succeeds
        dropin_file.write_text("[Service]\nProtectHome=yes\n", encoding="utf-8")
        ok = fx.run_installer(action="update", port=8530)
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)

    def test_noncompliant_update_refused_without_stopping_running_service(self):
        # R3-7: Pre-install validation refuses non-compliant on-disk edits cleanly WITHOUT stopping
        # the already-running service (which continues serving its last validated runtime snapshot),
        # while the installed ExecStartPre=+ validator still blocks starting with the bad config.
        cases = [
            ("placeholder_key", lambda c: {**c, "SharedKey": "WEB_ACCESS_PASSWORD"}),
            ("short_key", lambda c: {**c, "SharedKey": "too-short"}),
            ("low_diversity_key", lambda c: {**c, "SharedKey": "a" * 20}),
            ("zwsp_key", lambda c: {**c, "SharedKey": "\u200b" * 20}),
            ("kelvin_variant", lambda c: {**c, "Shared\u212aey": ""}),
            ("uppercase_hostname", lambda c: {**c, "HostName": "SSHWIFTY.example.com"}),
            ("unack_presets", lambda c: {**c, "Presets": [{"Title": "Box", "Type": "SSH", "Host": "127.0.0.1:22"}]}),
            ("unack_allow_all", lambda c: {**c, "OnlyAllowPresetRemotes": False}),
        ]
        for label, mutate in cases:
            with self.subTest(case=label):
                fx = self._new_fixture()
                first = fx.run_installer(port=8530)
                self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
                self.assertTrue((fx.root / "active-af-sshwifty.service").exists())

                cfg_path = fx.root / "etc/sshwifty/sshwifty.conf.json"
                policy_path = fx.root / "etc/sshwifty/policy.env"
                snapshot_path = fx.root / "run/af-sshwifty/sshwifty.conf.json"
                orig_snap = snapshot_path.read_bytes()

                bad_cfg = mutate(json.loads(cfg_path.read_text(encoding="utf-8")))
                cfg_path.write_text(json.dumps(bad_cfg, ensure_ascii=False) + "\n", encoding="utf-8")
                cfg_path.chmod(0o640)

                (fx.root / "commands.jsonl").write_text("", encoding="utf-8")
                res = fx.run_installer(action="update", port=8530)
                self.assertNotEqual(res.returncode, 0, f"{label} update must fail closed")
                self.assertTrue(
                    (fx.root / "active-af-sshwifty.service").exists(),
                    f"{label}: running service must NOT be stopped on pre-install update refusal",
                )
                cmds = fx.read_commands()
                self.assertFalse(
                    any(c[0] == "systemctl" and "stop" in c for c in cmds),
                    f"{label}: expected no systemctl stop on pre-install refusal; got {cmds}",
                )
                self.assertEqual(snapshot_path.read_bytes(), orig_snap)
                self.assertEqual(
                    (fx.root / "opt/sshwifty/.af-version").read_text(encoding="utf-8").strip(),
                    "0.4.15-beta-release-prebuild",
                )

                # Runtime validator still refuses restart on the bad on-disk config
                env_snap = {k: v for k, v in os.environ.items() if k != "SSHWIFTY_CONFIG"}
                env_snap["SSHWIFTY_CONFIG"] = str(snapshot_path)
                val = subprocess.run(
                    [
                        sys.executable, "-I", "-B", str(fx.root / "opt/sshwifty/af-sshwifty-validate"),
                        "--mode", "runtime",
                        "--config", str(cfg_path),
                        "--policy-env", str(policy_path),
                        "--expected-port", "8530",
                        "--snapshot-out", str(snapshot_path),
                    ],
                    capture_output=True,
                    text=True,
                    env=env_snap,
                )
                self.assertEqual(val.returncode, 3, f"{label}: runtime validator must refuse restart")

    def test_single_source_of_truth_validator_and_summary_fail_loudly(self):
        # R3-10: Installer defines validator functions once (reused by writer via emit_sshwifty_validator_lib)
        installer_src = (ROOT / "packages/package/install/installpackage-sshwifty").read_text(encoding="utf-8")
        for fn_name in (
            "def reject_duplicate_keys(",
            "def validate_object_keys(",
            "def validate_hostname(",
            "def validate_shared_key(",
            "def parse_policy_env(",
        ):
            self.assertEqual(
                installer_src.count(fn_name),
                1,
                f"Expected single source of truth for {fn_name} in installpackage-sshwifty",
            )

        # Extract parse_sshwifty_config_summary and verify malformed/missing summaries fail loudly
        start = installer_src.index("parse_sshwifty_config_summary() {")
        end = installer_src.index("\n}\n", start) + 3
        fn_body = installer_src[start:end]

        def run_parser(summary_text: str) -> subprocess.CompletedProcess:
            script = (
                "set -euo pipefail\n"
                "print_warn() { printf 'WARN:%s\\n' \"$1\" >&2; }\n"
                "print_error() { printf 'ERR:%s\\n' \"$1\" >&2; }\n"
                "log_info() { printf 'INFO:%s\\n' \"$1\" >&2; }\n"
                + fn_body
                + "\nparse_sshwifty_config_summary \"$1\"\n"
                + "printf '%s|%s|%s\\n' \"$EFFECTIVE_HOSTNAME\" \"$EFFECTIVE_ONLY_ALLOW\" \"$EFFECTIVE_PRESETS_COUNT\"\n"
            )
            return subprocess.run(["bash", "-c", script, "_", summary_text], capture_output=True, text=True)

        ok = run_parser("HOSTNAME:\nONLYALLOW:false\nPRESETS:2\nINFO:ok\n")
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertEqual(ok.stdout.strip(), "|false|2")

        for label, bad_summary in (
            ("empty", ""),
            ("missing_onlyallow", "HOSTNAME:\nPRESETS:0\n"),
            ("missing_presets", "HOSTNAME:\nONLYALLOW:true\n"),
            ("missing_hostname", "ONLYALLOW:true\nPRESETS:0\n"),
            ("bad_onlyallow_value", "HOSTNAME:\nONLYALLOW:maybe\nPRESETS:0\n"),
            ("bad_presets_value", "HOSTNAME:\nONLYALLOW:true\nPRESETS:abc\n"),
            ("unexpected_line", "HOSTNAME:\nONLYALLOW:true\nPRESETS:0\nGARBAGE\n"),
        ):
            with self.subTest(bad_summary=label):
                r = run_parser(bad_summary)
                self.assertNotEqual(r.returncode, 0, f"{label} must fail loudly instead of defaulting")

    def test_hostname_readiness_probe_and_validation(self):
        # 1) Operator-configured HostName succeeds when readiness enforces Host header
        for hostname in ("sshwifty.example.com", "sshwifty.example.com:8443"):
            with self.subTest(hostname=hostname):
                fx = self._new_fixture()
                fx.file(
                    "etc/sshwifty/sshwifty.conf.json",
                    json.dumps({
                        "HostName": hostname,
                        "SharedKey": "StrongKeyForHostNameTest123",
                        "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                        "Presets": [],
                        "OnlyAllowPresetRemotes": True,
                    }) + "\n",
                )
                res = fx.run_installer(
                    port=8530,
                    extra_env={"AF_TEST_ENFORCE_HOSTNAME": "1"},
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                cmds = fx.read_commands()
                self.assertTrue(
                    any(c[0] == "curl" and f"Host: {hostname}" in c and "http://127.0.0.1:8530/" in c for c in cmds),
                    f"Expected readiness curl with Host: {hostname}, got {cmds}",
                )
                cfg = json.loads((fx.root / "etc/sshwifty/sshwifty.conf.json").read_text(encoding="utf-8"))
                self.assertEqual(cfg["HostName"], hostname)

        # 2) HostName with default port :443 emits an operator warning
        fx_443 = self._new_fixture()
        fx_443.file(
            "etc/sshwifty/sshwifty.conf.json",
            json.dumps({
                "HostName": "sshwifty.example.com:443",
                "SharedKey": "StrongKeyForHostNameTest123",
                "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                "Presets": [],
                "OnlyAllowPresetRemotes": True,
            }) + "\n",
        )
        res_443 = fx_443.run_installer(port=8530, extra_env={"AF_TEST_ENFORCE_HOSTNAME": "1"})
        self.assertEqual(res_443.returncode, 0, res_443.stdout + res_443.stderr)
        combined_443 = res_443.stderr + (fx_443.root / "var/log/aetherflow/install-sshwifty.log").read_text(encoding="utf-8")
        self.assertIn("default port (:80/:443)", combined_443)

        # 3) Readiness failure in the HostName branch emits a clear error AND rolls back cleanly
        fx_rb = self._new_fixture()
        fx_rb.file(
            "etc/sshwifty/sshwifty.conf.json",
            json.dumps({
                "HostName": "sshwifty.example.com",
                "SharedKey": "StrongKeyForHostNameTest123",
                "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}],
                "Presets": [],
                "OnlyAllowPresetRemotes": True,
            }) + "\n",
        )
        ok_rb = fx_rb.run_installer(port=8530, extra_env={"AF_TEST_ENFORCE_HOSTNAME": "1"})
        self.assertEqual(ok_rb.returncode, 0, ok_rb.stdout + ok_rb.stderr)
        orig_bin_rb = (fx_rb.root / "opt/sshwifty/sshwifty").read_bytes()
        orig_val_rb = (fx_rb.root / "opt/sshwifty/af-sshwifty-validate").read_bytes()
        orig_cfg_rb = (fx_rb.root / "etc/sshwifty/sshwifty.conf.json").read_text(encoding="utf-8")

        fx_rb.configure_release(
            tag="0.4.16-beta-release-prebuild",
            version_in_asset="0.4.16-beta-release",
            tar_bytes=make_sshwifty_tar_gz(payload=b"#!/bin/sh\necho broken-hostname-v2\n"),
        )
        fail_rb = fx_rb.run_installer(
            action="update",
            port=8545,
            extra_env={
                "AF_TEST_ENFORCE_HOSTNAME": "1",
                "AF_FIXTURE_FAILURE": "readiness",
                "AF_READINESS_ATTEMPTS": "2",
            },
        )
        self.assertNotEqual(fail_rb.returncode, 0)
        fail_msg = fail_rb.stderr + fail_rb.stdout
        self.assertIn("did not become ready", fail_msg)
        self.assertIn("Host: sshwifty.example.com", fail_msg)
        self.assertEqual((fx_rb.root / "opt/sshwifty/sshwifty").read_bytes(), orig_bin_rb)
        self.assertEqual((fx_rb.root / "opt/sshwifty/af-sshwifty-validate").read_bytes(), orig_val_rb)
        self.assertEqual((fx_rb.root / "opt/sshwifty/.af-version").read_text(encoding="utf-8").strip(), "0.4.15-beta-release-prebuild")
        self.assertEqual((fx_rb.root / "etc/sshwifty/sshwifty.conf.json").read_text(encoding="utf-8"), orig_cfg_rb)
        self.assertTrue((fx_rb.root / "active-af-sshwifty.service").exists())

        # 4) Unsafe and non-lower-case (R3-6) HostName values fail closed before mutation
        for bad_host, expected_substr in (
            ("evil.com\r\nX-Injected: 1", "HostName"),
            ("http://evil.com", "HostName"),
            ("bad host", "HostName"),
            ("example.com:99999", "HostName"),
            ("SSHWIFTY.example.com", "lower-case"),
            ("Sshwifty.Example.Com:8443", "sshwifty.example.com:8443"),
            ("[2001:DB8::1]", "lower-case"),
        ):
            with self.subTest(bad_host=bad_host):
                fx_bad = self._new_fixture()
                fx_bad.file(
                    "etc/sshwifty/sshwifty.conf.json",
                    json.dumps({"HostName": bad_host, "SharedKey": "ValidKey123456789"}),
                )
                res_bad = fx_bad.run_installer(port=8530)
                self.assertNotEqual(res_bad.returncode, 0)
                self.assertIn(expected_substr, res_bad.stderr + res_bad.stdout)
                self.assertFalse((fx_bad.root / "opt/sshwifty").exists())

    def test_preexisting_user_and_group_handling(self):
        # 1) Pre-existing system group without user -> useradd -g sshwifty succeeds (no exit 9)
        fx_grp = self._new_fixture()
        fx_grp.set_accounts({}, {"sshwifty": {"gid": 999}})
        r_grp = fx_grp.run_installer(port=8530)
        self.assertEqual(r_grp.returncode, 0, r_grp.stdout + r_grp.stderr)
        cmds_grp = fx_grp.read_commands()
        self.assertTrue(any(c[0] == "useradd" and "-g" in c and "sshwifty" in c for c in cmds_grp))
        self.assertIn("sshwifty", fx_grp.get_accounts()["passwd"])

        # 2) Pre-existing system user (nologin) without group -> groupadd + usermod succeeds
        fx_usr = self._new_fixture()
        fx_usr.set_accounts(
            {"sshwifty": {"uid": 998, "gid": 65534, "home": "/var/lib/sshwifty", "shell": str(fx_usr.root / "usr/sbin/nologin")}},
            {},
        )
        r_usr = fx_usr.run_installer(port=8530)
        self.assertEqual(r_usr.returncode, 0, r_usr.stdout + r_usr.stderr)
        cmds_usr = fx_usr.read_commands()
        self.assertTrue(any(c[0] == "groupadd" and "sshwifty" in c for c in cmds_usr))
        self.assertTrue(any(c[0] == "usermod" and "-g" in c and "sshwifty" in c for c in cmds_usr))

        # 2b) Pre-existing system user with /sbin/nologin and system group succeeds
        fx_sbin = self._new_fixture()
        fx_sbin.set_accounts(
            {"sshwifty": {"uid": 998, "gid": 999, "home": "/var/lib/sshwifty", "shell": "/sbin/nologin"}},
            {"sshwifty": {"gid": 999}},
        )
        r_sbin = fx_sbin.run_installer(port=8530)
        self.assertEqual(r_sbin.returncode, 0, r_sbin.stdout + r_sbin.stderr)

        # 3) Pre-existing non-system account (uid 1000, login shell) fails closed before mutation
        fx_human = self._new_fixture()
        fx_human.set_accounts(
            {"sshwifty": {"uid": 1000, "gid": 1000, "home": "/home/sshwifty", "shell": "/bin/bash"}},
            {"sshwifty": {"gid": 999}},
        )
        r_human = fx_human.run_installer(port=8530)
        self.assertNotEqual(r_human.returncode, 0)
        self.assertIn("non-system", r_human.stderr + r_human.stdout)
        self.assertFalse((fx_human.root / "opt/sshwifty").exists())

        # 4) Pre-existing system UID with login shell (/bin/bash) fails closed before mutation
        fx_shell = self._new_fixture()
        fx_shell.set_accounts(
            {"sshwifty": {"uid": 999, "gid": 999, "home": "/var/lib/sshwifty", "shell": "/bin/bash"}},
            {"sshwifty": {"gid": 999}},
        )
        r_shell = fx_shell.run_installer(port=8530)
        self.assertNotEqual(r_shell.returncode, 0)
        self.assertIn("login shell", r_shell.stderr + r_shell.stdout)
        self.assertFalse((fx_shell.root / "opt/sshwifty").exists())

        # 5) Pre-existing non-system group (gid 1000) fails closed before mutation
        fx_badgrp = self._new_fixture()
        fx_badgrp.set_accounts({}, {"sshwifty": {"gid": 1000}})
        r_badgrp = fx_badgrp.run_installer(port=8530)
        self.assertNotEqual(r_badgrp.returncode, 0)
        self.assertIn("non-system group", r_badgrp.stderr + r_badgrp.stdout)
        self.assertFalse((fx_badgrp.root / "opt/sshwifty").exists())

    def test_target_version_draft_mismatch_and_curl_error_surfacing(self):
        # 1) Full tag and short forms succeed
        for target in ("0.4.15-beta-release-prebuild", "0.4.15-beta-release", "0.4.15"):
            with self.subTest(target=target):
                fx = self._new_fixture()
                res = fx.run_installer(port=8530, extra_env={"AF_TARGET_VERSION": target})
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(
                    (fx.root / "opt/sshwifty/.af-version").read_text(encoding="utf-8").strip(),
                    "0.4.15-beta-release-prebuild",
                )

        # 2) Invalid floating target rejected before mutation
        fx_bad = self._new_fixture()
        bad = fx_bad.run_installer(port=8530, extra_env={"AF_TARGET_VERSION": "latest"})
        self.assertNotEqual(bad.returncode, 0)
        self.assertFalse(fx_bad.lock.exists())

        # 3) Draft release rejected before mutation
        fx_draft = self._new_fixture()
        fx_draft.configure_release(draft=True)
        r_draft = fx_draft.run_installer(port=8530, extra_env={"AF_TARGET_VERSION": "0.4.15-beta-release-prebuild"})
        self.assertNotEqual(r_draft.returncode, 0)
        self.assertIn("draft", (r_draft.stderr + r_draft.stdout).lower())
        self.assertFalse((fx_draft.root / "opt/sshwifty").exists())
        self.assertEqual(fx_draft.scratch_leftovers(), [])

        # 4) Resolved tag mismatch against AF_TARGET_VERSION rejected before mutation
        fx_mismatch = self._new_fixture()
        fx_mismatch.configure_release(
            tag="0.4.15-beta-release-prebuild",
            tag_name_override="0.4.99-beta-release-prebuild",
        )
        r_mis = fx_mismatch.run_installer(port=8530, extra_env={"AF_TARGET_VERSION": "0.4.15-beta-release-prebuild"})
        self.assertNotEqual(r_mis.returncode, 0)
        self.assertIn("does not match", r_mis.stderr + r_mis.stdout)
        self.assertFalse((fx_mismatch.root / "opt/sshwifty").exists())
        self.assertEqual(fx_mismatch.scratch_leftovers(), [])

        # 5) Curl errors on tag lookup are surfaced WITHOUT leaking AF_GITHUB_TOKEN
        fx_err = self._new_fixture()
        secret_tok = "ghp_SuperSecretTokenValue99999"
        fx_err.configure_release(
            api_errors={"*": f"curl: (22) The requested URL returned error: 403 rate limit (Authorization: Bearer {secret_tok})"},
        )
        r_err = fx_err.run_installer(
            port=8530,
            extra_env={"AF_TARGET_VERSION": "0.4.15", "AF_GITHUB_TOKEN": secret_tok},
        )
        self.assertNotEqual(r_err.returncode, 0)
        combined = r_err.stderr + r_err.stdout
        self.assertIn("403", combined)
        self.assertNotIn(secret_tok, combined)
        self.assertFalse((fx_err.root / "opt/sshwifty").exists())
        self.assertEqual(fx_err.scratch_leftovers(), [])

    def test_empty_invalid_empty_key_symlink_and_hardlink_configs_rejected_before_mutation(self):
        cases = [
            ("empty", ""),
            ("invalid_json", "{not-valid-json"),
            ("non_object_json", "[]"),
            ("empty_shared_key", json.dumps({"SharedKey": "", "Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}]})),
            ("missing_shared_key", json.dumps({"Servers": [{"ListenInterface": "127.0.0.1", "ListenPort": 8530}]})),
        ]
        for label, content in cases:
            with self.subTest(case=label):
                fx = self._new_fixture()
                fx.file("etc/sshwifty/sshwifty.conf.json", content)
                res = fx.run_installer(port=8530)
                self.assertNotEqual(res.returncode, 0, f"{label} should fail closed")
                self.assertFalse((fx.root / "opt/sshwifty").exists(), f"{label} must fail before mutating /opt/sshwifty")
                self.assertFalse(fx.lock.exists())

        # Symlinked managed directories rejected before mutation
        for rel_dir in ("etc/sshwifty", "opt/sshwifty", "var/lib/sshwifty"):
            with self.subTest(symlink_dir=rel_dir):
                fx_d = self._new_fixture()
                target = fx_d.root / "tmp-target-dir"
                target.mkdir(parents=True, exist_ok=True)
                p = fx_d.root / rel_dir
                p.parent.mkdir(parents=True, exist_ok=True)
                p.symlink_to(target)
                r_d = fx_d.run_installer(port=8530)
                self.assertNotEqual(r_d.returncode, 0)
                self.assertFalse(fx_d.lock.exists())

        # Symlinked config file rejected
        fx_sym = self._new_fixture()
        victim = fx_sym.file("etc/victim.json", '{"SharedKey":"do-not-touch"}\n')
        (fx_sym.root / "etc/sshwifty").mkdir(parents=True, exist_ok=True)
        (fx_sym.root / "etc/sshwifty/sshwifty.conf.json").symlink_to(victim)
        res_sym = fx_sym.run_installer(port=8530)
        self.assertNotEqual(res_sym.returncode, 0)
        self.assertEqual(victim.read_text(encoding="utf-8"), '{"SharedKey":"do-not-touch"}\n')
        self.assertFalse(fx_sym.lock.exists())

        # Hardlinked config file rejected
        fx_hl = self._new_fixture()
        other = fx_hl.file("etc/other.json", json.dumps({"SharedKey": "hardlinked-secret", "Servers": []}))
        (fx_hl.root / "etc/sshwifty").mkdir(parents=True, exist_ok=True)
        os.link(other, fx_hl.root / "etc/sshwifty/sshwifty.conf.json")
        res_hl = fx_hl.run_installer(port=8530)
        self.assertNotEqual(res_hl.returncode, 0)
        self.assertFalse((fx_hl.root / "opt/sshwifty").exists())
        self.assertFalse(fx_hl.lock.exists())

        # Symlinked and hardlinked shared_key.txt receipt rejected before mutation
        fx_rsym = self._new_fixture()
        rvictim = fx_rsym.file("etc/rvictim.txt", "do-not-touch\n")
        (fx_rsym.root / "etc/sshwifty").mkdir(parents=True, exist_ok=True)
        (fx_rsym.root / "etc/sshwifty/shared_key.txt").symlink_to(rvictim)
        r_rsym = fx_rsym.run_installer(port=8530)
        self.assertNotEqual(r_rsym.returncode, 0)
        self.assertEqual(rvictim.read_text(encoding="utf-8"), "do-not-touch\n")
        self.assertFalse((fx_rsym.root / "opt/sshwifty").exists())

        fx_rhl = self._new_fixture()
        rother = fx_rhl.file("etc/rother.txt", "SharedKey=hardlinked\n")
        (fx_rhl.root / "etc/sshwifty").mkdir(parents=True, exist_ok=True)
        os.link(rother, fx_rhl.root / "etc/sshwifty/shared_key.txt")
        r_rhl = fx_rhl.run_installer(port=8530)
        self.assertNotEqual(r_rhl.returncode, 0)
        self.assertFalse((fx_rhl.root / "opt/sshwifty").exists())

        # Symlinked, hardlinked, and group-writable policy.env rejected before mutation
        fx_psym = self._new_fixture()
        pvictim = fx_psym.file("etc/pvictim.env", "AF_SSHWIFTY_ALLOW_PRESETS=1\n")
        (fx_psym.root / "etc/sshwifty").mkdir(parents=True, exist_ok=True)
        (fx_psym.root / "etc/sshwifty/policy.env").symlink_to(pvictim)
        r_psym = fx_psym.run_installer(port=8530)
        self.assertNotEqual(r_psym.returncode, 0)
        self.assertFalse((fx_psym.root / "opt/sshwifty").exists())

        fx_phl = self._new_fixture()
        pother = fx_phl.file("etc/pother.env", "AF_SSHWIFTY_ALLOW_PRESETS=1\n")
        (fx_phl.root / "etc/sshwifty").mkdir(parents=True, exist_ok=True)
        os.link(pother, fx_phl.root / "etc/sshwifty/policy.env")
        r_phl = fx_phl.run_installer(port=8530)
        self.assertNotEqual(r_phl.returncode, 0)
        self.assertFalse((fx_phl.root / "opt/sshwifty").exists())

        fx_pgw = self._new_fixture()
        pgw = fx_pgw.file("etc/sshwifty/policy.env", "AF_SSHWIFTY_ALLOW_PRESETS=1\n")
        pgw.chmod(0o660)
        r_pgw = fx_pgw.run_installer(port=8530)
        self.assertNotEqual(r_pgw.returncode, 0)
        self.assertFalse((fx_pgw.root / "opt/sshwifty").exists())

    def test_integrity_sum512_mandatory_archive_pinning_and_scratch_cleanup(self):
        # 1) Explicit archive SHA-256 pinning (AF_SSHWIFTY_SHA256 & AF_DOWNLOAD_SHA256) works with mandatory SUM.sha512
        for pin_var in ("AF_SSHWIFTY_SHA256", "AF_DOWNLOAD_SHA256"):
            with self.subTest(pin_var=pin_var):
                fx_pin = self._new_fixture()
                meta = fx_pin.configure_release()
                r_pin = fx_pin.run_installer(port=8530, extra_env={pin_var: meta["sha256"]})
                self.assertEqual(r_pin.returncode, 0, r_pin.stdout + r_pin.stderr)
                self.assertTrue(fx_pin.lock.is_file())
                self.assertEqual(fx_pin.scratch_leftovers(), [])

        # 2) Explicit archive pin mismatch fails closed before mutation and cleans scratch
        fx_badpin = self._new_fixture()
        r_badpin = fx_badpin.run_installer(port=8530, extra_env={"AF_SSHWIFTY_SHA256": "0" * 64})
        self.assertNotEqual(r_badpin.returncode, 0)
        self.assertFalse((fx_badpin.root / "opt/sshwifty").exists())
        self.assertEqual(fx_badpin.scratch_leftovers(), [])

        # 3) GitHub SHA-256 digest mismatch
        fx1 = self._new_fixture()
        fx1.configure_release(corrupt_sha256=True)
        r1 = fx1.run_installer(port=8530)
        self.assertNotEqual(r1.returncode, 0)
        self.assertFalse((fx1.root / "opt/sshwifty").exists())
        self.assertFalse((fx1.root / "etc/sshwifty").exists())
        self.assertFalse(fx1.lock.exists())
        self.assertEqual(fx1.scratch_leftovers(), [])

        # 4) Missing GitHub SHA-256 digest fails closed
        fx2 = self._new_fixture()
        fx2.configure_release(omit_sha256=True)
        r2 = fx2.run_installer(port=8530)
        self.assertNotEqual(r2.returncode, 0)
        self.assertFalse((fx2.root / "opt/sshwifty").exists())
        self.assertEqual(fx2.scratch_leftovers(), [])

        # 5) Missing SUM.sha512 manifest fails closed (mandatory!)
        fx_nosum = self._new_fixture()
        fx_nosum.configure_release(include_sum512=False)
        r_nosum = fx_nosum.run_installer(port=8530)
        self.assertNotEqual(r_nosum.returncode, 0)
        self.assertIn("SUM.sha512", r_nosum.stderr + r_nosum.stdout)
        self.assertFalse((fx_nosum.root / "opt/sshwifty").exists())
        self.assertEqual(fx_nosum.scratch_leftovers(), [])

        # 6) SUM.sha512 edge cases: mismatch, missing entry, malformed digest, conflicting duplicates
        asset_name = "sshwifty_0.4.15-beta-release_linux_amd64.tar.gz"
        sum_cases = [
            ("corrupt_sum512", {"corrupt_sum512": True}),
            ("missing_entry", {"sum512_text_override": "a" * 128 + "  ./other_archive.tar.gz\n"}),
            ("malformed_digest", {"sum512_text_override": f"not-a-sha512  ./{asset_name}\n"}),
            ("conflicting_duplicates", {"sum512_text_override": f"{'a' * 128}  ./{asset_name}\n{'b' * 128}  ./{asset_name}\n"}),
        ]
        for label, kwargs in sum_cases:
            with self.subTest(sum_case=label):
                fx_s = self._new_fixture()
                fx_s.configure_release(**kwargs)
                r_s = fx_s.run_installer(port=8530)
                self.assertNotEqual(r_s.returncode, 0, f"{label} should fail closed")
                self.assertIn("SUM.sha512", r_s.stderr + r_s.stdout)
                self.assertFalse((fx_s.root / "opt/sshwifty").exists())
                self.assertFalse((fx_s.root / "etc/sshwifty").exists())
                self.assertEqual(fx_s.scratch_leftovers(), [])

        # 7) Download failure, missing binary in archive, and symlink tar all fail before mutation + clean scratch
        fx_dl = self._new_fixture()
        r_dl = fx_dl.run_installer(port=8530, extra_env={"AF_FIXTURE_FAILURE": "download"})
        self.assertNotEqual(r_dl.returncode, 0)
        self.assertFalse((fx_dl.root / "opt/sshwifty").exists())
        self.assertEqual(fx_dl.scratch_leftovers(), [])

        fx_nobin = self._new_fixture()
        fx_nobin.configure_release(tar_bytes=make_sshwifty_tar_gz(include_binary=False))
        r_nobin = fx_nobin.run_installer(port=8530)
        self.assertNotEqual(r_nobin.returncode, 0)
        self.assertFalse((fx_nobin.root / "opt/sshwifty").exists())
        self.assertEqual(fx_nobin.scratch_leftovers(), [])

        fx4 = self._new_fixture()
        fx4.configure_release(
            tar_bytes=make_sshwifty_tar_gz(extra_entries={"escape": ("symlink", "/etc/passwd")})
        )
        r4 = fx4.run_installer(port=8530)
        self.assertNotEqual(r4.returncode, 0)
        self.assertFalse((fx4.root / "opt/sshwifty").exists())
        self.assertFalse(fx4.lock.exists())
        self.assertEqual(fx4.scratch_leftovers(), [])

    def test_readiness_failure_rolls_back_fresh_install_and_update(self):
        # 1) Fresh install readiness failure leaves no lock, no config, no policy, no receipt, no dirs, no unit, no binary, no user
        fx_fresh = self._new_fixture()
        r_fresh = fx_fresh.run_installer(port=8530, extra_env={"AF_FIXTURE_FAILURE": "readiness"})
        self.assertNotEqual(r_fresh.returncode, 0)
        self.assertFalse(fx_fresh.lock.exists())
        self.assertFalse((fx_fresh.root / "opt/sshwifty").exists())
        self.assertFalse((fx_fresh.root / "opt/sshwifty/af-sshwifty-validate").exists())
        self.assertFalse((fx_fresh.root / "etc/sshwifty").exists())
        self.assertFalse((fx_fresh.root / "etc/sshwifty/policy.env").exists())
        self.assertFalse((fx_fresh.root / "etc/sshwifty/shared_key.txt").exists())
        self.assertFalse((fx_fresh.root / "var/lib/sshwifty").exists())
        self.assertFalse((fx_fresh.root / "run/af-sshwifty").exists())
        self.assertFalse((fx_fresh.root / "etc/systemd/system/af-sshwifty.service").exists())
        self.assertEqual(fx_fresh.get_accounts(), {"passwd": {}, "group": {}})
        self.assertEqual(fx_fresh.scratch_leftovers(), [])

        # 1b) Fresh install rollback when system group 'sshwifty' pre-existed (N3):
        # Debian userdel (USERGROUPS_ENAB yes) deletes an empty same-named primary group;
        # rollback must preserve/restore the pre-existing group with its exact original GID.
        fx_pregrp = self._new_fixture()
        fx_pregrp.set_accounts({}, {"sshwifty": {"gid": 942}})
        r_pregrp = fx_pregrp.run_installer(port=8530, extra_env={"AF_FIXTURE_FAILURE": "readiness"})
        self.assertNotEqual(r_pregrp.returncode, 0)
        self.assertFalse(fx_pregrp.lock.exists())
        self.assertFalse((fx_pregrp.root / "opt/sshwifty").exists())
        self.assertEqual(fx_pregrp.get_accounts(), {"passwd": {}, "group": {"sshwifty": {"gid": 942}}})
        cmds_pregrp = fx_pregrp.read_commands()
        self.assertTrue(any(c[0] == "userdel" and "sshwifty" in c for c in cmds_pregrp))
        self.assertTrue(any(c[0] == "groupadd" and "-g" in c and "942" in c and "sshwifty" in c for c in cmds_pregrp))

        # 2) Update readiness failure restores previous binary, validator, version, config, policy, receipt, and keeps user + active service
        fx = self._new_fixture()
        first = fx.run_installer(port=8530)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        orig_bin = (fx.root / "opt/sshwifty/sshwifty").read_bytes()
        orig_val = (fx.root / "opt/sshwifty/af-sshwifty-validate").read_bytes()
        orig_cfg = (fx.root / "etc/sshwifty/sshwifty.conf.json").read_text(encoding="utf-8")
        orig_policy = (fx.root / "etc/sshwifty/policy.env").read_text(encoding="utf-8")
        orig_receipt = (fx.root / "etc/sshwifty/shared_key.txt").read_text(encoding="utf-8")

        fx.configure_release(
            tag="0.4.16-beta-release-prebuild",
            version_in_asset="0.4.16-beta-release",
            tar_bytes=make_sshwifty_tar_gz(payload=b"#!/bin/sh\necho broken-v2\n"),
        )
        failed = fx.run_installer(action="update", port=8545, extra_env={"AF_FIXTURE_FAILURE": "readiness"})
        self.assertNotEqual(failed.returncode, 0)
        self.assertEqual((fx.root / "opt/sshwifty/sshwifty").read_bytes(), orig_bin)
        self.assertEqual((fx.root / "opt/sshwifty/af-sshwifty-validate").read_bytes(), orig_val)
        self.assertEqual((fx.root / "opt/sshwifty/.af-version").read_text(encoding="utf-8").strip(), "0.4.15-beta-release-prebuild")
        self.assertEqual((fx.root / "etc/sshwifty/sshwifty.conf.json").read_text(encoding="utf-8"), orig_cfg)
        self.assertEqual((fx.root / "etc/sshwifty/policy.env").read_text(encoding="utf-8"), orig_policy)
        self.assertEqual((fx.root / "etc/sshwifty/shared_key.txt").read_text(encoding="utf-8"), orig_receipt)
        self.assertTrue((fx.root / "active-af-sshwifty.service").exists())
        self.assertIn("sshwifty", fx.get_accounts()["passwd"])
        self.assertEqual(fx.scratch_leftovers(), [])

    def test_retained_uninstall_reinstall_and_explicit_purge(self):
        fx = self._new_fixture()
        res = fx.run_installer(port=8530)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        cfg_path = fx.root / "etc/sshwifty/sshwifty.conf.json"
        orig_key = json.loads(cfg_path.read_text(encoding="utf-8"))["SharedKey"]
        sentinel = fx.file("var/lib/sshwifty/operator-data.sentinel", "keep-me\n")

        # Retained uninstall (DELETE_DATA=false)
        rem = fx.run_remover(delete_data=False)
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        self.assertFalse(fx.lock.exists())
        self.assertTrue((fx.root / "install/.sshwifty.retained").is_file())
        self.assertFalse((fx.root / "etc/systemd/system/af-sshwifty.service").exists())
        self.assertFalse((fx.root / "opt/sshwifty").exists())
        self.assertFalse((fx.root / "run/af-sshwifty").exists())
        self.assertTrue(cfg_path.is_file())
        self.assertTrue((fx.root / "etc/sshwifty/policy.env").is_file())
        self.assertTrue(sentinel.is_file())
        cmds_rem = (fx.root / "commands.jsonl").read_text(encoding="utf-8")
        self.assertNotIn('"userdel"', cmds_rem)

        # Install after retained uninstall preserves key, policy.env, and data sentinel and restores validator
        reinst = fx.run_installer(action="install", port=8535)
        self.assertEqual(reinst.returncode, 0, reinst.stdout + reinst.stderr)
        self.assertTrue(fx.lock.is_file())
        self.assertTrue((fx.root / "opt/sshwifty/af-sshwifty-validate").is_file())
        self.assertFalse((fx.root / "install/.sshwifty.retained").exists())
        reinst_cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
        self.assertEqual(reinst_cfg["SharedKey"], orig_key)
        self.assertEqual(reinst_cfg["Servers"][0]["ListenPort"], 8535)
        self.assertTrue(sentinel.is_file())

        # Explicit purge (DELETE_DATA=true) removes everything including config, policy.env, data, backups, user/group
        purge = fx.run_remover(delete_data=True)
        self.assertEqual(purge.returncode, 0, purge.stdout + purge.stderr)
        self.assertFalse(fx.lock.exists())
        self.assertFalse((fx.root / "install/.sshwifty.retained").exists())
        self.assertFalse((fx.root / "opt/sshwifty").exists())
        self.assertFalse((fx.root / "run/af-sshwifty").exists())
        self.assertFalse((fx.root / "etc/sshwifty").exists())
        self.assertFalse((fx.root / "var/lib/sshwifty").exists())
        self.assertFalse(list((fx.root / "opt").glob("sshwifty.af-backup.*")))
        cmds_purge = fx.read_commands()
        self.assertTrue(any(c[0] == "userdel" and "sshwifty" in c for c in cmds_purge))
        self.assertEqual(fx.get_accounts(), {"passwd": {}, "group": {}})

    def test_downgrade_rejected_before_download_or_stop_unless_allowed(self):
        fx = self._new_fixture()
        fx.configure_release(
            tag="0.4.16-beta-release-prebuild",
            version_in_asset="0.4.16-beta-release",
            tar_bytes=make_sshwifty_tar_gz(payload=b"#!/bin/sh\necho v16\n"),
            set_latest=True,
        )
        fx.configure_release(
            tag="0.4.15-beta-release-prebuild",
            version_in_asset="0.4.15-beta-release",
            tar_bytes=make_sshwifty_tar_gz(payload=b"#!/bin/sh\necho v15\n"),
            set_latest=False,
        )
        res = fx.run_installer(port=8530)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((fx.root / "opt/sshwifty/.af-version").read_text(encoding="utf-8").strip(), "0.4.16-beta-release-prebuild")

        # Clear commands.jsonl so we can assert the blocked downgrade neither stops the service nor downloads the tarball
        (fx.root / "commands.jsonl").write_text("", encoding="utf-8")
        blocked = fx.run_installer(action="update", port=8530, extra_env={"AF_TARGET_VERSION": "0.4.15-beta-release-prebuild"})
        self.assertNotEqual(blocked.returncode, 0)
        self.assertEqual((fx.root / "opt/sshwifty/.af-version").read_text(encoding="utf-8").strip(), "0.4.16-beta-release-prebuild")
        blocked_cmds = fx.read_commands()
        self.assertFalse(
            any(c[0] == "systemctl" and "stop" in c for c in blocked_cmds),
            f"Blocked downgrade must not stop running service; saw {blocked_cmds}",
        )
        self.assertFalse(
            any(c[0] == "curl" and any("/releases/download/" in arg for arg in c) for c in blocked_cmds),
            f"Blocked downgrade must not download release archive; saw {blocked_cmds}",
        )
        self.assertEqual(fx.scratch_leftovers(), [])

        # Downgrade allowed when AF_ALLOW_DOWNGRADE=1
        allowed = fx.run_installer(
            action="update",
            port=8530,
            extra_env={"AF_TARGET_VERSION": "0.4.15-beta-release-prebuild", "AF_ALLOW_DOWNGRADE": "1"},
        )
        self.assertEqual(allowed.returncode, 0, allowed.stdout + allowed.stderr)
        self.assertEqual((fx.root / "opt/sshwifty/.af-version").read_text(encoding="utf-8").strip(), "0.4.15-beta-release-prebuild")

    def test_arm64_with_sum512_and_unsupported_architecture(self):
        fx = self._new_fixture()
        fx.configure_release(arch="arm64", include_sum512=True)
        res = fx.run_installer(port=8530, extra_env={"AF_TEST_ARCH": "arm64"})
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((fx.root / "opt/sshwifty/sshwifty").is_file())
        self.assertEqual(fx.scratch_leftovers(), [])

        fx_bad = self._new_fixture()
        bad = fx_bad.run_installer(port=8530, extra_env={"AF_TEST_ARCH": "s390x"})
        self.assertNotEqual(bad.returncode, 0)
        self.assertFalse(fx_bad.lock.exists())

class SshwiftyCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "sshwifty")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
