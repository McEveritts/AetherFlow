#!/usr/bin/env python3
"""Focused OCI whiteout, hostile-layer rejection, setuid stripping, and tarball cross-check tests for Kiwix."""
import hashlib
import io
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source, shell_mock

_REWRITE_PREFIXES = (
    "/usr/local", "/opt", "/var", "/etc", "/mnt", "/install", "/run", "/home", "/root",
)
_REWRITE_PATTERN = re.compile(
    r"(?<![\w/.-])(" + "|".join(re.escape(p) for p in _REWRITE_PREFIXES) + r")(?=/|[^\w.-]|$)"
)
_COMMON_HELPERS_CACHE = None
_INSTALL_SOURCE_CACHE = None


def _get_common_helpers_raw():
    global _COMMON_HELPERS_CACHE
    if _COMMON_HELPERS_CACHE is None:
        source = read_common_sh_source()
        names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        _COMMON_HELPERS_CACHE = common_functions(*(n for n in names if n != "seed_jellyfin_master_user"))
    return _COMMON_HELPERS_CACHE


def _get_install_source():
    global _INSTALL_SOURCE_CACHE
    if _INSTALL_SOURCE_CACHE is None:
        _INSTALL_SOURCE_CACHE = (ROOT / "packages/package/install/installpackage-kiwix").read_text()
    return _INSTALL_SOURCE_CACHE


# An install makes about a dozen of these calls, most of them curl, so they are shell, not Python.
# The fixture writes every response body to http/ first; see KiwixFixture.write_http_responses.
MOCK_HOST_CMD = shell_mock(r"""
root=${TEST_ROOT:-__TEST_ROOT__}
command=${0##*/}
for last; do :; done
case $command in
    useradd) : > "$root/users/$last" ;;
    userdel) /usr/bin/rm -f -- "$root/users/$last" ;;
    apt-get | chown | usermod | groupdel | sleep) ;;
    id) [ -n "${last:-}" ] && [ -e "$root/users/$last" ] || exit 1; echo 999 ;;
    getent)
        case ${1:-} in passwd | group) ;; *) exit 2 ;; esac
        [ -n "${2:-}" ] && [ -e "$root/users/$2" ] || exit 2
        echo "$2:x:999:999::/var/lib/kiwix:/usr/sbin/nologin" ;;
    dpkg)
        case " $* " in
            *' --compare-versions '*) compare_versions "$@" ;;
            *' --print-architecture '*) IFS= read -r arch < "$root/http/arch"; echo "$arch" ;;
        esac ;;
    mountpoint) exit 32 ;;
    install)
        # Keep everything except -o OWNER and -g GROUP, which need root.
        count=$# skip=
        for arg; do
            if [ -n "$skip" ]; then skip=
            else case $arg in -o | -g) skip=1 ;; *) set -- "$@" "$arg" ;; esac
            fi
        done
        shift "$count"
        exec /usr/bin/install "$@" ;;
    systemctl)
        action=${1:-} quiet= now= unit=
        [ $# -eq 0 ] || shift
        for arg; do
            case $arg in
                --quiet) quiet=1 ;;
                --now) now=1 ;;
                -*) ;;
                *) unit=${unit:-$arg} ;;
            esac
        done
        active=$root/systemd-state/${unit%.service}.active enabled=$root/systemd-state/${unit%.service}.enabled
        [ -e "$active" ] && state=active pid=4321 || state=inactive pid=0
        [ -e "$enabled" ] && file_state=enabled || file_state=disabled
        case $action in
            is-active)
                [ -n "$quiet" ] || echo "$state"
                [ "$state" = active ] || exit 3 ;;
            is-enabled)
                [ -n "$quiet" ] || echo "$file_state"
                [ "$file_state" = enabled ] || exit 1 ;;
            show)
                printf 'LoadState=loaded\nActiveState=%s\nMainPID=%s\nUnitFileState=%s\n' "$state" "$pid" "$file_state" ;;
            enable) : > "$enabled"; [ -z "$now" ] || : > "$active" ;;
            disable) /usr/bin/rm -f -- "$enabled" ;;
            start | restart) : > "$active" ;;
            stop) /usr/bin/rm -f -- "$active" ;;
        esac ;;
    curl)
        parse_curl_args "$@"
        case $url in
            'http://127.0.0.1:'* | 'http://[::1]:'* | 'http://127.0.0.2:'*) body=opds ;;
            *//github.com/kiwix/kiwix-tools/releases/latest*)
                [ "$write_out" != '%{url_effective}' ] || { /usr/bin/cat "$root/http/latest-url"; exit 0; }
                body=latest ;;
            *//api.github.com/repos/kiwix/kiwix-tools/releases/latest*) body=latest ;;
            https://download.kiwix.org/release/kiwix-tools/*)
                url=${url%%\?*}
                case $url in
                    *.sha256) exit 22 ;;
                    *.md5)
                        [ -e "$root/http/md5" ] || exit 22
                        IFS= read -r digest < "$root/http/md5"
                        url=${url##*/}
                        echo "$digest  ${url%.md5}" > "$root/http/md5-line"
                        body=md5-line ;;
                    *.tar.gz) body=tarball ;;
                    *) exit 22 ;;
                esac ;;
            https://ghcr.io/token*) body=token ;;
            https://ghcr.io/v2/kiwix/kiwix-tools/*) body=oci/${url#https://ghcr.io/v2/kiwix/kiwix-tools/} ;;
            *) exit 22 ;;
        esac
        [ -f "$root/http/$body" ] || exit 22
        send_body "$root/http/$body" ;;
esac
""")


class KiwixFixture:
    """Isolated disposable root with rebased installpackage-kiwix and mocked host commands."""

    def __init__(
        self,
        version="3.8.2",
        arch="amd64",
        md5_mode="valid",
        tarball_mode="match",
    ):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-kiwix-test-", dir="/var/tmp")
        self.root = Path(self.tmp.name)
        self.version = version
        self.arch = arch
        self.md5_mode = md5_mode
        self.tarball_mode = tarball_mode

        for rel in (
            "opt/AetherFlow/packages",
            "opt",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/lib",
            "var/backups",
            "var/tmp",
            "install",
            "mock-bin",
            "users",
            "systemd-state",
            "oci-layers",
            "http/oci/manifests",
            "http/oci/blobs",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        self._install_mock_commands()
        self._stage_common_and_scripts()
        self.build_artifacts(version, arch)

    def write_http_responses(self):
        """Write the release server and OCI registry responses for the current artifacts and modes."""
        http = self.root / "http"

        def respond(name, body):
            (http / name).write_bytes(body if isinstance(body, bytes) else json.dumps(body).encode())

        respond("arch", f"{self.arch}\n".encode())
        respond("opds", b'<?xml version="1.0" encoding="UTF-8"?><feed><title>OPDS Catalog Root</title></feed>\n')
        respond("latest", {"tag_name": self.version, "assets": []})
        respond("latest-url", f"https://github.com/kiwix/kiwix-tools/releases/tag/{self.version}\n".encode())
        respond("token", {"token": "fixture-oci-token"})

        tarball = (self.root / "release.tar.gz").read_bytes()
        if self.tarball_mode != "download-fail":
            respond("tarball", tarball)
        if self.md5_mode != "missing":
            digest = "0" * 32 if self.md5_mode == "mismatch" else hashlib.md5(tarball).hexdigest()
            respond("md5", f"{digest}\n".encode())

        def blob(data):
            digest = "sha256:" + hashlib.sha256(data).hexdigest()
            return {"digest": digest, "size": len(data)}

        layers = []
        for path in sorted((self.root / "oci-layers").glob("*.tar.gz")):
            data = path.read_bytes()
            layers.append(blob(data))
            respond(f"oci/blobs/{layers[-1]['digest']}", data)

        host = {"amd64": ("amd64", ""), "arm64": ("arm64", ""), "armhf": ("arm", "v6")}[self.arch]
        config = {"os": "linux", "architecture": host[0], "config": {}}
        if host[1]:
            config["variant"] = host[1]
        config_bytes = json.dumps(config).encode()
        respond(f"oci/blobs/{blob(config_bytes)['digest']}", config_bytes)

        manifest = json.dumps({"schemaVersion": 2, "config": blob(config_bytes), "layers": layers}).encode()
        respond(f"oci/manifests/{blob(manifest)['digest']}", manifest)

        platforms = []
        for architecture, variant in (("amd64", ""), ("arm64", ""), ("arm", "v7"), ("arm", "v6"), ("386", "")):
            entry = blob(manifest) if (architecture, variant) == host else {"digest": "sha256:" + "a" * 64, "size": 600}
            entry["platform"] = {"os": "linux", "architecture": architecture}
            if variant:
                entry["platform"]["variant"] = variant
            platforms.append(entry)
        respond(f"oci/manifests/{self.version}", {"schemaVersion": 2, "manifests": platforms})

    def _install_mock_commands(self):
        host_bin = self.root / "host-command"
        host_bin.write_text(MOCK_HOST_CMD.replace("__TEST_ROOT__", str(self.root)))
        host_bin.chmod(0o755)
        for name in (
            "apt-get", "dpkg", "systemctl", "id", "getent", "chown",
            "useradd", "usermod", "userdel", "groupdel", "curl",
            "install", "sleep", "mountpoint",
        ):
            dst = self.root / "mock-bin" / name
            shutil.copyfile(host_bin, dst)
            dst.chmod(0o755)

        py_shim = self.root / "mock-bin" / "python3"
        py_shim.write_text(f'#!/bin/sh\nexec "{sys.executable}" "$@"\n')
        py_shim.chmod(0o755)

    def rewrite(self, text):
        root_str = str(self.root)
        return _REWRITE_PATTERN.sub(lambda m: root_str + m.group(0), text)

    def _stage_common_and_scripts(self):
        helpers = self.rewrite(_get_common_helpers_raw())
        overrides = f'''
set -euo pipefail
umask 077
LOCK_DIR="{self.root}/install"
AF_TEST_DISABLE_DETACHED_HELPERS=1
AF_CERTBOT_SYNC_BIN="{self.root}/usr/local/bin/af-certbot-sync"
export LOCK_DIR AF_TEST_DISABLE_DETACHED_HELPERS AF_CERTBOT_SYNC_BIN
require_root() {{ :; }}
load_master_credentials() {{ :; }}
'''
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(helpers + overrides)

        dst = self.root / "opt/AetherFlow/packages/package/install/installpackage-kiwix"
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(self.rewrite(_get_install_source()))
        dst.chmod(0o755)

    def _binary_payloads(self, version, tag=""):
        suffix = f" {tag}" if tag else ""
        return {
            bin_name: f"#!/bin/sh\necho '{bin_name} {version}{suffix}'\n".encode()
            for bin_name in ("kiwix-serve", "kiwix-manage", "kiwix-search")
        }

    def build_release_tarball(self, version, arch=None, payloads=None, omit=()):
        arch = arch or self.arch
        kiwix_arch = {"amd64": "x86_64", "arm64": "aarch64", "armhf": "armv6"}[arch]
        prefix = f"kiwix-tools_linux-{kiwix_arch}-{version}"
        tar_path = self.root / "release.tar.gz"
        bins = dict(payloads or self._binary_payloads(version))
        if self.tarball_mode == "mismatch":
            bins["kiwix-serve"] = f"#!/bin/sh\necho 'tampered-tarball {version}'\n".encode()
        if self.tarball_mode == "missing-binary":
            omit = tuple(omit) + ("kiwix-search",)
        with tarfile.open(tar_path, "w:gz") as tf:
            for bin_name, payload in bins.items():
                if bin_name in omit:
                    continue
                info = tarfile.TarInfo(f"{prefix}/{bin_name}")
                info.size = len(payload)
                info.mode = 0o755
                tf.addfile(info, io.BytesIO(payload))

    def set_oci_layers(self, layer_specs):
        """Write ordered OCI layer tar.gz files from a list of builder callbacks(tf)."""
        layers_dir = self.root / "oci-layers"
        for old in layers_dir.glob("*.tar.gz"):
            old.unlink()
        for idx, builder in enumerate(layer_specs):
            layer_path = layers_dir / f"{idx:02d}-layer.tar.gz"
            with tarfile.open(layer_path, "w:gz") as tf:
                builder(tf)

    def build_oci_layers(self, version, payloads=None, mode=0o755):
        bins = payloads or self._binary_payloads(version)

        def base_layer(tf):
            for d in ("usr", "usr/local", "usr/local/bin"):
                di = tarfile.TarInfo(d)
                di.type = tarfile.DIRTYPE
                di.mode = 0o755
                tf.addfile(di)
            # Unrelated symlink in Alpine base layer must be safely ignored
            sym = tarfile.TarInfo("bin/sh")
            sym.type = tarfile.SYMTYPE
            sym.linkname = "busybox"
            tf.addfile(sym)

        def app_layer(tf):
            for bin_name, payload in bins.items():
                info = tarfile.TarInfo(f"usr/local/bin/{bin_name}")
                info.size = len(payload)
                info.mode = mode
                tf.addfile(info, io.BytesIO(payload))

        self.set_oci_layers([base_layer, app_layer])

    def build_artifacts(self, version, arch=None):
        payloads = self._binary_payloads(version)
        self.build_release_tarball(version, arch or self.arch, payloads=payloads)
        self.build_oci_layers(version, payloads=payloads)

    def run_install(self, extra_env=None):
        self.write_http_responses()
        env = {
            "PATH": f"{self.root / 'mock-bin'}:/usr/bin:/bin",
            "HOME": str(self.root),
            "TEST_ROOT": str(self.root),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
            "AF_READINESS_ATTEMPTS": "2",
        }
        if extra_env:
            env.update(extra_env)
        script = self.root / "opt/AetherFlow/packages/package/install/installpackage-kiwix"
        return subprocess.run(
            ["bash", str(script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )

    def close(self):
        self.tmp.cleanup()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


class TestKiwixInstaller(unittest.TestCase):
    def test_oci_whiteout_handling(self):
        # 1) Upper-layer explicit/opaque whiteouts deleting a required binary must fail closed.
        for label, whiteout_path in (
            ("explicit_binary", "usr/local/bin/.wh.kiwix-serve"),
            ("opaque_bin_dir", "usr/local/bin/.wh..wh..opq"),
            ("explicit_usr", ".wh.usr"),
        ):
            with self.subTest(case=label):
                with KiwixFixture(version="3.8.2") as fx:
                    payloads = fx._binary_payloads("3.8.2")

                    def lower(tf):
                        for name, data in payloads.items():
                            info = tarfile.TarInfo(f"usr/local/bin/{name}")
                            info.size = len(data)
                            info.mode = 0o755
                            tf.addfile(info, io.BytesIO(data))

                    def upper(tf):
                        wh = tarfile.TarInfo(whiteout_path)
                        wh.size = 0
                        tf.addfile(wh, io.BytesIO(b""))

                    fx.set_oci_layers([lower, upper])
                    res = fx.run_install()
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0, f"Expected whiteout {label} to fail closed")
                    self.assertIn("Expected kiwix-serve binary not found in official Kiwix OCI image", out)
                    self.assertFalse((fx.root / "opt/kiwix").exists())

        # 2) Upper-layer opaque whiteout + valid replacement binaries in same layer succeeds with new bytes.
        with KiwixFixture(version="3.8.2") as fx:
            old_payloads = fx._binary_payloads("3.8.2", tag="old-lower")
            new_payloads = fx._binary_payloads("3.8.2", tag="new-upper")
            fx.build_release_tarball("3.8.2", payloads=new_payloads)

            def lower(tf):
                for name, data in old_payloads.items():
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(data))

            def upper(tf):
                wh = tarfile.TarInfo("usr/local/bin/.wh..wh..opq")
                wh.size = 0
                tf.addfile(wh, io.BytesIO(b""))
                for name, data in new_payloads.items():
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(data))

            fx.set_oci_layers([lower, upper])
            res = fx.run_install()
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertIn("new-upper", (fx.root / "opt/kiwix/kiwix-serve").read_text())

        # 3) Conflicting explicit whiteout + binary in the same layer fails closed.
        with KiwixFixture(version="3.8.2") as fx:
            payloads = fx._binary_payloads("3.8.2")

            def conflicting(tf):
                wh = tarfile.TarInfo("usr/local/bin/.wh.kiwix-serve")
                wh.size = 0
                tf.addfile(wh, io.BytesIO(b""))
                for name, data in payloads.items():
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(data))

            fx.set_oci_layers([conflicting])
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Conflicting explicit whiteout", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())

    def test_oci_hostile_layer_paths_rejected_and_setuid_stripped(self):
        def _make_base_with(extra_fn):
            def builder(tf):
                for name, data in KiwixFixture._binary_payloads(None, "3.8.2").items():
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(data))
                extra_fn(tf)
            return builder

        def abs_entry(tf):
            info = tarfile.TarInfo("/usr/local/bin/evil")
            info.size = 4
            tf.addfile(info, io.BytesIO(b"evil"))

        def dotdot_entry(tf):
            info = tarfile.TarInfo("usr/local/bin/../../../etc/evil")
            info.size = 4
            tf.addfile(info, io.BytesIO(b"evil"))

        def backslash_entry(tf):
            info = tarfile.TarInfo(r"usr\local\bin\evil")
            info.size = 4
            tf.addfile(info, io.BytesIO(b"evil"))

        def symlink_parent(tf):
            info = tarfile.TarInfo("usr/local/bin")
            info.type = tarfile.SYMTYPE
            info.linkname = "/etc"
            tf.addfile(info)

        def symlink_binary(tf):
            for name, data in KiwixFixture._binary_payloads(None, "3.8.2").items():
                if name == "kiwix-serve":
                    info = tarfile.TarInfo("usr/local/bin/kiwix-serve")
                    info.type = tarfile.SYMTYPE
                    info.linkname = "/bin/sh"
                    tf.addfile(info)
                else:
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    tf.addfile(info, io.BytesIO(data))

        def hardlink_binary(tf):
            for name, data in KiwixFixture._binary_payloads(None, "3.8.2").items():
                if name == "kiwix-serve":
                    info = tarfile.TarInfo("usr/local/bin/kiwix-serve")
                    info.type = tarfile.LNKTYPE
                    info.linkname = "usr/local/bin/kiwix-manage"
                    tf.addfile(info)
                else:
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    tf.addfile(info, io.BytesIO(data))

        def fifo_binary(tf):
            for name, data in KiwixFixture._binary_payloads(None, "3.8.2").items():
                if name == "kiwix-serve":
                    info = tarfile.TarInfo("usr/local/bin/kiwix-serve")
                    info.type = tarfile.FIFOTYPE
                    tf.addfile(info)
                else:
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    tf.addfile(info, io.BytesIO(data))

        hostile_cases = [
            ("absolute_path", _make_base_with(abs_entry), "Disallowed OCI layer member path"),
            ("dotdot_traversal", _make_base_with(dotdot_entry), "Path traversal in OCI layer member"),
            ("backslash_path", _make_base_with(backslash_entry), "Disallowed OCI layer member path"),
            ("symlink_parent", _make_base_with(symlink_parent), "Disallowed non-directory parent entry"),
            ("symlink_binary", symlink_binary, "Expected regular binary"),
            ("hardlink_binary", hardlink_binary, "Expected regular binary"),
            ("fifo_binary", fifo_binary, "Expected regular binary"),
        ]
        for label, builder, expected_msg in hostile_cases:
            with self.subTest(case=label):
                with KiwixFixture(version="3.8.2") as fx:
                    fx.set_oci_layers([builder])
                    res = fx.run_install()
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0, f"Hostile layer {label} should be rejected")
                    self.assertIn(expected_msg, out)
                    self.assertFalse((fx.root / "opt/kiwix").exists())
                    self.assertFalse((fx.root / "install/.kiwix.lock").exists())

        # Setuid bit inside OCI layer must be stripped to 0755 on staged binary.
        with KiwixFixture(version="3.8.2") as fx:
            fx.build_oci_layers("3.8.2", mode=0o4755)
            res = fx.run_install()
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            mode = stat.S_IMODE((fx.root / "opt/kiwix/kiwix-serve").stat().st_mode)
            self.assertEqual(mode, 0o755)

    def test_oci_vs_tarball_crosscheck_and_md5_fail_closed(self):
        for label, kw, expected_msg in (
            ("amd64_binary_mismatch", {"arch": "amd64", "tarball_mode": "mismatch"}, "Cross-check failed for kiwix-serve"),
            ("armhf_binary_mismatch", {"arch": "armhf", "tarball_mode": "mismatch"}, "Cross-check failed for kiwix-serve"),
            ("tarball_missing_binary", {"arch": "amd64", "tarball_mode": "missing-binary"}, "Expected kiwix-search binary not found"),
            ("tarball_download_fail", {"arch": "amd64", "tarball_mode": "download-fail"}, "Failed to download official HTTPS release tarball"),
            ("md5_sanity_mismatch", {"arch": "amd64", "md5_mode": "mismatch"}, "Published .md5 sanity check"),
        ):
            with self.subTest(case=label):
                with KiwixFixture(version="3.8.2", **kw) as fx:
                    res = fx.run_install()
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0, f"Expected fail-closed for {label}")
                    self.assertIn(expected_msg, out)
                    self.assertFalse((fx.root / "opt/kiwix").exists())
                    self.assertFalse((fx.root / "install/.kiwix.lock").exists())

        # Missing .md5 (404) does not block when OCI SHA-256 chain + tarball cross-check succeed.
        with KiwixFixture(version="3.8.2", md5_mode="missing") as fx:
            res = fx.run_install()
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)


if __name__ == "__main__":
    unittest.main()
