"""Isolated lifecycle, security, OCI verification, and Jellyfin-coexistence tests for Silo Server."""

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


PGDG_KEY_BYTES = b"-----BEGIN PGP PUBLIC KEY BLOCK-----\nfixture-pgdg-key\n-----END PGP PUBLIC KEY BLOCK-----\n"
PGDG_KEY_SHA256 = hashlib.sha256(PGDG_KEY_BYTES).hexdigest()
REV_V1 = "a" * 40
REV_V2 = "b" * 40


def make_layer_tar_gz(entries: dict[str, bytes | tuple[str, str]]) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        for name, val in entries.items():
            if isinstance(val, tuple):
                kind, target = val
                ti = tarfile.TarInfo(name)
                ti.type = tarfile.SYMTYPE if kind == "symlink" else tarfile.LNKTYPE
                ti.linkname = target
                tf.addfile(ti)
            else:
                ti = tarfile.TarInfo(name)
                ti.size = len(val)
                ti.mode = 0o755
                tf.addfile(ti, io.BytesIO(val))
    return buf.getvalue()


class SiloFixture(InstallerFixture):
    """InstallerFixture extended with Silo-specific PG/pgvector, PGDG, dpkg-query, ss, and OCI controls."""

    def __init__(self):
        super().__init__("silo")
        self._install_silo_host_shims()

    def run_installer(self, port=8090, failure=None, extra_env=None):
        env = dict(extra_env or {})
        env.setdefault("AF_SILO_READY_TIMEOUT", "4")
        if failure:
            env["AF_FIXTURE_FAILURE"] = failure
        return self.run(action="install", port=port, **env)

    def run_remover(self, delete_data=False, extra_env=None):
        env = dict(extra_env or {})
        env["DELETE_DATA"] = "true" if delete_data else "false"
        return self.run(action="remove", **env)

    def _install_silo_host_shims(self):
        ss_path = self.commands / "ss"
        ss_path.write_text(
            "#!/usr/bin/env python3\n"
            "import os\n"
            "busy = [p.strip() for p in os.environ.get('AF_TEST_BUSY_PORTS', '').split(',') if p.strip()]\n"
            "for p in busy:\n"
            "    print(f'LISTEN 0 128 0.0.0.0:{p} 0.0.0.0:*')\n",
            encoding="utf-8",
        )
        ss_path.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(ss_path, d / "ss")
            (d / "ss").chmod(0o755)

        # dpkg shim supporting AF_TEST_ARCH override.
        real_dpkg_dir = self.root / "real-dpkg"
        real_dpkg_dir.mkdir(exist_ok=True)
        shutil.copyfile(self.root / "host-command", real_dpkg_dir / "dpkg")
        (real_dpkg_dir / "dpkg").chmod(0o755)
        dpkg_path = self.commands / "dpkg"
        dpkg_path.write_text(
            "#!/usr/bin/env python3\n"
            "import os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "if '--print-architecture' in args:\n"
            "    print(os.environ.get('AF_TEST_ARCH', 'amd64'))\n"
            "    sys.exit(0)\n"
            "os.execv(str(root / 'real-dpkg/dpkg'), ['dpkg', *args])\n",
            encoding="utf-8",
        )
        dpkg_path.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(dpkg_path, d / "dpkg")
            (d / "dpkg").chmod(0o755)

        # systemctl shim supporting NRestarts increment simulation while delegating all other calls.
        real_systemctl_dir = self.root / "real-systemctl"
        real_systemctl_dir.mkdir(exist_ok=True)
        shutil.copyfile(self.root / "host-command", real_systemctl_dir / "systemctl")
        (real_systemctl_dir / "systemctl").chmod(0o755)
        systemctl_path = self.commands / "systemctl"
        systemctl_path.write_text(
            "#!/usr/bin/env python3\n"
            "import os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "inc = os.environ.get('AF_TEST_NRESTARTS_AFTER_FIRST', '')\n"
            "if inc and args[:1] == ['show'] and 'NRestarts' in args and '--value' in args:\n"
            "    cnt_file = root / 'nrestarts-calls'\n"
            "    n = int(cnt_file.read_text().strip()) if cnt_file.exists() else 0\n"
            "    cnt_file.write_text(str(n + 1))\n"
            "    print('0' if n == 0 else inc)\n"
            "    sys.exit(0)\n"
            "os.execv(str(root / 'real-systemctl/systemctl'), ['systemctl', *args])\n",
            encoding="utf-8",
        )
        systemctl_path.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(systemctl_path, d / "systemctl")
            (d / "systemctl").chmod(0o755)

        # date shim supporting deterministic readiness deadline testing.
        real_date = shutil.which("date") or "/bin/date"
        date_path = self.commands / "date"
        date_path.write_text(
            "#!/usr/bin/env python3\n"
            "import os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "seq = [s.strip() for s in os.environ.get('AF_TEST_DATE_TIMESTAMPS', '').split(',') if s.strip()]\n"
            "if seq and args == ['+%s']:\n"
            "    idx_file = root / 'date-idx'\n"
            "    idx = int(idx_file.read_text().strip()) if idx_file.exists() else 0\n"
            "    idx_file.write_text(str(idx + 1))\n"
            "    print(seq[min(idx, len(seq) - 1)])\n"
            "    sys.exit(0)\n"
            f"os.execv({real_date!r}, ['date', *args])\n",
            encoding="utf-8",
        )
        date_path.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(date_path, d / "date")
            (d / "date").chmod(0o755)

        # ldd shim supporting unresolved runtime symbol simulation.
        ldd_path = self.commands / "ldd"
        ldd_path.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['ldd', *sys.argv[1:]]) + '\\n')\n"
            "out = os.environ.get('AF_TEST_LDD_OUTPUT', '')\n"
            "if out:\n"
            "    sys.stdout.write(out)\n"
            "else:\n"
            "    print('\\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f0000000000)')\n"
            "sys.exit(int(os.environ.get('AF_TEST_LDD_EXIT', '0')))\n",
            encoding="utf-8",
        )
        ldd_path.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(ldd_path, d / "ldd")
            (d / "ldd").chmod(0o755)

        # dpkg-query shim supporting libvips version simulation, APT failure simulation, and postgresql installed status.
        dpkg_q = self.commands / "dpkg-query"
        dpkg_q.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "pkg = args[-1] if args else ''\n"
            "fail_pkgs = {p.strip() for p in os.environ.get('AF_TEST_APT_FAIL_PKGS', '').split(',') if p.strip()}\n"
            "inst_file = root / 'apt-installed.json'\n"
            "installed = set(json.loads(inst_file.read_text())) if inst_file.exists() else set()\n"
            "if pkg in ('libvips42t64', 'libvips42'):\n"
            "    if pkg in fail_pkgs:\n"
            "        sys.exit(1)\n"
            "    ver = os.environ.get('AF_TEST_LIBVIPS_VER', '8.16.1-1')\n"
            "    if ver:\n"
            "        print(ver)\n"
            "        sys.exit(0)\n"
            "    sys.exit(1)\n"
            "if pkg == 'postgresql':\n"
            "    if (root / 'pg-installed').exists() or os.environ.get('AF_TEST_PG_ALREADY_INSTALLED') == '1':\n"
            "        print('install ok installed')\n"
            "        sys.exit(0)\n"
            "    sys.exit(1)\n"
            "if pkg == 'postgresql-[0-9]*':\n"
            "    ver_pkg = os.environ.get('AF_TEST_PG_VERSIONED_PKG', '')\n"
            "    if ver_pkg:\n"
            "        print(f'install ok installed\\t{ver_pkg}')\n"
            "        sys.exit(0)\n"
            "    sys.exit(1)\n"
            "if pkg == 'postgresql*' or (pkg.startswith('postgresql-') and pkg[len('postgresql-'):].isdigit()):\n"
            "    pgdg_ver = os.environ.get('AF_TEST_PG_PKG_VER', '')\n"
            "    if pgdg_ver:\n"
            "        print(pgdg_ver)\n"
            "        sys.exit(0)\n"
            "    sys.exit(1)\n"
            "if pkg == 'jellyfin-ffmpeg*':\n"
            "    jf_pkgs = [p for p in sorted(installed) if p.startswith('jellyfin-ffmpeg')]\n"
            "    if not jf_pkgs:\n"
            "        env_jf = os.environ.get('AF_TEST_INSTALLED_JELLYFIN_FFMPEG', '')\n"
            "        if env_jf:\n"
            "            jf_pkgs = [p.strip() for p in env_jf.split(',') if p.strip()]\n"
            "    if jf_pkgs:\n"
            "        for p in jf_pkgs:\n"
            "            print(f'install ok installed\\t{p}')\n"
            "        sys.exit(0)\n"
            "    sys.exit(1)\n"
            "if pkg.startswith('jellyfin-ffmpeg'):\n"
            "    if pkg in fail_pkgs:\n"
            "        sys.exit(1)\n"
            "    if any(p.startswith('jellyfin-ffmpeg') for p in installed):\n"
            "        if pkg in installed:\n"
            "            print('install ok installed')\n"
            "            sys.exit(0)\n"
            "        sys.exit(1)\n"
            "    if pkg == 'jellyfin-ffmpeg8' and not fail_pkgs:\n"
            "        print('install ok installed')\n"
            "        sys.exit(0)\n"
            "    sys.exit(1)\n"
            "print('2.1.0')\n",
            encoding="utf-8",
        )
        dpkg_q.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(dpkg_q, d / "dpkg-query")
            (d / "dpkg-query").chmod(0o755)

        apt_mark = self.commands / "apt-mark"
        apt_mark.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['apt-mark', *sys.argv[1:]]) + '\\n')\n",
            encoding="utf-8",
        )
        apt_mark.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(apt_mark, d / "apt-mark")
            (d / "apt-mark").chmod(0o755)

        # Wrap runuser so we drive PG version/pgvector queries, track DB/role existence, detect drops, and verify no secret in argv.
        runuser_wrapper = self.commands / "runuser"
        runuser_wrapper.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "stdin_data = sys.stdin.read()\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['runuser', *args]) + '\\n')\n"
            "joined = ' '.join(args)\n"
            "if 'SHOW server_version_num' in joined:\n"
            "    ver = os.environ.get('AF_TEST_PG_VERSION_NUM', '170004')\n"
            "    if ver:\n"
            "        print(ver)\n"
            "    sys.exit(0)\n"
            "if 'SHOW port' in joined:\n"
            "    print(os.environ.get('AF_TEST_PG_PORT', '5432'))\n"
            "    sys.exit(0)\n"
            "if 'pg_available_extensions' in joined:\n"
            "    state_file = root / 'pgvector-version.txt'\n"
            "    if state_file.exists():\n"
            "        print(state_file.read_text().strip())\n"
            "    else:\n"
            "        print(os.environ.get('AF_TEST_PGVECTOR_INITIAL', '0.8.0'))\n"
            "    sys.exit(0)\n"
            "if 'FROM pg_database' in joined and \"datname = 'af_silo'\" in joined:\n"
            "    if (root / 'silo-db-exists').exists():\n"
            "        print('1')\n"
            "    sys.exit(0)\n"
            "if 'FROM pg_roles' in joined and \"rolname = 'af_silo'\" in joined:\n"
            "    if (root / 'silo-role-exists').exists():\n"
            "        print('1')\n"
            "    sys.exit(0)\n"
            "if 'CREATE ROLE af_silo' in stdin_data:\n"
            "    (root / 'silo-role-exists').write_text('1\\n')\n"
            "if 'CREATE DATABASE af_silo' in stdin_data:\n"
            "    (root / 'silo-db-exists').write_text('1\\n')\n"
            "if 'DROP DATABASE IF EXISTS af_silo WITH (FORCE)' in stdin_data:\n"
            "    if os.environ.get('AF_TEST_PG_DOWN') == '1':\n"
            "        sys.exit(2)\n"
            "    (root / 'silo-db-exists').unlink(missing_ok=True)\n"
            "    (root / 'silo-db-dropped').write_text('force-yes\\n')\n"
            "if 'DROP ROLE IF EXISTS af_silo' in stdin_data:\n"
            "    if os.environ.get('AF_TEST_PG_DOWN') == '1':\n"
            "        sys.exit(2)\n"
            "    (root / 'silo-role-exists').unlink(missing_ok=True)\n"
            "    (root / 'silo-role-dropped').write_text('1\\n')\n"
            "sys.exit(0)\n",
            encoding="utf-8",
        )
        runuser_wrapper.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(runuser_wrapper, d / "runuser")
            (d / "runuser").chmod(0o755)

        apt_wrapper = self.commands / "apt-get"
        apt_wrapper.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['apt-get', *args]) + '\\n')\n"
            "fail_pkgs = {p.strip() for p in os.environ.get('AF_TEST_APT_FAIL_PKGS', '').split(',') if p.strip()}\n"
            "if 'install' in args:\n"
            "    pkgs = [a for a in args if not a.startswith('-') and a != 'install']\n"
            "    if any(p in fail_pkgs for p in pkgs):\n"
            "        sys.exit(100)\n"
            "    inst_file = root / 'apt-installed.json'\n"
            "    installed = set(json.loads(inst_file.read_text())) if inst_file.exists() else set()\n"
            "    installed.update(pkgs)\n"
            "    inst_file.write_text(json.dumps(sorted(installed)))\n"
            "if 'postgresql' in args:\n"
            "    (root / 'pg-installed').write_text('1\\n')\n"
            "if any(a.endswith('-pgvector') for a in args):\n"
            "    pgdg_present = (root / 'etc/apt/sources.list.d/pgdg.sources').exists()\n"
            "    if pgdg_present:\n"
            "        ver = os.environ.get('AF_TEST_PGVECTOR_PGDG', '0.8.0')\n"
            "    else:\n"
            "        ver = os.environ.get('AF_TEST_PGVECTOR_DISTRO', '')\n"
            "    if ver:\n"
            "        (root / 'pgvector-version.txt').write_text(ver + '\\n')\n"
            "sys.exit(0)\n",
            encoding="utf-8",
        )
        apt_wrapper.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(apt_wrapper, d / "apt-get")
            (d / "apt-get").chmod(0o755)

        real_curl_dir = self.root / "real-curl"
        real_curl_dir.mkdir(exist_ok=True)
        real_curl_bin = real_curl_dir / "curl"
        shutil.copyfile(self.root / "host-command", real_curl_bin)
        real_curl_bin.chmod(0o755)
        curl_wrapper = self.commands / "curl"
        curl_wrapper.write_text(
            "#!/usr/bin/env python3\n"
            "import hashlib, json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "url = next((a for a in args if a.startswith(('http://', 'https://'))), '')\n"
            "target = ''\n"
            "for i, a in enumerate(args):\n"
            "    if a in ('-o', '--output') and i + 1 < len(args):\n"
            "        target = args[i + 1]\n"
            "if url.startswith('http://127.0.0.1:') and os.environ.get('AF_TEST_HEALTH_FAIL') == '1':\n"
            "    sys.exit(22)\n"
            "if url == 'https://apt.postgresql.org/pub/repos/apt/ACCC4CF8.asc' and target:\n"
            "    with (root / 'commands.jsonl').open('a') as f:\n"
            "        f.write(json.dumps(['curl', *args]) + '\\n')\n"
            "    key_file = root / 'pgdg-key.asc'\n"
            "    payload = key_file.read_bytes() if key_file.exists() else b'corrupt'\n"
            "    pathlib.Path(target).write_bytes(payload)\n"
            "    sys.exit(0)\n"
            "if url.startswith('https://ghcr.io/v2/silo-server/silo-server/') and (root / 'custom-oci.json').exists():\n"
            "    with (root / 'commands.jsonl').open('a') as f:\n"
            "        f.write(json.dumps(['curl', *args]) + '\\n')\n"
            "    spec = json.loads((root / 'custom-oci.json').read_text())\n"
            "    res = url.removeprefix('https://ghcr.io/v2/silo-server/silo-server/')\n"
            "    if res in spec.get('manifests', {}):\n"
            "        body = spec['manifests'][res].encode()\n"
            "        if target:\n"
            "            pathlib.Path(target).write_bytes(body)\n"
            "        else:\n"
            "            sys.stdout.buffer.write(body)\n"
            "        sys.exit(0)\n"
            "    if res in spec.get('blobs', {}):\n"
            "        blob_path = root / spec['blobs'][res]\n"
            "        if target:\n"
            "            pathlib.Path(target).write_bytes(blob_path.read_bytes())\n"
            "        else:\n"
            "            sys.stdout.buffer.write(blob_path.read_bytes())\n"
            "        sys.exit(0)\n"
            "    sys.exit(22)\n"
            "os.execv(str(root / 'real-curl/curl'), ['curl', *args])\n",
            encoding="utf-8",
        )
        curl_wrapper.chmod(0o755)
        for d in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(curl_wrapper, d / "curl")
            (d / "curl").chmod(0o755)

    def configure_custom_oci(
        self,
        *,
        tag: str,
        revision: str,
        image_version: str,
        silo_layer_bytes: bytes,
        extra_layer_bytes: bytes | None = None,
        extra_layers: list[tuple[str, bytes]] | None = None,
        silo_created_by: str = "COPY /silo /usr/local/bin/silo # buildkit",
        omit_history: bool = False,
        corrupt_layer_digest: bool = False,
        single_platform: bool = False,
        config_os: str | None = "linux",
        config_arch: str | None = "amd64",
        platforms: list[dict] | None = None,
    ):
        blobs = {}
        manifests = {}

        def _build_platform(spec: dict, suffix: str) -> tuple[str, str]:
            p_layers = []
            p_history = []
            for idx_i, (cb, layer_bytes) in enumerate(spec.get("layers", [])):
                ld = "sha256:" + hashlib.sha256(layer_bytes).hexdigest()
                fname = f"layer-{suffix}-{idx_i}.tar.gz"
                (self.root / fname).write_bytes(layer_bytes)
                blobs[f"blobs/{ld}"] = fname
                p_layers.append({"digest": ld})
                p_history.append({"created_by": cb})
            if spec.get("silo_layer_bytes") is not None:
                sb = spec["silo_layer_bytes"]
                sd = (
                    "sha256:" + "0" * 64
                    if spec.get("corrupt_layer_digest")
                    else "sha256:" + hashlib.sha256(sb).hexdigest()
                )
                fname = f"silo-layer-{suffix}.tar.gz"
                (self.root / fname).write_bytes(sb)
                blobs[f"blobs/{sd}"] = fname
                p_layers.append({"digest": sd})
                p_history.append({"created_by": spec.get("silo_created_by", silo_created_by)})
            cfg_obj = {
                "config": {
                    "Labels": {
                        "org.opencontainers.image.revision": spec.get("revision", revision),
                        "org.opencontainers.image.version": spec.get("image_version", image_version),
                    }
                },
            }
            if spec.get("config_os", "linux") is not None:
                cfg_obj["os"] = spec.get("config_os", "linux")
            if spec.get("config_arch", "amd64") is not None:
                cfg_obj["architecture"] = spec.get("config_arch", "amd64")
            if not spec.get("omit_history", False):
                cfg_obj["history"] = p_history
            cfg = json.dumps(cfg_obj).encode()
            cfg_d = "sha256:" + hashlib.sha256(cfg).hexdigest()
            cfg_name = f"oci-cfg-{suffix}.json"
            (self.root / cfg_name).write_bytes(cfg)
            blobs[f"blobs/{cfg_d}"] = cfg_name
            plat_man = json.dumps({"config": {"digest": cfg_d}, "layers": p_layers}).encode()
            plat_d = "sha256:" + hashlib.sha256(plat_man).hexdigest()
            return plat_d, plat_man.decode()

        if platforms is not None:
            idx_entries = []
            for p_idx, p_spec in enumerate(platforms):
                plat_d, plat_man_str = _build_platform(p_spec, f"p{p_idx}")
                manifests[f"manifests/{plat_d}"] = plat_man_str
                idx_entries.append({
                    "digest": plat_d,
                    "platform": {"os": "linux", "architecture": p_spec.get("manifest_arch", p_spec.get("config_arch", "amd64"))},
                })
            manifests[f"manifests/{tag}"] = json.dumps({"manifests": idx_entries})
        else:
            layer_list = list(extra_layers or [])
            if extra_layer_bytes is not None:
                layer_list.insert(0, ("RUN apt-get install -y postgresql-18", extra_layer_bytes))
            plat_d, plat_man_str = _build_platform(
                {
                    "layers": layer_list,
                    "silo_layer_bytes": silo_layer_bytes,
                    "silo_created_by": silo_created_by,
                    "omit_history": omit_history,
                    "corrupt_layer_digest": corrupt_layer_digest,
                    "config_os": config_os,
                    "config_arch": config_arch,
                },
                "single",
            )
            if single_platform:
                manifests[f"manifests/{tag}"] = plat_man_str
            else:
                idx = json.dumps({
                    "manifests": [
                        {"digest": plat_d, "platform": {"os": "linux", "architecture": config_arch or "amd64"}}
                    ]
                })
                manifests[f"manifests/{tag}"] = idx
                manifests[f"manifests/{plat_d}"] = plat_man_str

        spec = {"manifests": manifests, "blobs": blobs}
        (self.root / "custom-oci.json").write_text(json.dumps(spec), encoding="utf-8")


class SiloInstallerTests(unittest.TestCase):
    def _new_fixture(self) -> SiloFixture:
        fx = SiloFixture()
        self.addCleanup(fx.close)
        return fx

    def test_fresh_install_single_layer_non_conflicting_ports_and_persistent_paths(self):
        fx = self._new_fixture()
        silo_layer = make_layer_tar_gz({"usr/local/bin/silo": b"#!/bin/sh\necho silo-v1\n"})
        extra_layer = make_layer_tar_gz({"usr/share/doc/unrelated.txt": b"huge-layer"})
        fx.configure_custom_oci(
            tag="latest",
            revision=REV_V1,
            image_version="build-3330",
            silo_layer_bytes=silo_layer,
            extra_layer_bytes=extra_layer,
        )

        res = fx.run_installer(port=8090)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        cmds = (fx.root / "commands.jsonl").read_text(encoding="utf-8")
        extra_d = "sha256:" + hashlib.sha256(extra_layer).hexdigest()
        self.assertNotIn(extra_d, cmds, "should skip unrelated OCI layers when history identifies /usr/local/bin/silo")
        # M2: password must never appear in psql argv.
        self.assertNotIn("db_pass=", cmds, "DB password must not be passed in psql argv")

        env_path = fx.root / "etc/silo/silo.env"
        env_text = env_path.read_text(encoding="utf-8")
        self.assertEqual(env_path.stat().st_mode & 0o777, 0o640)
        self.assertIn("PORT=8090\n", env_text)
        self.assertIn("JF_PORT=8091\n", env_text)
        self.assertIn("ABS_PORT=13379\n", env_text)
        self.assertIn("POSTGRES_TUNE=off\n", env_text)
        self.assertIn("SILO_TRANSCODE_DIR=", env_text)
        self.assertIn("SILO_DOWNLOAD_ARTIFACT_DIR=", env_text)
        self.assertIn("SILO_ARTWORK_PATH=", env_text)
        self.assertIn("SILO_JELLYFIN_ENABLED=true\n", env_text)
        self.assertIn("SILO_AUDIOBOOKSHELF_ENABLED=true\n", env_text)
        self.assertIn("SILO_TRUSTED_PROXIES=127.0.0.1/32,::1/128\n", env_text)
        self.assertRegex(env_text, r"(?m)^SECRET_KEY=.{32,}$")
        self.assertRegex(env_text, r"(?m)^SILO_DB_PASSWORD=[a-f0-9]{64}$")

        # Verify actual generated secrets never leak into command argv or installer logs.
        secret_key = next(l.split("=", 1)[1] for l in env_text.splitlines() if l.startswith("SECRET_KEY="))
        db_pass = next(l.split("=", 1)[1] for l in env_text.splitlines() if l.startswith("SILO_DB_PASSWORD="))
        log_path = fx.root / "var/log/aetherflow/install-silo.log"
        log_text = log_path.read_text(encoding="utf-8") if log_path.exists() else ""
        for secret_val in (secret_key, db_pass):
            self.assertNotIn(secret_val, cmds, "generated secret must never appear in commands.jsonl")
            self.assertNotIn(secret_val, log_text, "generated secret must never appear in install-silo.log")

        # Verify non-secret world-readable /opt/silo/.af-ports metadata for unprivileged af-api port reservation.
        ports_path = fx.root / "opt/silo/.af-ports"
        self.assertTrue(ports_path.exists())
        self.assertEqual(ports_path.stat().st_mode & 0o777, 0o644)
        ports_text = ports_path.read_text(encoding="utf-8")
        self.assertIn("PORT=8090\n", ports_text)
        self.assertIn("JF_PORT=8091\n", ports_text)
        self.assertIn("ABS_PORT=13379\n", ports_text)
        self.assertNotIn(secret_key, ports_text)
        self.assertNotIn(db_pass, ports_text)

        unit_text = (fx.root / "etc/systemd/system/af-silo.service").read_text(encoding="utf-8")
        self.assertIn("TimeoutStopSec=120", unit_text)
        self.assertIn("Requires=postgresql.service", unit_text)
        self.assertEqual((fx.root / "opt/silo/.af-version").read_text(encoding="utf-8").strip(), REV_V1)
        self.assertEqual((fx.root / "opt/silo/.af-image-version").read_text(encoding="utf-8").strip(), "build-3330")
        self.assertTrue((fx.root / "install/.silo.lock").exists())

    def test_pgvector_auto_configures_pinned_pgdg_and_rerun_avoids_pg_metapackage(self):
        fx = self._new_fixture()
        (fx.root / "pgdg-key.asc").write_bytes(PGDG_KEY_BYTES)
        res = fx.run_installer(
            port=8090,
            extra_env={
                "AF_PGDG_KEY_SHA256": PGDG_KEY_SHA256,
                "AF_TEST_PG_VERSION_NUM": "160004",
                "AF_TEST_PGVECTOR_INITIAL": "0.6.0",
                "AF_TEST_PGVECTOR_DISTRO": "0.6.0",
                "AF_TEST_PGVECTOR_PGDG": "0.8.0",
            },
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        pgdg_sources = fx.root / "etc/apt/sources.list.d/pgdg.sources"
        pgdg_pref = fx.root / "etc/apt/preferences.d/aetherflow-silo-pgdg.pref"
        self.assertTrue(pgdg_sources.exists())
        self.assertTrue(pgdg_pref.exists(), "H2: PGDG APT pinning file must be created")
        self.assertIn("# managed-by: aetherflow-silo", pgdg_sources.read_text(encoding="utf-8"))
        pref_text = pgdg_pref.read_text(encoding="utf-8")
        self.assertIn("# managed-by: aetherflow-silo", pref_text)
        self.assertIn('Pin: origin "apt.postgresql.org"', pref_text)
        self.assertIn("Pin-Priority: 100", pref_text)
        self.assertIn("Package: postgresql-16-pgvector\n", pref_text)
        self.assertNotIn("postgresql-client-16", pref_text, "PGDG pin must only allow pgvector, keeping client/libpq5 on distro")
        self.assertIn("Pin-Priority: 500", pref_text)

        # Re-run installer after PG is installed (including versioned postgresql-16 without meta-package): must NOT install bare `postgresql`.
        (fx.root / "commands.jsonl").unlink()
        (fx.root / "pg-installed").unlink(missing_ok=True)
        rerun = fx.run_installer(
            port=8090,
            extra_env={
                "AF_PGDG_KEY_SHA256": PGDG_KEY_SHA256,
                "AF_TEST_PG_VERSION_NUM": "160004",
                "AF_TEST_PG_VERSIONED_PKG": "postgresql-16",
            },
        )
        self.assertEqual(rerun.returncode, 0, rerun.stdout + rerun.stderr)
        rerun_cmds = [json.loads(line) for line in (fx.root / "commands.jsonl").read_text().splitlines() if line.strip()]
        apt_installs = [c for c in rerun_cmds if c[0] == "apt-get" and "install" in c]
        for cmd in apt_installs:
            self.assertNotIn("postgresql", cmd, "H2: re-run must not install bare postgresql meta-package once versioned PG is present")

        # Purge removes Silo-managed PGDG files cleanly when no non-pgvector PGDG PG package is installed.
        purge = fx.run_remover(delete_data=True)
        self.assertEqual(purge.returncode, 0, purge.stdout + purge.stderr)
        self.assertFalse(pgdg_sources.exists(), "purge must clean Silo-managed pgdg.sources")
        self.assertFalse(pgdg_pref.exists(), "purge must clean Silo-managed PGDG pin file")
        self.assertFalse((fx.root / "etc/apt/keyrings/pgdg.asc").exists(), "purge must clean unreferenced Silo-managed pgdg.asc")

    def test_operator_owned_pgdg_repo_is_never_overwritten_pinned_or_deleted(self):
        fx = self._new_fixture()
        op_content = "Types: deb\nURIs: https://apt.postgresql.org/pub/repos/apt\nSuites: bookworm-pgdg\nComponents: main\n"
        op_sources = fx.file("etc/apt/sources.list.d/pgdg.sources", op_content)
        res = fx.run_installer(
            port=8090,
            extra_env={
                "AF_TEST_PG_VERSION_NUM": "160004",
                "AF_TEST_PGVECTOR_INITIAL": "0.6.0",
                "AF_TEST_PGVECTOR_DISTRO": "0.6.0",
                "AF_TEST_PGVECTOR_PGDG": "0.8.0",
            },
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(op_sources.read_text(encoding="utf-8"), op_content, "operator-owned pgdg.sources must not be overwritten")
        self.assertFalse(
            (fx.root / "etc/apt/preferences.d/aetherflow-silo-pgdg.pref").exists(),
            "Silo must not write a PGDG pin file over an operator-owned PGDG repository",
        )
        purge = fx.run_remover(delete_data=True)
        self.assertEqual(purge.returncode, 0, purge.stdout + purge.stderr)
        self.assertTrue(op_sources.exists(), "purge must never delete operator-owned pgdg.sources")
        self.assertEqual(op_sources.read_text(encoding="utf-8"), op_content)

    def test_pgdg_key_sha256_mismatch_and_libvips_8_12_fail_closed(self):
        # 1) Corrupted PGDG signing key fails closed.
        fx = self._new_fixture()
        (fx.root / "pgdg-key.asc").write_bytes(b"tampered-pgdg-key")
        res = fx.run_installer(
            port=8090,
            extra_env={
                "AF_PGDG_KEY_SHA256": PGDG_KEY_SHA256,
                "AF_TEST_PG_VERSION_NUM": "160004",
                "AF_TEST_PGVECTOR_INITIAL": "",
                "AF_TEST_PGVECTOR_DISTRO": "",
            },
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertFalse((fx.root / "etc/apt/sources.list.d/pgdg.sources").exists())

        # 2) H5: Ubuntu 22.04 libvips 8.12.1 fails closed BEFORE installing PostgreSQL or Redis.
        fx2 = self._new_fixture()
        res2 = fx2.run_installer(port=8090, extra_env={"AF_TEST_LIBVIPS_VER": "8.12.1-1build1"})
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("libvips >= 8.13", res2.stdout + res2.stderr)
        self.assertFalse((fx2.root / "install/.silo.lock").exists())
        cmds2 = [json.loads(line) for line in (fx2.root / "commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
        self.assertFalse(any(c[0] == "apt-get" and "install" in c for c in cmds2), "unsupported libvips must abort before apt-get install")

    def test_symlinked_data_subdir_is_rejected_without_following(self):
        # H4: pre-planted symlink in /var/lib/silo/compat must fail closed and never chmod/chown target.
        fx = self._new_fixture()
        victim = fx.root / "etc/victim-dir"
        victim.mkdir(parents=True, exist_ok=True)
        victim.chmod(0o700)
        (fx.root / "var/lib/silo").mkdir(parents=True, exist_ok=True)
        (fx.root / "var/lib/silo/compat").symlink_to(victim)

        res = fx.run_installer(port=8090)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("symlink", (res.stdout + res.stderr).lower())
        self.assertFalse((fx.root / "install/.silo.lock").exists())
        self.assertEqual(victim.stat().st_mode & 0o777, 0o700, "symlink target mode must remain unchanged")

    def test_jellyfin_coexistence_and_jellyfin_removal_preserves_silo_ffmpeg(self):
        fx = self._new_fixture()
        jf_ffmpeg = fx.file("usr/lib/jellyfin-ffmpeg/ffmpeg", "#!/bin/sh\nexit 0\n")
        jf_ffmpeg.chmod(0o755)
        res = fx.run_installer(
            port=8090,
            extra_env={"AF_TEST_BUSY_PORTS": "8096,8091,13378"},
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        env_text = (fx.root / "etc/silo/silo.env").read_text(encoding="utf-8")
        self.assertIn("JF_PORT=8092\n", env_text)
        self.assertIn("ABS_PORT=13379\n", env_text)
        self.assertTrue((fx.root / "etc/apt/sources.list.d/jellyfin.sources").exists())
        self.assertIn("apt-mark", (fx.root / "commands.jsonl").read_text(encoding="utf-8"))

        # H3: Removing Jellyfin while /install/.silo.lock exists must NOT glob-remove jellyfin*, delete jellyfin.sources, or leave jellyfin-ffmpeg* auto-removable.
        jf_rem_src = (ROOT / "packages/package/remove/removepackage-jellyfin").read_text(encoding="utf-8")
        jf_rem = fx.file("packages/package/remove/removepackage-jellyfin", fx.rewrite(jf_rem_src))
        (fx.root / "commands.jsonl").unlink()
        rem_res = subprocess.run(
            ["/bin/bash", str(jf_rem)],
            env={
                **os.environ,
                "PATH": str(fx.commands) + ":/usr/bin:/bin",
                "AF_FIXTURE_ROOT": str(fx.root),
                "AF_FIXTURE_APP": "jellyfin",
                "AF_TEST_INSTALLED_JELLYFIN_FFMPEG": "jellyfin-ffmpeg7",
                "DELETE_DATA": "false",
            },
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(rem_res.returncode, 0, rem_res.stdout + rem_res.stderr)
        self.assertTrue((fx.root / "etc/apt/sources.list.d/jellyfin.sources").exists(), "H3: jellyfin.sources must remain while Silo is installed")
        self.assertTrue((fx.root / "etc/apt/keyrings/jellyfin.gpg").exists(), "H3: jellyfin.gpg must remain while Silo is installed")
        jf_cmds_raw = (fx.root / "commands.jsonl").read_text(encoding="utf-8")
        jf_cmds = [json.loads(line) for line in jf_cmds_raw.splitlines() if line.strip()]
        self.assertNotIn('"jellyfin*"', jf_cmds_raw, "H3: must not glob-remove jellyfin* while Silo is installed")
        self.assertIn("jellyfin-server", jf_cmds_raw)
        self.assertIn(["apt-mark", "manual", "jellyfin-ffmpeg7"], jf_cmds, "removepackage-jellyfin must mark jellyfin-ffmpeg* manual while Silo is installed")

    def test_all_fallback_compat_ports_busy_fails_closed(self):
        fx = self._new_fixture()
        res = fx.run_installer(
            port=8090,
            extra_env={"AF_TEST_BUSY_PORTS": "8091,8092,8093,18096,18097,18098"},
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("No free non-conflicting Jellyfin-compat port", res.stdout + res.stderr)

    def test_exact_sha_and_build_tag_pins_plus_oci_security_rejections(self):
        silo_layer = make_layer_tar_gz({"usr/local/bin/silo": b"#!/bin/sh\necho pinned\n"})

        # 1) Exact 40-char commit SHA pin succeeds.
        fx = self._new_fixture()
        fx.configure_custom_oci(tag=REV_V2, revision=REV_V2, image_version="build-3331", silo_layer_bytes=silo_layer)
        res = fx.run_installer(port=8090, extra_env={"AF_TARGET_VERSION": REV_V2})
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((fx.root / "opt/silo/.af-version").read_text(encoding="utf-8").strip(), REV_V2)

        # 2) M1: build-N pin succeeds without failing commit_app_versions.
        fx_build = self._new_fixture()
        fx_build.configure_custom_oci(tag="build-3331", revision=REV_V2, image_version="build-3331", silo_layer_bytes=silo_layer)
        res_build = fx_build.run_installer(port=8090, extra_env={"AF_TARGET_VERSION": "build-3331"})
        self.assertEqual(res_build.returncode, 0, res_build.stdout + res_build.stderr)
        self.assertEqual((fx_build.root / "opt/silo/.af-version").read_text(encoding="utf-8").strip(), REV_V2)

        # 3) L1: single-platform manifest with wrong architecture fails closed.
        fx_arch = self._new_fixture()
        fx_arch.configure_custom_oci(
            tag="latest",
            revision=REV_V1,
            image_version="build-3330",
            silo_layer_bytes=silo_layer,
            single_platform=True,
            config_arch="arm64",
        )
        res_arch = fx_arch.run_installer(port=8090)
        self.assertNotEqual(res_arch.returncode, 0)
        self.assertIn("architecture mismatch", (res_arch.stdout + res_arch.stderr).lower())

        # 3b) Missing os or architecture in OCI config fails closed.
        fx_no_os = self._new_fixture()
        fx_no_os.configure_custom_oci(
            tag="latest",
            revision=REV_V1,
            image_version="build-3330",
            silo_layer_bytes=silo_layer,
            single_platform=True,
            config_os=None,
            config_arch="amd64",
        )
        res_no_os = fx_no_os.run_installer(port=8090)
        self.assertNotEqual(res_no_os.returncode, 0)
        self.assertIn("os mismatch or missing", (res_no_os.stdout + res_no_os.stderr).lower())

        # 4) Symlink in OCI layer is rejected.
        fx_sym = self._new_fixture()
        bad_layer = make_layer_tar_gz({"usr/local/bin/silo": ("symlink", "/etc/passwd")})
        fx_sym.configure_custom_oci(tag="latest", revision=REV_V1, image_version="build-3330", silo_layer_bytes=bad_layer)
        self.assertNotEqual(fx_sym.run_installer(port=8090).returncode, 0)

        # 5) Corrupted OCI layer digest is rejected.
        fx_hash = self._new_fixture()
        fx_hash.configure_custom_oci(tag="latest", revision=REV_V1, image_version="build-3330", silo_layer_bytes=silo_layer, corrupt_layer_digest=True)
        self.assertNotEqual(fx_hash.run_installer(port=8090).returncode, 0)

    def test_update_preserves_secrets_backfills_paths_and_rolls_back_cleanly(self):
        fx = self._new_fixture()
        layer_v1 = make_layer_tar_gz({"usr/local/bin/silo": b"#!/bin/sh\necho v1\n"})
        fx.configure_custom_oci(tag="latest", revision=REV_V1, image_version="build-3330", silo_layer_bytes=layer_v1)
        first = fx.run_installer(port=8090)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        orig_env = (fx.root / "etc/silo/silo.env").read_text(encoding="utf-8")
        orig_bin = (fx.root / "opt/silo/silo").read_bytes()
        # Seed a fixture PG schema file to verify restore_postgresql_database restores pre-update state.
        schema_file = fx.file("var/lib/postgresql/fixture-silo-schema", "schema-v1\n")

        # Update failure on readiness must restore v1 binary, env, receipt, and PG schema.
        layer_v2 = make_layer_tar_gz({"usr/local/bin/silo": b"#!/bin/sh\necho v2\n"})
        fx.configure_custom_oci(tag="latest", revision=REV_V2, image_version="build-3331", silo_layer_bytes=layer_v2)
        failed = fx.run_installer(port=8090, failure="readiness", extra_env={"AF_FIXTURE_MIGRATION_STATE": "var/lib/postgresql/fixture-silo-schema"})
        self.assertNotEqual(failed.returncode, 0)
        self.assertEqual((fx.root / "opt/silo/silo").read_bytes(), orig_bin)
        self.assertEqual((fx.root / "opt/silo/.af-version").read_text(encoding="utf-8").strip(), REV_V1)
        self.assertEqual((fx.root / "etc/silo/silo.env").read_text(encoding="utf-8"), orig_env)
        self.assertEqual(schema_file.read_text(encoding="utf-8"), "schema-v1\n", "PG database must roll back to pre-update dump")

        # M4: Fresh install that fails readiness must NOT report Rollback incomplete or try to restart deleted unit.
        fx_fresh = self._new_fixture()
        fresh_fail = fx_fresh.run_installer(port=8090, failure="readiness")
        self.assertNotEqual(fresh_fail.returncode, 0)
        self.assertNotIn("Rollback incomplete", fresh_fail.stdout + fresh_fail.stderr)
        self.assertFalse((fx_fresh.root / "etc/silo/silo.env").exists(), "fresh failed install should clean up newly created env file")

        # Successful update preserves SECRET_KEY and SILO_DB_PASSWORD and backfills missing SILO_TRANSCODE_DIR.
        stripped_env = "\n".join(l for l in orig_env.splitlines() if not l.startswith("SILO_TRANSCODE_DIR=")) + "\n"
        (fx.root / "etc/silo/silo.env").write_text(stripped_env, encoding="utf-8")
        second = fx.run_installer(port=8090)
        self.assertEqual(second.returncode, 0, second.stdout + second.stderr)
        updated_env = (fx.root / "etc/silo/silo.env").read_text(encoding="utf-8")
        self.assertIn("SILO_TRANSCODE_DIR=", updated_env)
        for key in ("SECRET_KEY=", "SILO_DB_PASSWORD="):
            orig_line = next(l for l in orig_env.splitlines() if l.startswith(key))
            new_line = next(l for l in updated_env.splitlines() if l.startswith(key))
            self.assertEqual(new_line, orig_line)

    def test_remove_preserves_data_by_default_and_purge_cleans_backups_and_tolerates_pg_down(self):
        fx = self._new_fixture()
        res = fx.run_installer(port=8090)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        sentinel = fx.file("var/lib/silo/artwork/poster.jpg", "keep-me")
        leftover_backup = fx.file("var/backups/aetherflow-silo.leftover/dump.sql", "secret-dump")

        keep = fx.run_remover(delete_data=False)
        self.assertEqual(keep.returncode, 0, keep.stdout + keep.stderr)
        self.assertFalse((fx.root / "opt/silo").exists())
        self.assertTrue(sentinel.exists())
        self.assertTrue((fx.root / "etc/silo/silo.env").exists())
        self.assertTrue(leftover_backup.exists())

        # M6: explicit purge deletes leftover backups and completes cleanly even if PostgreSQL is down.
        purge_pg_down = fx.run_remover(delete_data=True, extra_env={"AF_TEST_PG_DOWN": "1"})
        self.assertEqual(purge_pg_down.returncode, 0, purge_pg_down.stdout + purge_pg_down.stderr)
        self.assertFalse((fx.root / "var/lib/silo").exists())
        self.assertFalse((fx.root / "var/cache/silo").exists())
        self.assertFalse((fx.root / "etc/silo").exists())
        self.assertFalse(leftover_backup.exists(), "M6: explicit purge must remove /var/backups/aetherflow-silo.*")

    def test_arm64_oci_manifest_selection_and_config_arch_verification(self):
        fx = self._new_fixture()
        amd64_layer = make_layer_tar_gz({"usr/local/bin/silo": b"#!/bin/sh\necho silo-amd64\n"})
        arm64_layer = make_layer_tar_gz({"usr/local/bin/silo": b"#!/bin/sh\necho silo-arm64\n"})
        fx.configure_custom_oci(
            tag="latest",
            revision=REV_V1,
            image_version="build-3330",
            silo_layer_bytes=amd64_layer,
            platforms=[
                {"manifest_arch": "amd64", "config_arch": "amd64", "silo_layer_bytes": amd64_layer},
                {"manifest_arch": "arm64", "config_arch": "arm64", "silo_layer_bytes": arm64_layer},
            ],
        )

        res = fx.run_installer(port=8090, extra_env={"AF_TEST_ARCH": "arm64"})
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((fx.root / "opt/silo/silo").read_bytes(), b"#!/bin/sh\necho silo-arm64\n")
        cmds = (fx.root / "commands.jsonl").read_text(encoding="utf-8")
        amd64_digest = "sha256:" + hashlib.sha256(amd64_layer).hexdigest()
        arm64_digest = "sha256:" + hashlib.sha256(arm64_layer).hexdigest()
        self.assertIn(arm64_digest, cmds)
        self.assertNotIn(amd64_digest, cmds)

        # Mismatched config architecture inside the selected arm64 manifest must fail closed.
        fx_bad = self._new_fixture()
        fx_bad.configure_custom_oci(
            tag="latest",
            revision=REV_V1,
            image_version="build-3330",
            silo_layer_bytes=arm64_layer,
            platforms=[
                {"manifest_arch": "amd64", "config_arch": "amd64", "silo_layer_bytes": amd64_layer},
                {"manifest_arch": "arm64", "config_arch": "amd64", "silo_layer_bytes": arm64_layer},
            ],
        )
        bad_res = fx_bad.run_installer(port=8090, extra_env={"AF_TEST_ARCH": "arm64"})
        self.assertNotEqual(bad_res.returncode, 0)
        self.assertIn("architecture mismatch", (bad_res.stdout + bad_res.stderr).lower())

    def test_libvips_apt_fallback_on_debian_12(self):
        fx = self._new_fixture()
        res = fx.run_installer(
            port=8090,
            extra_env={
                "AF_TEST_APT_FAIL_PKGS": "libvips42t64",
                "AF_TEST_LIBVIPS_VER": "8.14.1-3+deb12u1",
            },
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cmds = [json.loads(line) for line in (fx.root / "commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
        apt_installs = [c for c in cmds if c[0] == "apt-get" and "install" in c]
        self.assertTrue(any("libvips42t64" in c for c in apt_installs))
        self.assertTrue(any("libvips42" in c for c in apt_installs))

    def test_jellyfin_ffmpeg_fallback_chain_and_distro_ffmpeg_warning(self):
        # 1) jellyfin-ffmpeg8 fails -> falls back to jellyfin-ffmpeg7 and marks it manual.
        fx7 = self._new_fixture()
        res7 = fx7.run_installer(port=8090, extra_env={"AF_TEST_APT_FAIL_PKGS": "jellyfin-ffmpeg8"})
        self.assertEqual(res7.returncode, 0, res7.stdout + res7.stderr)
        cmds7 = [json.loads(line) for line in (fx7.root / "commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
        self.assertTrue(any(c[0] == "apt-get" and "jellyfin-ffmpeg7" in c for c in cmds7))
        self.assertTrue(any(c == ["apt-mark", "manual", "jellyfin-ffmpeg7"] for c in cmds7))
        self.assertIn(f"SILO_FFMPEG_PATH={fx7.root}/usr/lib/jellyfin-ffmpeg/ffmpeg\n", (fx7.root / "etc/silo/silo.env").read_text(encoding="utf-8"))

        # 2) jellyfin-ffmpeg8 and jellyfin-ffmpeg7 both fail -> warns and falls back to distro ffmpeg.
        fx_distro = self._new_fixture()
        distro_ffmpeg = fx_distro.file("mock-bin/ffmpeg", "#!/bin/sh\nexit 0\n")
        distro_ffmpeg.chmod(0o755)
        res_distro = fx_distro.run_installer(
            port=8090,
            extra_env={"AF_TEST_APT_FAIL_PKGS": "jellyfin-ffmpeg8,jellyfin-ffmpeg7"},
        )
        self.assertEqual(res_distro.returncode, 0, res_distro.stdout + res_distro.stderr)
        output = res_distro.stdout + res_distro.stderr
        self.assertIn("jellyfin-ffmpeg8/7 unavailable; falling back to distro ffmpeg", output)
        cmds_d = [json.loads(line) for line in (fx_distro.root / "commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
        self.assertTrue(any(c[0] == "apt-get" and "ffmpeg" in c for c in cmds_d))
        self.assertIn(f"SILO_FFMPEG_PATH={distro_ffmpeg}\n", (fx_distro.root / "etc/silo/silo.env").read_text(encoding="utf-8"))

    def test_ldd_rejects_unresolved_symbol_before_stopping_running_service(self):
        fx = self._new_fixture()
        v1_layer = make_layer_tar_gz({"usr/local/bin/silo": b"#!/bin/sh\necho v1\n"})
        fx.configure_custom_oci(tag="latest", revision=REV_V1, image_version="build-3330", silo_layer_bytes=v1_layer)
        first = fx.run_installer(port=8090)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        self.assertTrue((fx.root / "active-af-silo.service").exists())
        orig_bin = (fx.root / "opt/silo/silo").read_bytes()

        elf_payload = b"\x7fELF" + b"\x00" * 60
        v2_layer = make_layer_tar_gz({"usr/local/bin/silo": elf_payload})
        fx.configure_custom_oci(tag="latest", revision=REV_V2, image_version="build-3331", silo_layer_bytes=v2_layer)
        (fx.root / "commands.jsonl").unlink()

        res = fx.run_installer(
            port=8090,
            extra_env={
                "AF_TEST_LDD_OUTPUT": "\tlibvips.so.42 => /lib/x86_64-linux-gnu/libvips.so.42\nundefined symbol: vips_block_untrusted_set\n",
                "AF_TEST_LDD_EXIT": "0",
            },
        )
        self.assertNotEqual(res.returncode, 0)
        out = res.stdout + res.stderr
        self.assertIn("unresolved runtime dependencies", out)
        self.assertIn("undefined symbol: vips_block_untrusted_set", out)
        cmds = [json.loads(line) for line in (fx.root / "commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
        self.assertFalse(any(c[0] == "systemctl" and "stop" in c for c in cmds), "must fail ldd before stopping running service")
        self.assertTrue((fx.root / "active-af-silo.service").exists())
        self.assertEqual((fx.root / "opt/silo/silo").read_bytes(), orig_bin)

    def test_readiness_nrestarts_fast_fail_and_migrate_timeout_parsing(self):
        # 1) Direct parse_go_duration_seconds verification for Go duration strings.
        installer_src = (ROOT / "packages/package/install/installpackage-silo").read_text(encoding="utf-8")
        start = installer_src.index("parse_go_duration_seconds() {")
        end = installer_src.index("\n}\n", start) + 3
        fn_src = installer_src[start:end]
        for raw, expected in (
            ("30m", "1800"),
            ("1h30m", "5400"),
            ("2h15m10s", "8110"),
            ("45s", "45"),
            ("600", "600"),
            ("", "1200"),
            ("bogus", "1200"),
        ):
            r = subprocess.run(
                ["/bin/bash", "-c", f'{fn_src}\nparse_go_duration_seconds "$1"', "_", raw],
                capture_output=True,
                text=True,
                check=True,
                timeout=10,
            )
            self.assertEqual(r.stdout.strip(), expected, f"parse_go_duration_seconds({raw!r})")

        # 2a) End-to-end SILO_MIGRATE_TIMEOUT=15m -> READY_TIMEOUT_SEC = 900 + 120 = 1020s (under runner cap).
        fx_dur = self._new_fixture()
        fx_dur.file(
            "etc/silo/silo.env",
            "MODE=integrated\nPORT=8090\nJF_PORT=8091\nABS_PORT=13379\n"
            "SILO_NET_DIRECT_UDP_PORT=8094\n"
            f"SECRET_KEY={'s' * 40}\n"
            f"SILO_DB_PASSWORD={'a' * 64}\n"
            "SILO_MIGRATE_TIMEOUT=15m\n",
        )
        res_dur = fx_dur.run_installer(
            port=8090,
            extra_env={
                "AF_SILO_READY_TIMEOUT": "",
                "AF_TEST_HEALTH_FAIL": "1",
                "AF_TEST_DATE_TIMESTAMPS": "1000000,1002000",
            },
        )
        self.assertNotEqual(res_dur.returncode, 0)
        self.assertIn("Timed out after 1020s waiting for Silo Server readiness", res_dur.stdout + res_dur.stderr)

        # 2b) Long SILO_MIGRATE_TIMEOUT=1h30m (5520s) is capped within the 3600s runner budget to preserve rollback margin.
        fx_cap = self._new_fixture()
        fx_cap.file(
            "etc/silo/silo.env",
            "MODE=integrated\nPORT=8090\nJF_PORT=8091\nABS_PORT=13379\n"
            "SILO_NET_DIRECT_UDP_PORT=8094\n"
            f"SECRET_KEY={'s' * 40}\n"
            f"SILO_DB_PASSWORD={'a' * 64}\n"
            "SILO_MIGRATE_TIMEOUT=1h30m\n",
        )
        res_cap = fx_cap.run_installer(
            port=8090,
            extra_env={
                "AF_SILO_READY_TIMEOUT": "",
                "AF_TEST_HEALTH_FAIL": "1",
                "AF_TEST_DATE_TIMESTAMPS": "1000000,1006000",
            },
        )
        self.assertNotEqual(res_cap.returncode, 0)
        self.assertIn("Capping Silo Server readiness wait from 5520s to ", res_cap.stdout + res_cap.stderr)
        self.assertNotIn("Timed out after 5520s", res_cap.stdout + res_cap.stderr)

        # 3) Fast-fail when NRestarts increments mid-startup before readiness deadline.
        fx_restart = self._new_fixture()
        t0 = time.monotonic()
        res_restart = fx_restart.run_installer(
            port=8090,
            extra_env={
                "AF_SILO_READY_TIMEOUT": "30",
                "AF_TEST_HEALTH_FAIL": "1",
                "AF_TEST_NRESTARTS_AFTER_FIRST": "1",
            },
        )
        elapsed = time.monotonic() - t0
        self.assertNotEqual(res_restart.returncode, 0)
        self.assertIn("af-silo.service restarted (0 -> 1) while waiting for /api/v1/health", res_restart.stdout + res_restart.stderr)
        self.assertLess(elapsed, 15.0, "NRestarts increment must abort readiness loop immediately instead of waiting for full timeout")

    def test_fresh_install_failure_drops_new_db_and_role_while_update_and_reinstall_preserve_retained_db(self):
        # 1) Fresh install failing at readiness cleans up newly created af_silo DB, role, and silo.env.
        fx_fresh = self._new_fixture()
        res_fresh = fx_fresh.run_installer(port=8090, failure="readiness")
        self.assertNotEqual(res_fresh.returncode, 0)
        self.assertFalse((fx_fresh.root / "etc/silo/silo.env").exists())
        self.assertFalse((fx_fresh.root / "silo-db-exists").exists(), "fresh failed install must drop newly created af_silo DB")
        self.assertFalse((fx_fresh.root / "silo-role-exists").exists(), "fresh failed install must drop newly created af_silo role")
        self.assertTrue((fx_fresh.root / "silo-db-dropped").exists())
        self.assertTrue((fx_fresh.root / "silo-role-dropped").exists())

        # 2) Failed update preserves existing af_silo DB/role and restores pre-update schema state.
        fx = self._new_fixture()
        self.assertEqual(fx.run_installer(port=8090).returncode, 0)
        self.assertTrue((fx.root / "silo-db-exists").exists())
        self.assertTrue((fx.root / "silo-role-exists").exists())
        schema_file = fx.file("var/lib/postgresql/fixture-silo-schema", "schema-v1\n")

        res_update_fail = fx.run_installer(
            port=8090,
            failure="readiness",
            extra_env={"AF_FIXTURE_MIGRATION_STATE": "var/lib/postgresql/fixture-silo-schema"},
        )
        self.assertNotEqual(res_update_fail.returncode, 0)
        self.assertTrue((fx.root / "silo-db-exists").exists(), "failed update must NEVER drop existing af_silo DB")
        self.assertTrue((fx.root / "silo-role-exists").exists(), "failed update must NEVER drop existing af_silo role")
        self.assertFalse((fx.root / "silo-db-dropped").exists())
        self.assertFalse((fx.root / "silo-role-dropped").exists())
        self.assertEqual(schema_file.read_text(encoding="utf-8"), "schema-v1\n")

        # 3) Failed reinstall after remove (DELETE_DATA=false) must NEVER drop retained af_silo DB/role.
        self.assertEqual(fx.run_remover(delete_data=False).returncode, 0)
        self.assertTrue((fx.root / "silo-db-exists").exists())
        res_reinstall_fail = fx.run_installer(port=8090, failure="readiness")
        self.assertNotEqual(res_reinstall_fail.returncode, 0)
        self.assertTrue((fx.root / "silo-db-exists").exists(), "failed reinstall must NEVER drop retained af_silo DB")
        self.assertTrue((fx.root / "silo-role-exists").exists(), "failed reinstall must NEVER drop retained af_silo role")
        self.assertFalse((fx.root / "silo-db-dropped").exists())

    def test_oci_layer_whiteouts_prevent_lower_layer_binary_extraction(self):
        lower_silo = make_layer_tar_gz({"usr/local/bin/silo": b"#!/bin/sh\necho stale-v1\n"})

        # 1) Explicit .wh.silo in upper layer during reverse-order fallback (history omitted).
        fx_wh = self._new_fixture()
        wh_layer = make_layer_tar_gz({"usr/local/bin/.wh.silo": b""})
        fx_wh.configure_custom_oci(
            tag="latest",
            revision=REV_V1,
            image_version="build-3330",
            silo_layer_bytes=wh_layer,
            extra_layers=[("COPY /silo /usr/local/bin/silo", lower_silo)],
            omit_history=True,
        )
        res_wh = fx_wh.run_installer(port=8090)
        self.assertNotEqual(res_wh.returncode, 0)
        self.assertIn("whiteout", (res_wh.stdout + res_wh.stderr).lower())
        self.assertFalse((fx_wh.root / "opt/silo/silo").exists())

        # 2) Opaque .wh..wh..opq under usr/local/bin/ in upper layer without replacement binary (with history present).
        fx_opq = self._new_fixture()
        opq_layer = make_layer_tar_gz({"usr/local/bin/.wh..wh..opq": b""})
        fx_opq.configure_custom_oci(
            tag="latest",
            revision=REV_V1,
            image_version="build-3330",
            silo_layer_bytes=opq_layer,
            silo_created_by="RUN rm -rf /usr/local/bin/*",
            extra_layers=[("COPY /silo /usr/local/bin/silo", lower_silo)],
        )
        res_opq = fx_opq.run_installer(port=8090)
        self.assertNotEqual(res_opq.returncode, 0)
        self.assertIn("whiteout", (res_opq.stdout + res_opq.stderr).lower())
        self.assertFalse((fx_opq.root / "opt/silo/silo").exists())

        # 3) Opaque .wh..wh..opq WITH replacement usr/local/bin/silo in same upper layer extracts replacement binary.
        fx_rep = self._new_fixture()
        rep_layer = make_layer_tar_gz({
            "usr/local/bin/.wh..wh..opq": b"",
            "usr/local/bin/silo": b"#!/bin/sh\necho fresh-v2\n",
        })
        fx_rep.configure_custom_oci(
            tag="latest",
            revision=REV_V2,
            image_version="build-3331",
            silo_layer_bytes=rep_layer,
            extra_layers=[("COPY /silo /usr/local/bin/silo", lower_silo)],
            omit_history=True,
        )
        res_rep = fx_rep.run_installer(port=8090)
        self.assertEqual(res_rep.returncode, 0, res_rep.stdout + res_rep.stderr)
        self.assertEqual((fx_rep.root / "opt/silo/silo").read_bytes(), b"#!/bin/sh\necho fresh-v2\n")

        # 4) 3-layer image: lower layer has /usr/local/bin/silo, middle plain layer has .wh.silo,
        # top layer mentions /usr/local/bin/silo in created_by without re-adding the binary -> MUST hit middle whiteout!
        fx_three = self._new_fixture()
        top_non_silo = make_layer_tar_gz({"usr/local/bin/helper": b"#!/bin/sh\necho helper\n"})
        fx_three.configure_custom_oci(
            tag="latest",
            revision=REV_V1,
            image_version="build-3330",
            silo_layer_bytes=top_non_silo,
            silo_created_by="RUN chmod +x /usr/local/bin/silo || true",
            extra_layers=[
                ("COPY /silo /usr/local/bin/silo # buildkit", lower_silo),
                ("RUN rm -f /usr/local/bin/silo", wh_layer),
            ],
        )
        res_three = fx_three.run_installer(port=8090)
        self.assertNotEqual(res_three.returncode, 0)
        self.assertIn("whiteout", (res_three.stdout + res_three.stderr).lower())
        self.assertFalse((fx_three.root / "opt/silo/silo").exists())

    def test_failed_db_restore_cleans_temp_dirs_preserves_backup_and_exits_nonzero(self):
        fx = self._new_fixture()
        self.assertEqual(fx.run_installer(port=8090).returncode, 0)
        # Force pg_restore / psql failure during DB rollback by breaking the backup dump marker with a failing restore hook.
        res_fail = fx.run_installer(
            port=8090,
            failure="readiness",
            extra_env={"AF_TEST_PG_DOWN": "1"},
        )
        self.assertNotEqual(res_fail.returncode, 0)
        # No leftover temporary staging or OCI extract dirs in var/tmp.
        scratch = fx.root / "var/tmp"
        leftovers = [p.name for p in scratch.iterdir()] if scratch.exists() else []
        self.assertFalse(
            any(name.startswith(("silo-stage.", "silo-oci.")) for name in leftovers),
            f"cleanup must remove STAGE_DIR and TMP_EXTRACT even on rollback error; found: {leftovers}",
        )
        # On clean rollback (PG up), backup dir should NOT pile up in /var/backups.
        fx2 = self._new_fixture()
        self.assertEqual(fx2.run_installer(port=8090).returncode, 0)
        res_clean_rb = fx2.run_installer(port=8090, failure="readiness")
        self.assertNotEqual(res_clean_rb.returncode, 0)
        backups = list((fx2.root / "var/backups").glob("aetherflow-silo.*"))
        self.assertEqual(backups, [], "successful rollback must prune temporary /var/backups/aetherflow-silo.* directory")


if __name__ == "__main__":
    unittest.main()
