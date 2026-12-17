"""Update-channel (Stable / Nightly) installer tests for Notifiarr.

Exercises the real cryptographic verification chain for nightly:
pinned Packagecloud GPG key -> gpg --dearmor -> gpgv InRelease -> Packages.gz SHA-256
-> .deb SHA-256 -> dpkg-deb metadata check -> safe binary extraction to /usr/local/bin/notifiarr.
"""

import gzip
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from tests.installer_test_helpers import ROOT, read_common_sh_source, replace_paths_once


@unittest.skipUnless(
    shutil.which("gpg") and shutil.which("gpgv") and shutil.which("dpkg-deb"),
    "gpg, gpgv, and dpkg-deb are required",
)
class NotifiarrUpdateChannelTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls._gpg_tmp = tempfile.TemporaryDirectory(prefix="af-notifiarr-gpg-")
        cls.gpg_home = Path(cls._gpg_tmp.name) / "gnupg"
        cls.gpg_home.mkdir(mode=0o700)
        batch = (
            "%no-protection\n"
            "Key-Type: RSA\n"
            "Key-Length: 2048\n"
            "Name-Real: Synthetic Packagecloud Test\n"
            "Name-Email: test@example.invalid\n"
            "Expire-Date: 0\n"
            "%commit\n"
        )
        subprocess.run(
            ["gpg", "--homedir", str(cls.gpg_home), "--batch", "--gen-key"],
            input=batch,
            text=True,
            check=True,
            capture_output=True,
        )
        pub = subprocess.run(
            ["gpg", "--homedir", str(cls.gpg_home), "--armor", "--export"],
            check=True,
            capture_output=True,
        )
        cls.pubkey_armored = pub.stdout
        cls.pubkey_sha256 = hashlib.sha256(cls.pubkey_armored).hexdigest()

    @classmethod
    def tearDownClass(cls):
        cls._gpg_tmp.cleanup()

    @classmethod
    def _clearsign(cls, payload: bytes) -> bytes:
        res = subprocess.run(
            ["gpg", "--homedir", str(cls.gpg_home), "--batch", "--yes", "--clearsign"],
            input=payload,
            check=True,
            capture_output=True,
        )
        return res.stdout

    def _build_notifiarr_deb(self, dest: Path, version: str, arch="amd64", pkg_name="notifiarr") -> bytes:
        with tempfile.TemporaryDirectory(prefix="af-notifiarr-deb-") as td:
            stage = Path(td) / "pkg"
            (stage / "DEBIAN").mkdir(parents=True)
            (stage / "usr/bin").mkdir(parents=True)
            (stage / "DEBIAN/control").write_text(
                f"Package: {pkg_name}\n"
                f"Version: {version}\n"
                f"Architecture: {arch}\n"
                "Maintainer: Test <test@example.invalid>\n"
                "Description: Synthetic notifiarr test package\n",
                encoding="utf-8",
            )
            binary = stage / "usr/bin/notifiarr"
            binary.write_text(
                f"#!/bin/bash\nprintf 'notifiarr %s\\n' '{version.replace('~', '-')}'\n",
                encoding="utf-8",
            )
            binary.chmod(0o755)
            subprocess.run(["dpkg-deb", "--build", str(stage), str(dest)], check=True, capture_output=True)
            return dest.read_bytes()

    def _setup_fixture(
        self,
        *,
        tamper_key=False,
        tamper_inrelease_sig=False,
        tamper_packages_gz=False,
        tamper_deb=False,
        omit_deb_sha256=False,
        extra_unsigned_after_inrelease=False,
    ):
        tmp = tempfile.TemporaryDirectory(prefix="af-notifiarr-chan-", dir="/var/tmp")
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        bin_dir = root / "bin"
        http_dir = root / "http"
        for rel in (
            "bin",
            "http",
            "install",
            "etc/notifiarr",
            "etc/systemd/system",
            "var/lib/notifiarr",
            "var/log/notifiarr",
            "var/log/aetherflow",
            "var/lib/aetherflow",
            "var/lib/sonarr",
            "var/lib/radarr",
            "var/lib/lidarr",
            "var/lib/readarr",
            "var/lib/prowlarr",
            "usr/local/bin",
            "tmp/tx-root",
            "tmp/scratch",
        ):
            (root / rel).mkdir(parents=True, exist_ok=True)
        (root / "tmp/tx-root").chmod(0o700)

        # Build two real .deb packages (older + newer)
        deb_old_path = http_dir / "notifiarr_0.10.2~3769_amd64.deb"
        deb_new_path = http_dir / "notifiarr_0.10.2~3770_amd64.deb"
        deb_old_bytes = self._build_notifiarr_deb(deb_old_path, "0.10.2~3769")
        deb_new_bytes = self._build_notifiarr_deb(deb_new_path, "0.10.2~3770")
        deb_old_sha = hashlib.sha256(deb_old_bytes).hexdigest()
        deb_new_sha = hashlib.sha256(deb_new_bytes).hexdigest()

        if tamper_deb:
            deb_new_path.write_bytes(deb_new_bytes + b"TAMPERED")

        # Build Packages.gz (intentionally unsorted: 3770 before 3769 and 3658)
        sha_line_new = "" if omit_deb_sha256 else f"SHA256: {deb_new_sha}\n"
        sha_line_old = "" if omit_deb_sha256 else f"SHA256: {deb_old_sha}\n"
        packages_text = (
            "Package: notifiarr\n"
            "Architecture: amd64\n"
            "Version: 0.10.2~3769\n"
            "Filename: pool/focal/main/n/notifiarr/notifiarr_0.10.2~3769_amd64.deb\n"
            f"{sha_line_old}\n"
            "Package: notifiarr\n"
            "Architecture: amd64\n"
            "Version: 0.10.2~3770\n"
            "Filename: pool/focal/main/n/notifiarr/notifiarr_0.10.2~3770_amd64.deb\n"
            f"{sha_line_new}"
        )
        packages_gz = gzip.compress(packages_text.encode("utf-8"))
        packages_gz_sha = hashlib.sha256(packages_gz).hexdigest()
        served_packages_gz = (packages_gz + b"BAD") if tamper_packages_gz else packages_gz
        (http_dir / "Packages.gz").write_bytes(served_packages_gz)

        release_body = (
            "Origin: packagecloud.io/golift/unstable\n"
            "Suite: focal\n"
            "Components: main\n"
            "Architectures: amd64 arm64 armhf i386\n"
            "SHA256:\n"
            f" {packages_gz_sha} {len(packages_gz)} main/binary-amd64/Packages.gz\n"
        ).encode("utf-8")
        inrelease = self._clearsign(release_body)
        if tamper_inrelease_sig:
            inrelease = inrelease.replace(b"Suite: focal", b"Suite: evilf")
        if extra_unsigned_after_inrelease:
            inrelease = inrelease + b"\nSHA256:\n " + (b"0" * 64) + b" 1 main/binary-amd64/Packages\n"
        (http_dir / "InRelease").write_bytes(inrelease)

        key_served = (self.pubkey_armored + b"CORRUPT") if tamper_key else self.pubkey_armored
        (http_dir / "gpgkey").write_bytes(key_served)

        # Also prepare stable GitHub release artifact
        stable_bin = b"#!/bin/bash\nprintf 'notifiarr 0.10.1-3767\\n'\n"
        stable_gz = gzip.compress(stable_bin)
        stable_gz_sha = hashlib.sha256(stable_gz).hexdigest()
        (http_dir / "notifiarr.amd64.linux.gz").write_bytes(stable_gz)
        release_json = {
            "tag_name": "v0.10.1",
            "assets": [
                {
                    "name": "notifiarr.amd64.linux.gz",
                    "browser_download_url": "https://github.com/Notifiarr/notifiarr/releases/download/v0.10.1/notifiarr.amd64.linux.gz",
                    "digest": f"sha256:{stable_gz_sha}",
                }
            ],
        }
        (http_dir / "release-stable.json").write_text(json.dumps(release_json), encoding="utf-8")

        url_map = {
            "https://packagecloud.io/golift/unstable/gpgkey": str(http_dir / "gpgkey"),
            "https://packagecloud.io/golift/unstable/ubuntu/dists/focal/InRelease": str(http_dir / "InRelease"),
            "https://packagecloud.io/golift/unstable/ubuntu/dists/focal/main/binary-amd64/Packages.gz": str(http_dir / "Packages.gz"),
            "https://packagecloud.io/golift/unstable/ubuntu/pool/focal/main/n/notifiarr/notifiarr_0.10.2~3769_amd64.deb": str(deb_old_path),
            "https://packagecloud.io/golift/unstable/ubuntu/pool/focal/main/n/notifiarr/notifiarr_0.10.2~3770_amd64.deb": str(deb_new_path),
            "https://api.github.com/repos/Notifiarr/notifiarr/releases/latest": str(http_dir / "release-stable.json"),
            "https://api.github.com/repos/Notifiarr/notifiarr/releases/tags/v0.10.1": str(http_dir / "release-stable.json"),
            "https://github.com/Notifiarr/notifiarr/releases/download/v0.10.1/notifiarr.amd64.linux.gz": str(http_dir / "notifiarr.amd64.linux.gz"),
        }
        (root / "url-map.json").write_text(json.dumps(url_map), encoding="utf-8")

        # Install shims (note: gpg, gpgv, dpkg-deb, tar, gzip, sha256sum use REAL host binaries!)
        def write_shim(name, body):
            p = bin_dir / name
            p.write_text(body, encoding="utf-8")
            p.chmod(0o755)

        write_shim(
            "curl",
            f"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
url_map = json.loads(Path("{root}/url-map.json").read_text())
url = next((a for a in reversed(args) if a.startswith("http://") or a.startswith("https://")), "")
with Path("{root}/commands.jsonl").open("a") as fh:
    fh.write(json.dumps(["curl", *args]) + "\\n")
if "127.0.0.1" in url or "localhost" in url:
    if "-w" in args:
        sys.stdout.write("200")
    sys.exit(0)
if url not in url_map:
    sys.stderr.write(f"404 for {{url}}\\n")
    sys.exit(22)
data = Path(url_map[url]).read_bytes()
if "-o" in args:
    out = Path(args[args.index("-o") + 1])
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(data)
else:
    sys.stdout.buffer.write(data)
sys.exit(0)
""",
        )
        write_shim(
            "apt-get",
            f"""#!/usr/bin/env python3
import json, sys
from pathlib import Path
with Path("{root}/commands.jsonl").open("a") as fh:
    fh.write(json.dumps(["apt-get", *sys.argv[1:]]) + "\\n")
sys.exit(0)
""",
        )
        write_shim(
            "dpkg",
            """#!/usr/bin/env python3
import os, subprocess, sys
if len(sys.argv) >= 2 and sys.argv[1] == "--print-architecture":
    print("amd64")
    sys.exit(0)
if os.path.exists("/usr/bin/dpkg"):
    sys.exit(subprocess.run(["/usr/bin/dpkg", *sys.argv[1:]]).returncode)
sys.exit(0)
""",
        )
        write_shim(
            "systemctl",
            f"""#!/usr/bin/env python3
import json, sys
from pathlib import Path
svc_path = Path("{root}/svc-state.json")
svc = json.loads(svc_path.read_text()) if svc_path.exists() else {{}}
args = sys.argv[1:]
cmd = args[0] if args else ""
units = [a.removesuffix(".service") for a in args[1:] if not a.startswith("-") and a != "--"]
if cmd == "is-active":
    active = bool(units) and all(svc.get(u, False) for u in units)
    if "--quiet" not in args:
        print("active" if active else "inactive")
    sys.exit(0 if active else 3)
if cmd == "show":
    active = bool(units) and all(svc.get(u, False) for u in units)
    joined = " ".join(args)
    if "LoadState" in joined and "ActiveState" in joined:
        print("LoadState=loaded")
        print("ActiveState=" + ("active" if active else "inactive"))
        print("MainPID=" + ("1" if active else "0"))
    elif "LoadState" in joined:
        print("loaded")
    elif "SubState" in joined:
        print("running" if active else "dead")
    elif "MainPID" in joined:
        print("1" if active else "0")
    else:
        print("active" if active else "inactive")
    sys.exit(0)
if cmd == "stop":
    for u in units:
        svc[u] = False
    svc_path.write_text(json.dumps(svc))
    sys.exit(0)
if cmd in ("restart", "start") or (cmd == "enable" and "--now" in args):
    for u in units:
        svc[u] = True
    svc_path.write_text(json.dumps(svc))
    sys.exit(0)
sys.exit(0)
""",
        )
        write_shim("id", "#!/bin/bash\nif [[ \"${1:-}\" == \"-u\" ]]; then echo 0; fi\nexit 0\n")
        for noop in ("chown", "useradd", "dpkg-query"):
            write_shim(noop, "#!/bin/bash\nexit 0\n")

        def rebase(text):
            replacements = {
                "/etc/notifiarr": f"{root}/etc/notifiarr",
                "/var/lib/notifiarr": f"{root}/var/lib/notifiarr",
                "/var/log/notifiarr": f"{root}/var/log/notifiarr",
                "/var/log/aetherflow": f"{root}/var/log/aetherflow",
                "/var/lib/aetherflow": f"{root}/var/lib/aetherflow",
                "/var/lib/sonarr": f"{root}/var/lib/sonarr",
                "/var/lib/radarr": f"{root}/var/lib/radarr",
                "/var/lib/lidarr": f"{root}/var/lib/lidarr",
                "/var/lib/readarr": f"{root}/var/lib/readarr",
                "/var/lib/prowlarr": f"{root}/var/lib/prowlarr",
                "/usr/local/bin/notifiarr": f"{root}/usr/local/bin/notifiarr",
                "/etc/systemd/system/notifiarr.service": f"{root}/etc/systemd/system/notifiarr.service",
                "/etc/systemd/system": f"{root}/etc/systemd/system",
                "/install": f"{root}/install",
            }
            return replace_paths_once(text, replacements)

        common_sh = root / "packages/common.sh"
        common_sh.parent.mkdir(parents=True, exist_ok=True)
        common_src = rebase(read_common_sh_source())
        common_src = common_src.replace(
            'export PATH="/usr/local/nodejs/bin:',
            f'export PATH="{bin_dir}:/usr/local/nodejs/bin:',
            1,
        )
        common_sh.write_text(common_src, encoding="utf-8")

        raw = (ROOT / "packages/package/install/installpackage-notifiarr").read_text(encoding="utf-8")
        rebased = rebase(raw)
        script_path = root / "packages/package/install/installpackage-notifiarr"
        script_path.parent.mkdir(parents=True, exist_ok=True)
        # Provide a lightweight sync_servarr_toml_config fallback if python3-tomlkit is absent on test host.
        inject = r"""
require_root() { :; }
wait_for_service_ready() { :; }
if ! python3 -c 'import tomlkit' >/dev/null 2>&1; then
    sync_servarr_toml_config() {
        local conf="$2" port="$3" log_dir="$4"
        if [[ ! -s "$conf" ]]; then
            cat > "$conf" <<TOMLEOF
# Notifiarr configuration
api_key = ""
bind_addr = "127.0.0.1:${port}"
ui_password = ""
urlbase = "/"
quiet = false
log_file = "${log_dir}/app.log"
http_log = "${log_dir}/http.log"
TOMLEOF
        fi
    }
fi
"""
        rebased = rebased.replace("\nrequire_root\n", "\n" + inject + "\nrequire_root\n", 1)
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)
        return root, script_path

    def _run(self, root: Path, script_path: Path, extra_env=None):
        env = {
            **os.environ,
            "PATH": f"{root / 'bin'}:/usr/bin:/bin",
            "AF_TRANSACTION_ROOT": str(root / "tmp/tx-root"),
            "AF_JOB_SCRATCH_ROOT": str(root / "tmp/scratch"),
            "AF_TRUSTED_KEY_SHA256": self.pubkey_sha256,
            "MASTER_USER": "admin",
            "MASTER_PASS": "test-pass-1234",
            "DEBIAN_FRONTEND": "noninteractive",
        }
        for key in ("AF_TARGET_VERSION", "AF_ALLOW_DOWNGRADE", "AF_UPDATE_CHANNEL", "AF_CHANNEL_SWITCH", "AF_VERSION_SCHEME"):
            env.pop(key, None)
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            ["bash", str(script_path)],
            env=env,
            text=True,
            capture_output=True,
            timeout=30,
        )

    def test_stable_behaviour_unchanged_and_disables_auto_update(self):
        root, script_path = self._setup_fixture()
        res = self._run(root, script_path)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        bin_path = root / "usr/local/bin/notifiarr"
        self.assertTrue(bin_path.is_file())
        out = subprocess.run([str(bin_path), "-v"], text=True, capture_output=True, check=True)
        self.assertIn("0.10.1-3767", out.stdout)
        self.assertEqual((root / "etc/notifiarr/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")
        conf = (root / "etc/notifiarr/notifiarr.conf").read_text(encoding="utf-8")
        self.assertIn('auto_update = "off"', conf)

    def test_nightly_with_target_version_verifies_full_chain_and_keeps_usr_local_bin(self):
        root, script_path = self._setup_fixture()
        res = self._run(
            root,
            script_path,
            extra_env={
                "AF_UPDATE_CHANNEL": "nightly",
                "AF_TARGET_VERSION": "0.10.2~3769",
                "AF_VERSION_SCHEME": "debian",
            },
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        bin_path = root / "usr/local/bin/notifiarr"
        self.assertTrue(bin_path.is_file())
        out = subprocess.run([str(bin_path), "-v"], text=True, capture_output=True, check=True)
        self.assertIn("0.10.2-3769", out.stdout)
        self.assertEqual((root / "etc/notifiarr/.af-version").read_text(encoding="utf-8").strip(), "0.10.2~3769")
        conf = (root / "etc/notifiarr/notifiarr.conf").read_text(encoding="utf-8")
        self.assertIn('auto_update = "off"', conf)
        # Ensure we installed gnupg and gpgv prerequisites on nightly
        cmds = [json.loads(l) for l in (root / "commands.jsonl").read_text().splitlines() if l.strip()]
        apt_install = [c for c in cmds if c[:2] == ["apt-get", "install"]][-1]
        self.assertIn("gpgv", apt_install)
        self.assertIn("gnupg", apt_install)

    def test_nightly_without_target_version_picks_highest_debian_version(self):
        root, script_path = self._setup_fixture()
        res = self._run(
            root,
            script_path,
            extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "debian"},
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        bin_path = root / "usr/local/bin/notifiarr"
        out = subprocess.run([str(bin_path), "-v"], text=True, capture_output=True, check=True)
        self.assertIn("0.10.2-3770", out.stdout)
        self.assertEqual((root / "etc/notifiarr/.af-version").read_text(encoding="utf-8").strip(), "0.10.2~3770")

    def test_channel_switch_receipt_nightly_to_stable(self):
        root, script_path = self._setup_fixture()
        r1 = self._run(
            root,
            script_path,
            extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "debian"},
        )
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual((root / "etc/notifiarr/.af-version").read_text(encoding="utf-8").strip(), "0.10.2~3770")

        # Returning to older stable 0.10.1 without AF_CHANNEL_SWITCH=1 is refused
        blocked = self._run(
            root,
            script_path,
            extra_env={
                "AF_UPDATE_CHANNEL": "stable",
                "AF_TARGET_VERSION": "0.10.1",
                "AF_VERSION_SCHEME": "debian",
            },
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertEqual((root / "etc/notifiarr/.af-version").read_text(encoding="utf-8").strip(), "0.10.2~3770")

        # With AF_CHANNEL_SWITCH=1, returning to stable 0.10.1 succeeds
        switched = self._run(
            root,
            script_path,
            extra_env={
                "AF_UPDATE_CHANNEL": "stable",
                "AF_TARGET_VERSION": "0.10.1",
                "AF_VERSION_SCHEME": "debian",
                "AF_CHANNEL_SWITCH": "1",
            },
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual((root / "etc/notifiarr/.af-version").read_text(encoding="utf-8").strip(), "0.10.1")

    def test_fail_closed_on_tampered_key_sig_packages_deb_missing_digest_and_bad_version(self):
        for label, kwargs in (
            ("tampered_key", {"tamper_key": True}),
            ("tampered_inrelease_sig", {"tamper_inrelease_sig": True}),
            ("tampered_packages_gz", {"tamper_packages_gz": True}),
            ("tampered_deb", {"tamper_deb": True}),
            ("omit_deb_sha256", {"omit_deb_sha256": True}),
        ):
            with self.subTest(case=label):
                root, script_path = self._setup_fixture(**kwargs)
                res = self._run(
                    root,
                    script_path,
                    extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "debian"},
                )
                self.assertNotEqual(res.returncode, 0, f"{label} should fail closed")
                self.assertFalse((root / "etc/notifiarr/.af-version").exists())

        # Trailing unsigned text outside PGP signature must be ignored (verified signed payload still works)
        root_ok, script_ok = self._setup_fixture(extra_unsigned_after_inrelease=True)
        res_ok = self._run(
            root_ok,
            script_ok,
            extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "debian"},
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)

        # Bad target version and missing target version fail closed
        root, script_path = self._setup_fixture()
        for bad_target in ("0.10.2~3770;evil", "0.99.9~9999"):
            res = self._run(
                root,
                script_path,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_TARGET_VERSION": bad_target},
            )
            self.assertNotEqual(res.returncode, 0)

        res_chan = self._run(root, script_path, extra_env={"AF_UPDATE_CHANNEL": "canary"})
        self.assertNotEqual(res_chan.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", res_chan.stderr)


if __name__ == "__main__":
    unittest.main()
