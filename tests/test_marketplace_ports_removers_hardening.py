"""Isolated regression tests for multi-port installer guards, safe removers, and release build cleanup."""

import io
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tarfile
import tempfile
import unittest

from tests.installer_test_helpers import ROOT, read_common_sh_source, replace_paths_once


INSTALL_DIR = ROOT / "packages/package/install"
REMOVE_DIR = ROOT / "packages/package/remove"


def make_tar_gz(path: Path, members: dict[str, bytes]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(path, "w:gz") as archive:
        for name, payload in members.items():
            info = tarfile.TarInfo(name)
            info.size = len(payload)
            info.mode = 0o755
            archive.addfile(info, io.BytesIO(payload))


def rebase_root(source: str, root: Path) -> str:
    root_str = str(root)
    prefixes = (
        "/etc/",
        "/var/",
        "/opt/",
        "/home/",
        "/install/",
        "/usr/local/",
        "/usr/bin/",
        "/usr/sbin/",
        "/usr/share/",
        "/usr/lib/",
        "/usr/libexec/",
        "/run/",
        "/srv/",
        "/mnt/",
    )
    replacements = [(prefix, root_str + prefix) for prefix in prefixes]
    replacements.extend([
        (":-/install}", f":-{root_str}/install}}"),
        ('"/install"', f'"{root_str}/install"'),
        ("mkdir -p /install\n", f"mkdir -p {root_str}/install\n"),
        ("mkdir -p /install ", f"mkdir -p {root_str}/install "),
    ])
    return replace_paths_once(source, replacements)


def reserve_loopback_port(port: int):
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        sock.bind(("127.0.0.1", port))
        sock.listen(1)
        return sock
    except OSError:
        sock.close()
        return None


class BaseSandboxTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-hardening-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir(parents=True, exist_ok=True)
        self.log_path = self.root / "commands.jsonl"

        for rel in (
            "install",
            "etc/apt/keyrings",
            "etc/apt/sources.list.d",
            "etc/deluge",
            "etc/duplicati",
            "etc/kasmvnc",
            "etc/netdata",
            "etc/novnc",
            "etc/prometheus",
            "etc/systemd/system",
            "etc/x2go",
            "opt/flood",
            "opt/n8n",
            "opt/thelounge",
            "opt/audiobookshelf",
            "opt/netdata",
            "usr/bin",
            "usr/local/bin",
            "usr/local/nodejs/bin",
            "usr/share/keyrings",
            "var/lib/aetherflow/apt-reinstall-required",
            "var/lib/audiobookshelf",
            "var/lib/deluge",
            "var/lib/duplicati",
            "var/lib/flood",
            "var/lib/kasmvnc",
            "var/lib/n8n",
            "var/lib/netdata",
            "var/lib/novnc",
            "var/lib/prometheus",
            "var/lib/quassel",
            "var/lib/thelounge",
            "var/lib/x2go",
            "var/cache/audiobookshelf",
            "var/cache/netdata",
            "var/log/aetherflow",
            "var/log/deluge",
            "var/log/netdata",
            "var/log/quassel",
            "tmp/tx-root",
            "tmp/scratch",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        (self.root / "tmp/tx-root").chmod(0o700)

        self.common_sh = self.root / "packages/common.sh"
        self.common_sh.parent.mkdir(parents=True, exist_ok=True)
        raw_common = read_common_sh_source()
        common_text = rebase_root(raw_common, self.root)
        common_text = common_text.replace(
            f'export PATH="{self.root}/usr/local/nodejs/bin:',
            f'export PATH="{self.bin_dir}:{self.root}/usr/sbin:{self.root}/usr/bin:{self.root}/usr/local/nodejs/bin:',
            1,
        )
        self.common_sh.write_text(common_text, encoding="utf-8")
        self._install_common_shims()

    def write_file(self, relative: str, content: str = "synthetic") -> Path:
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def write_executable(self, path: Path, content: str) -> Path:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        path.chmod(0o755)
        return path

    def _install_common_shims(self):
        self.write_executable(
            self.bin_dir / "apt-get",
            r"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
with Path(os.environ["AF_TEST_LOG"]).open("a") as fh:
    fh.write(json.dumps(["apt-get", *sys.argv[1:]]) + "\n")
sys.exit(0)
""",
        )
        self.write_executable(
            self.bin_dir / "dpkg",
            r"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
with Path(os.environ["AF_TEST_LOG"]).open("a") as fh:
    fh.write(json.dumps(["dpkg", *args]) + "\n")
if args == ["--print-architecture"]:
    print("amd64")
sys.exit(0)
""",
        )
        self.write_executable(
            self.bin_dir / "dpkg-query",
            r"""#!/usr/bin/env python3
import sys
args = sys.argv[1:]
joined = " ".join(args)
if "db:Status-Status" in joined:
    print("installed 1.4.0-1")
else:
    print("1.4.0-1")
sys.exit(0)
""",
        )
        self.write_executable(
            self.bin_dir / "systemctl",
            r"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
with Path(os.environ["AF_TEST_LOG"]).open("a") as fh:
    fh.write(json.dumps(["systemctl", *args]) + "\n")
cmd = args[0] if args else ""
state_file = Path(os.environ["AF_TEST_ROOT"]) / "svc-state.json"
state = json.loads(state_file.read_text()) if state_file.exists() else {}
units = [a for a in args[1:] if not a.startswith("-") and a != "--"]
if cmd in ("start", "restart") or (cmd == "enable" and "--now" in args):
    for u in units:
        state[u] = True
    state_file.write_text(json.dumps(state))
    sys.exit(0)
if cmd == "stop":
    for u in units:
        state[u] = False
    state_file.write_text(json.dumps(state))
    sys.exit(0)
if cmd == "is-active":
    active = bool(units) and all(state.get(u, False) for u in units)
    if "--quiet" not in args:
        print("active" if active else "inactive")
    sys.exit(0 if active else 3)
if cmd == "show":
    u = units[-1] if units else ""
    active = state.get(u, False)
    print(f"LoadState=loaded\nActiveState={'active' if active else 'inactive'}\nMainPID={'1234' if active else '0'}\nUnitFileState=disabled")
    sys.exit(0)
sys.exit(0)
""",
        )
        self.write_executable(
            self.bin_dir / "id",
            "#!/bin/bash\nif [[ \"${1:-}\" == \"-u\" ]]; then echo 0; fi\nexit 0\n",
        )
        for tool in ("chown", "chmod", "useradd", "userdel", "groupdel", "npm", "sleep"):
            self.write_executable(
                self.bin_dir / tool,
                "#!/bin/bash\nexit 0\n",
            )
        self.write_executable(
            self.bin_dir / "getent",
            "#!/bin/bash\nexit 2\n",
        )
        self.write_executable(
            self.bin_dir / "pm2",
            "#!/bin/bash\nif [[ \"${1:-}\" == \"jlist\" ]]; then printf '[]\\n'; fi\nexit 0\n",
        )
        self.write_executable(
            self.bin_dir / "dpkg-query",
            "#!/bin/bash\nif [[ \"$*\" == *'db:Status-Status'* ]]; then printf 'installed 1.4.0-1\\n'; else printf '1.4.0-1\\n'; fi\n",
        )
        self.write_executable(
            self.bin_dir / "vncpasswd",
            "#!/bin/bash\ncat >/dev/null\nprintf 'synthetic-vnc-hash\\n'\n",
        )

    def commands(self) -> list[list[str]]:
        if not self.log_path.exists():
            return []
        return [json.loads(line) for line in self.log_path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def base_env(self, extra: dict[str, str] | None = None) -> dict[str, str]:
        env = {
            **os.environ,
            "PATH": f"{self.bin_dir}:{self.root / 'usr/sbin'}:{self.root / 'usr/bin'}:/usr/bin:/bin",
            "AF_TEST_ROOT": str(self.root),
            "AF_TEST_LOG": str(self.log_path),
            "LOCK_DIR": str(self.root / "install"),
            "AF_TRANSACTION_ROOT": str(self.root / "tmp/tx-root"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "tmp/scratch"),
            "MASTER_USER": "admin",
            "MASTER_PASS": "test-pass-1234",
            "DEBIAN_FRONTEND": "noninteractive",
        }
        for key in (
            "AF_APP_PORT",
            "AETHERFLOW_APP_PORT",
            "AF_BIND_ADDRESS",
            "AF_NODE_EXPORTER_PORT",
            "AF_NOVNC_VNC_PORT",
            "AF_TARGET_VERSION",
            "DELETE_DATA",
        ):
            env.pop(key, None)
        if extra:
            env.update(extra)
        return env

    def run_installer(self, app: str, extra_env: dict[str, str] | None = None, prelude: str = "") -> subprocess.CompletedProcess:
        raw = (INSTALL_DIR / f"installpackage-{app}").read_text(encoding="utf-8")
        rebased = rebase_root(raw, self.root)
        inject = f"""
export PATH="{self.bin_dir}:{self.root}/usr/sbin:{self.root}/usr/bin:$PATH"
require_root() {{ :; }}
af_logged() {{ "$@" >>"${{LOGFILE:-/dev/null}}" 2>&1; }}
af_logged_stderr() {{ "$@" 2>>"${{LOGFILE:-/dev/null}}"; }}
load_master_credentials() {{ MASTER_USER="admin"; MASTER_PASS="test-pass-1234"; }}
{prelude}
"""
        if "\nrequire_root\n" in rebased:
            rebased = rebased.replace("\nrequire_root\n", "\n" + inject + "\nrequire_root\n", 1)
        else:
            rebased = inject + "\n" + rebased
        script_path = self.root / "packages/package/install" / f"installpackage-{app}"
        script_path.parent.mkdir(parents=True, exist_ok=True)
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)
        return subprocess.run(
            ["bash", str(script_path)],
            env=self.base_env(extra_env),
            text=True,
            capture_output=True,
            timeout=30,
        )

    def run_remover(self, app: str, delete_data: str = "false", extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        raw = (REMOVE_DIR / f"removepackage-{app}").read_text(encoding="utf-8")
        rebased = rebase_root(raw, self.root)
        inject = (
            f'export PATH="{self.bin_dir}:{self.root}/usr/sbin:{self.root}/usr/bin:$PATH"\n'
            'require_root() { :; }\n'
            'af_logged() { "$@" >>"${LOGFILE:-/dev/null}" 2>&1; }\n'
            'af_logged_stderr() { "$@" 2>>"${LOGFILE:-/dev/null}"; }\n'
        )
        if "\nrequire_root\n" in rebased:
            rebased = rebased.replace("\nrequire_root\n", "\n" + inject + "\nrequire_root\n", 1)
        else:
            rebased = inject + "\n" + rebased
        script_path = self.root / "packages/package/remove" / f"removepackage-{app}"
        script_path.parent.mkdir(parents=True, exist_ok=True)
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)
        merged = {"DELETE_DATA": delete_data, **(extra_env or {})}
        return subprocess.run(
            ["bash", str(script_path)],
            env=self.base_env(merged),
            text=True,
            capture_output=True,
            timeout=30,
        )


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires POSIX bash")
class MultiPortInstallerHardeningTests(BaseSandboxTest):
    def _setup_prometheus_fixtures(self) -> None:
        make_tar_gz(
            self.root / "prometheus.tar.gz",
            {
                "prometheus-2.53.1.linux-amd64/prometheus": b"#!/bin/sh\nexit 0\n",
                "prometheus-2.53.1.linux-amd64/promtool": b"#!/bin/sh\nexit 0\n",
            },
        )
        make_tar_gz(
            self.root / "node_exporter.tar.gz",
            {
                "node_exporter-1.8.2.linux-amd64/node_exporter": b"#!/bin/sh\nexit 0\n",
            },
        )
        self.write_executable(
            self.bin_dir / "curl",
            r"""#!/usr/bin/env python3
import json, os, shutil, sys
from pathlib import Path
args = sys.argv[1:]
root = Path(os.environ["AF_TEST_ROOT"])
with Path(os.environ["AF_TEST_LOG"]).open("a") as fh:
    fh.write(json.dumps(["curl", *args]) + "\n")
url = next((a for a in reversed(args) if a.startswith("http")), "")
if "-o" in args:
    out = Path(args[args.index("-o") + 1])
    if "node_exporter" in url:
        shutil.copyfile(root / "node_exporter.tar.gz", out)
    else:
        shutil.copyfile(root / "prometheus.tar.gz", out)
    sys.exit(0)
if "-w" in args:
    sys.stdout.write("200")
    sys.exit(0)
if "/api/v1/status/buildinfo" in url:
    print(json.dumps({"status": "success", "data": {"version": "2.53.1"}}))
    sys.exit(0)
if url.endswith("/metrics"):
    print('node_exporter_build_info{version="1.8.2"} 1')
    sys.exit(0)
sys.exit(0)
""",
        )


    def test_prometheus_rejects_explicit_colliding_node_exporter_port_before_mutation(self):
        self._setup_prometheus_fixtures()
        res = self.run_installer(
            "prometheus",
            extra_env={"AF_APP_PORT": "9100", "AF_NODE_EXPORTER_PORT": "9100"},
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("collides", res.stdout + res.stderr)
        self.assertEqual([c for c in self.commands() if c[0] in ("apt-get", "systemctl")], [])
        self.assertFalse((self.root / "install/.prometheus.lock").exists())


    def test_deluge_rejects_colliding_daemon_port_58846_and_custom_core_conf_port(self):
        # Default daemon port 58846 collides with AF_APP_PORT=58846
        res_default = self.run_installer(
            "deluge",
            extra_env={"AF_APP_PORT": "58846"},
            prelude="wait_for_service_ready() { :; }",
        )
        self.assertNotEqual(res_default.returncode, 0)
        self.assertIn("58846", res_default.stdout + res_default.stderr)
        self.assertEqual([c for c in self.commands() if c[0] in ("apt-get", "systemctl")], [])
        self.assertFalse((self.root / "install/.deluge.lock").exists())

        # Custom daemon_port in core.conf collides with matching AF_APP_PORT
        self.write_file(
            "var/lib/deluge/.config/deluge/core.conf",
            json.dumps({"file": 1, "format": 1}) + json.dumps({"daemon_port": 58900}),
        )
        res_custom = self.run_installer(
            "deluge",
            extra_env={"AF_APP_PORT": "58900"},
            prelude="wait_for_service_ready() { :; }",
        )
        self.assertNotEqual(res_custom.returncode, 0)
        self.assertIn("58900", res_custom.stdout + res_custom.stderr)
        self.assertEqual([c for c in self.commands() if c[0] in ("apt-get", "systemctl")], [])

        # Non-colliding port succeeds cleanly
        res_ok = self.run_installer(
            "deluge",
            extra_env={"AF_APP_PORT": "8112"},
            prelude="wait_for_service_ready() { :; }",
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertIn("-p 8112", (self.root / "etc/systemd/system/deluge-web.service").read_text(encoding="utf-8"))
        self.assertTrue((self.root / "install/.deluge.lock").exists())


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires POSIX bash")
class ArchiveBackupPruningAndPalateRemoverTests(BaseSandboxTest):
    def test_post_activation_prunes_completed_app_backups_to_newest_two_and_skips_pending_foreign_symlinks(self):
        opt_dir = self.root / "opt"
        app_dir = opt_dir / "DemoApp"
        app_dir.mkdir(parents=True, exist_ok=True)
        (app_dir / "demo").write_text("live\n", encoding="utf-8")

        def make_backup(suffix: str, mtime: float, owner: str | None = "demo", pending: bool = False) -> Path:
            b = opt_dir / f"DemoApp.af-backup.{suffix}"
            (b / "app").mkdir(parents=True, exist_ok=True)
            (b / "app/file").write_text(suffix, encoding="utf-8")
            if owner is not None:
                (b / ".af-archive-owner").write_text(f"{owner}\n", encoding="utf-8")
            if pending:
                (b / ".af-archive-pending").write_text("", encoding="utf-8")
            os.utime(b, (mtime, mtime))
            return b

        b1 = make_backup("000001", 1000.0, owner="demo")
        b2 = make_backup("000002", 2000.0, owner="demo")
        b3 = make_backup("000003", 3000.0, owner="demo")
        b4 = make_backup("000004", 4000.0, owner="demo", pending=True)
        b_pending_old = make_backup("pend01", 500.0, owner="demo", pending=True)
        b_foreign = make_backup("forgn1", 400.0, owner="otherapp")
        symlink_target = self.root / "outside-target"
        symlink_target.mkdir(parents=True, exist_ok=True)
        b_symlink = opt_dir / "DemoApp.af-backup.sym001"
        b_symlink.symlink_to(symlink_target)

        script = self.root / "run-prune.sh"
        script.write_text(
            f"""#!/bin/bash
set -euo pipefail
export LOCK_DIR="{self.root}/install"
export LOGFILE="{self.root}/var/log/aetherflow/prune.log"
source "{self.common_sh}"
wait_for_service_ready() {{ return 0; }}
AF_ARCHIVE_DESTINATION="{app_dir}"
AF_ARCHIVE_UNIT="demo"
AF_ARCHIVE_BACKUP="{b4}"
finish_app_archive_update "demo" "8080" "/health"
write_lock "demo"
""",
            encoding="utf-8",
        )
        script.chmod(0o755)
        res = subprocess.run(
            ["bash", str(script)],
            env=self.base_env(),
            text=True,
            capture_output=True,
            timeout=20,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        # Newest 2 completed owned backups (b4 current + b3 previous) remain; b1 & b2 pruned
        self.assertTrue(b4.is_dir())
        self.assertFalse((b4 / ".af-archive-pending").exists())
        self.assertTrue(b3.is_dir())
        self.assertFalse(b2.exists(), "older completed backup b2 should have been pruned")
        self.assertFalse(b1.exists(), "oldest completed backup b1 should have been pruned")
        # Pending, foreign-owned, and symlink entries must stay untouched
        self.assertTrue(b_pending_old.is_dir())
        self.assertTrue(b_foreign.is_dir())
        self.assertTrue(b_symlink.is_symlink())
        self.assertTrue(symlink_target.is_dir())

        # Also verify replace_app_tree prunes unowned backups down to newest 2
        tree_app = opt_dir / "TreeApp"
        tree_app.mkdir(parents=True, exist_ok=True)
        (tree_app / "bin").write_text("v0", encoding="utf-8")
        t1 = opt_dir / "TreeApp.af-backup.aaa111"
        t2 = opt_dir / "TreeApp.af-backup.aaa222"
        t3 = opt_dir / "TreeApp.af-backup.aaa333"
        for idx, d in enumerate((t1, t2, t3), start=1):
            (d / "app").mkdir(parents=True, exist_ok=True)
            os.utime(d, (1000.0 * idx, 1000.0 * idx))
        staged = opt_dir / "TreeApp-staged"
        staged.mkdir(parents=True, exist_ok=True)
        (staged / "bin").write_text("v1", encoding="utf-8")
        script2 = self.root / "run-replace-tree.sh"
        script2.write_text(
            f"""#!/bin/bash
set -euo pipefail
export LOCK_DIR="{self.root}/install"
export LOGFILE="{self.root}/var/log/aetherflow/tree.log"
source "{self.common_sh}"
replace_app_tree "{staged}" "{tree_app}"
""",
            encoding="utf-8",
        )
        script2.chmod(0o755)
        res2 = subprocess.run(
            ["bash", str(script2)],
            env=self.base_env(),
            text=True,
            capture_output=True,
            timeout=20,
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        remaining_tree_backups = sorted(opt_dir.glob("TreeApp.af-backup.*"))
        self.assertEqual(len(remaining_tree_backups), 2, remaining_tree_backups)
        self.assertFalse(t1.exists())
        self.assertFalse(t2.exists())
        self.assertTrue(t3.is_dir())


if __name__ == "__main__":
    unittest.main()
