"""Update-channel (Nightly cryptographic provenance chain) installer tests for Notifiarr.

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

from tests.installer_test_helpers import (
    ROOT,
    find_unrebased_host_paths,
    read_common_sh_source,
    rebase_host_paths,
    shell_mock,
)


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
            "Key-Type: EDDSA\n"
            "Key-Curve: ed25519\n"
            "Key-Usage: sign\n"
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
        tmp = tempfile.TemporaryDirectory(prefix="af-notifiarr-chan-")
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        bin_dir = root / "bin"
        http_dir = root / "http"
        for rel in (
            "bin",
            "http",
            "install",
            "etc/Swizzin",
            "etc/notifiarr",
            "etc/systemd/system",
            "var/backups/aetherflow-recovery",
            "var/backups/tx-root",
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
        (root / "var").chmod(0o755)
        (root / "var/backups").chmod(0o755)
        (root / "var/backups/aetherflow-recovery").chmod(0o700)
        (root / "var/backups/tx-root").chmod(0o700)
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

        url_map = {
            "https://packagecloud.io/golift/unstable/gpgkey": str(http_dir / "gpgkey"),
            "https://packagecloud.io/golift/unstable/ubuntu/dists/focal/InRelease": str(http_dir / "InRelease"),
            "https://packagecloud.io/golift/unstable/ubuntu/dists/focal/main/binary-amd64/Packages.gz": str(http_dir / "Packages.gz"),
            "https://packagecloud.io/golift/unstable/ubuntu/pool/focal/main/n/notifiarr/notifiarr_0.10.2~3769_amd64.deb": str(deb_old_path),
            "https://packagecloud.io/golift/unstable/ubuntu/pool/focal/main/n/notifiarr/notifiarr_0.10.2~3770_amd64.deb": str(deb_new_path),
        }
        (root / "url-map").write_text("".join(f"{url} {path}\n" for url, path in url_map.items()), encoding="utf-8")

        # Install shims (note: gpg, gpgv, dpkg-deb, tar, gzip, sha256sum use REAL host binaries!)
        def write_shim(name, body):
            p = bin_dir / name
            p.write_text(body, encoding="utf-8")
            p.chmod(0o755)

        log_call = f'CALL_LOG="{root}/commands.jsonl"\nlog_call "${{0##*/}}" "$@"\n'
        write_shim(
            "curl",
            shell_mock(
                log_call
                + f"""
parse_curl_args "$@"
case $url in
    *127.0.0.1* | *localhost*) [ -z "$write_out" ] || printf 200; exit 0 ;;
esac
while read -r known path; do
    [ "$known" != "$url" ] || {{ send_body "$path"; exit; }}
done < "{root}/url-map"
echo "404 for $url" >&2
exit 22
"""
            ),
        )
        write_shim("apt-get", shell_mock(log_call))
        write_shim(
            "dpkg",
            """#!/bin/sh
[ "${1:-}" != --print-architecture ] || { echo amd64; exit 0; }
[ ! -x /usr/bin/dpkg ] || exec /usr/bin/dpkg "$@"
""",
        )
        # A unit is active while svc-active/<unit> exists.
        (root / "svc-active").mkdir()
        write_shim(
            "systemctl",
            f"""#!/bin/sh
command=${{1:-}} quiet= now= units= active=1
[ $# -eq 0 ] || shift
for arg; do
    case $arg in
        --quiet) quiet=1 ;;
        --now) now=1 ;;
        -*) ;;
        *) units="$units ${{arg%.service}}"; [ -e "{root}/svc-active/${{arg%.service}}" ] || active= ;;
    esac
done
[ -n "$units" ] || active=
[ -n "$active" ] && state=active substate=running pid=1 || state=inactive substate=dead pid=0
case $command in
    is-active)
        [ -n "$quiet" ] || echo "$state"
        [ -n "$active" ] || exit 3 ;;
    show)
        case "$*" in
            *LoadState*ActiveState* | *ActiveState*LoadState*)
                printf 'LoadState=loaded\\nActiveState=%s\\nMainPID=%s\\n' "$state" "$pid" ;;
            *LoadState*) echo loaded ;;
            *SubState*) echo "$substate" ;;
            *MainPID*) echo "$pid" ;;
            *) echo "$state" ;;
        esac ;;
    stop) for unit in $units; do /usr/bin/rm -f -- "{root}/svc-active/$unit"; done ;;
    start | restart | enable)
        [ "$command" != enable ] || [ -n "$now" ] || exit 0
        for unit in $units; do : > "{root}/svc-active/$unit"; done ;;
esac
""",
        )
        write_shim("id", "#!/bin/bash\nif [[ \"${1:-}\" == \"-u\" ]]; then echo 0; fi\nexit 0\n")
        for noop in ("chown", "useradd", "dpkg-query"):
            write_shim(noop, "#!/bin/bash\nexit 0\n")

        def rebase(text):
            return rebase_host_paths(text, root)

        common_sh = root / "packages/common.sh"
        common_sh.parent.mkdir(parents=True, exist_ok=True)
        common_src = rebase(read_common_sh_source())
        common_src = common_src.replace(
            f'export PATH="{root}/usr/local/nodejs/bin:',
            f'export PATH="{bin_dir}:{root}/usr/local/nodejs/bin:',
            1,
        )
        common_sh.write_text(common_src, encoding="utf-8")

        raw = (ROOT / "packages/package/install/installpackage-notifiarr").read_text(encoding="utf-8")
        rebased = rebase(raw)
        self.assertEqual(find_unrebased_host_paths(rebased, root), [])
        script_path = root / "packages/package/install/installpackage-notifiarr"
        script_path.parent.mkdir(parents=True, exist_ok=True)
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
            k: v
            for k, v in os.environ.items()
            if not k.startswith(("AF_", "AETHERFLOW_"))
            and k not in ("LOCK_DIR", "LOGFILE", "TEST_ROOT")
        }
        env.update(
            {
                "PATH": f"{root / 'bin'}:/usr/bin:/bin",
                "AF_TRANSACTION_ROOT": str(root / "var/backups/tx-root"),
                "AF_RECOVERY_ROOT": str(root / "var/backups/aetherflow-recovery"),
                "AF_JOB_SCRATCH_ROOT": str(root / "tmp/scratch"),
                "AF_TRUSTED_KEY_SHA256": self.pubkey_sha256,
                "AF_FIXTURE_ROOT": str(root),
                "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
                "AETHERFLOW_FS_ROOT": str(root),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "TEST_ROOT": str(root),
                "LOCK_DIR": str(root / "install"),
                "MASTER_USER": "admin",
                "MASTER_PASS": "test-pass-1234",
                "DEBIAN_FRONTEND": "noninteractive",
            }
        )
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            ["bash", str(script_path)],
            env=env,
            text=True,
            capture_output=True,
            timeout=120,
        )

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
        cmds = [json.loads(l) for l in (root / "commands.jsonl").read_text().splitlines() if l.strip()]
        apt_install = [c for c in cmds if c[:2] == ["apt-get", "install"]][-1]
        self.assertIn("gpgv", apt_install)
        self.assertIn("gnupg", apt_install)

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
