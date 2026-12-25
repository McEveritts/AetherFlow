#!/usr/bin/env python3
"""McVNC, KasmVNC and noVNC: root stays out of the desktop's home, and removal ends what the desktop left running."""

from __future__ import annotations

import shlex
import shutil
import stat
import subprocess
import unittest

from test_tailremote_installer import STUBS, FakeHost


class McvncHost(FakeHost):
    app = "mcvnc"
    stubs = STUBS + r'''
git_stage_exact_revision() { mkdir -p "$2"; AF_STAGED_GIT_VERSION="v$(<"$FAKE_ROOT/state/version")"; }
cargo() { mkdir -p "${TMP_DIR}/src/target/release"; echo binary > "${TMP_DIR}/src/target/release/mcvnc"; }
'''

    def release(self, version, **_):
        self.write("state/version", version)


class KasmvncHost(FakeHost):
    app = "kasmvnc"
    repo = "kasmtech/KasmVNC"
    package_name = "kasmvncserver"
    asset_name = "kasmvncserver_debian_trixie_{version}_{arch}.deb"

    def __init__(self, test):
        super().__init__(test)
        self.write("usr/bin/kasmvncpasswd", f"""#!/bin/sh
echo "$*" >> {self.root}/state/passwd-arguments
read -r password
for file; do :; done
echo "admin:$(echo "$password" | sha256sum | cut -c1-32):ow" > "$file"
""")
        self.path("usr/bin/kasmvncpasswd").chmod(0o755)


class NovncHost(FakeHost):
    app = "novnc"
    unit = "novnc"

    def __init__(self, test):
        super().__init__(test)
        self.write("bin/vncpasswd", """#!/bin/sh
[ ! -e "$FAKE_ROOT/state/at-vncpasswd" ] || . "$FAKE_ROOT/state/at-vncpasswd"
read -r password
echo "for vnc: $password"
""")
        self.path("bin/vncpasswd").chmod(0o755)

    @property
    def password(self):
        return self.path("etc/novnc/aetherflow-password").read_text().strip()


class DesktopInstallerTests(unittest.TestCase):
    def installed(self, host_class):
        host = host_class(self)
        host.path("opt").mkdir()
        host.path("usr/local/bin").mkdir(parents=True)
        host.write("state/http_code", "200\n")
        host.release("1.4.0")
        self.ok(self.run_host(host))
        return host

    def run_host(self, host, action="install", **extra):
        return host.run(action, HOME=str(host.root), AF_APP_PORT=str(host.port), AF_ALLOW_TMPFS_SCRATCH="1", **extra)

    def ok(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def outside(self, host):
        target = host.path("etc/somewhere")
        target.mkdir(mode=0o755)
        return target

    def assert_untouched(self, host, target):
        self.assertEqual(stat.S_IMODE(target.stat().st_mode), 0o755)
        self.assertEqual(list(target.iterdir()), [])
        # The fakes drop ownership options, so check that root never names a target in the home.
        home = f"{host.root}/var/lib/{host.app}/"
        self.assertEqual([call for name in ("install", "chown") for call in host.calls(name)
                          if call[-1].startswith(home)], [])

    def test_mcvnc_update_as_root_never_follows_a_link_from_the_home(self):
        host = self.installed(McvncHost)
        target = self.outside(host)
        home = host.path("var/lib/mcvnc")
        folders = (home / ".local/share/mcvnc", home / "runtime")
        for folder in folders:
            shutil.rmtree(folder, ignore_errors=True)
            folder.parent.mkdir(parents=True, exist_ok=True)
            folder.symlink_to(target)
        host.release("1.5.0")
        self.ok(self.run_host(host, "update"))
        self.assertEqual((home / ".af-version").read_text().strip(), "1.5.0")
        self.assert_untouched(host, target)

        # The service makes both folders itself, as its own account.
        for folder in folders:
            folder.unlink()
        unit = host.path("etc/systemd/system/af-mcvnc.service").read_text()
        prepare = next(line for line in unit.splitlines() if line.startswith("ExecStartPre=/"))
        subprocess.run(shlex.split(prepare.removeprefix(f"ExecStartPre={host.root}")), check=True)
        self.assertEqual([stat.S_IMODE(folder.stat().st_mode) for folder in folders], [0o700, 0o700])

    def test_kasmvnc_update_as_root_never_follows_a_link_swapped_in_after_the_check(self):
        host = self.installed(KasmvncHost)
        vnc = host.path("var/lib/kasmvnc/.vnc")
        before = {path.name: path.read_bytes() for path in vnc.iterdir()}
        target = self.outside(host)
        # What a program in the desktop could do right after root has checked and set up the home.
        host.write("state/after-install", f"""for word; do :; done
if [ "$word" = "{vnc.parent}" ]; then
    mv "{vnc}" "{vnc}.old"
    ln -s "{target}" "{vnc}"
fi
""")
        result = self.run_host(host, "update")
        self.assert_untouched(host, target)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(vnc.is_symlink())
        self.assertEqual({path.name: path.read_bytes() for path in vnc.iterdir()}, before)

    def test_kasmvnc_update_keeps_password_certificate_settings_and_startup_file(self):
        host = self.installed(KasmvncHost)
        password = host.path("etc/kasmvnc/aetherflow-password").read_text().strip()
        home = host.path("var/lib/kasmvnc")
        files = {name: home / name for name in (
            ".kasmpasswd", ".vnc/aetherflow-cert.pem", ".vnc/aetherflow-key.pem", ".vnc/xstartup")}
        self.assertEqual([stat.S_IMODE(path.stat().st_mode) for path in files.values()], [0o600, 0o600, 0o600, 0o755])
        self.assertIn("BEGIN CERTIFICATE", files[".vnc/aetherflow-cert.pem"].read_text())
        files[".kasmpasswd"].write_text("admin:changed-by-the-user:ow\n")
        files[".vnc/xstartup"].write_text("#!/bin/sh\nexec i3\n")
        settings = home / ".vnc/kasmvnc.yaml"
        settings.write_text(settings.read_text() + "logging:\n  level: 100\n")
        before = {name: path.read_bytes() for name, path in files.items()}
        host.release("1.5.0")
        self.ok(self.run_host(host, "update"))
        self.assertEqual(host.package("kasmvncserver"), ("installed", "1.5.0"))
        self.assertEqual({name: path.read_bytes() for name, path in files.items()}, before)
        self.assertIn("logging:\n  level: 100\n", settings.read_text())
        self.assertIn(f"websocket_port: {host.port}\n", settings.read_text())
        self.assertNotIn(password, host.path("state/passwd-arguments").read_text())
        self.assertNotIn(password, host.path("var/log/aetherflow/install-kasmvnc.log").read_text())

    def test_novnc_gets_its_own_password_and_an_update_keeps_the_one_in_use(self):
        host = self.installed(NovncHost)
        home, password = host.path("var/lib/novnc/.vnc"), host.password
        self.assertEqual(len(password), 8)
        self.assertEqual((home / "passwd").read_text(), f"for vnc: {password}\n")
        self.assertEqual([stat.S_IMODE(path.stat().st_mode) for path in (
            home / "passwd", home / "xstartup", host.path("etc/novnc/aetherflow-password"))], [0o600, 0o755, 0o600])

        # An install from before: the shared password, and no file with a password for the admin.
        host.path("etc/novnc/aetherflow-password").unlink()
        (home / "passwd").write_text("for vnc: shared\n")
        (home / "xstartup").write_text("#!/bin/sh\nexec i3\n")
        result = self.run_host(host, "update")
        self.ok(result)
        self.assertEqual((home / "passwd").read_text(), "for vnc: shared\n")
        self.assertEqual((home / "xstartup").read_text(), "#!/bin/sh\nexec i3\n")
        self.assertFalse(host.path("etc/novnc/aetherflow-password").exists())
        self.assertNotIn("password", result.stdout)

    def test_novnc_update_as_root_never_follows_a_link_swapped_in_after_the_check(self):
        host = self.installed(NovncHost)
        # The installer writes both files again, and the folder changes while it makes the first one.
        vnc = host.path("var/lib/novnc/.vnc")
        for name in ("passwd", "xstartup"):
            (vnc / name).unlink()
        target = self.outside(host)
        (target / "passwd").touch(mode=0o644)
        host.write("state/at-vncpasswd", f"""mv "{vnc}" "{vnc}.old"
ln -s "{target}" "{vnc}"
""")
        result = self.run_host(host, "update")
        self.assertEqual([(path.name, stat.S_IMODE(path.stat().st_mode), path.read_text()) for path in target.iterdir()],
                         [("passwd", 0o644, "")])
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(list(vnc.iterdir()), [])
        self.assertFalse(vnc.is_symlink())

    def test_removal_ends_what_the_desktop_left_running(self):
        for host_class in (McvncHost, KasmvncHost, NovncHost):
            for delete_data in ("false", "true"):
                with self.subTest(app=host_class.app, delete_data=delete_data):
                    host = self.installed(host_class)
                    account = host.unit or f"af-{host.app}"
                    host.flag("leftover")
                    self.ok(self.run_host(host, "remove", DELETE_DATA=delete_data))
                    self.assertFalse(host.path("state/leftover").exists())
                    self.assertEqual(host.calls("loginctl"), [["loginctl", "disable-linger", account]])
                    self.assertEqual(host.path(f"state/accounts/{account}").exists(), delete_data == "false")
                    self.assertEqual(host.path(f"var/lib/{host.app}").exists(), delete_data == "false")

    def test_removal_leaves_an_account_that_is_not_the_apps_alone(self):
        host = self.installed(NovncHost)
        host.write("state/accounts/novnc", "/home/novnc\n")
        host.flag("leftover")
        self.ok(self.run_host(host, "remove"))
        self.assertTrue(host.path("state/leftover").exists())


if __name__ == "__main__":
    unittest.main()
