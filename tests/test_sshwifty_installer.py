"""Runtime ExecStartPre policy validator security tests for Sshwifty."""

import importlib.machinery
import importlib.util
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
INSTALLER_PATH = ROOT / "packages/package/install/installpackage-sshwifty"


def _extract_sshwifty_validator() -> str:
    src = INSTALLER_PATH.read_text(encoding="utf-8")
    lib_match = re.search(
        r"emit_sshwifty_validator_lib\(\)\s*\{\s*cat <<'PYEOF'\n(.*?)\nPYEOF\s*\}",
        src,
        re.DOTALL,
    )
    main_match = re.search(
        r"emit_sshwifty_validator\(\)\s*\{\s*emit_sshwifty_validator_lib\s*cat <<'PYEOF'\n(.*?)\nPYEOF\s*\}",
        src,
        re.DOTALL,
    )
    if lib_match is None or main_match is None:
        raise AssertionError("Failed to extract emit_sshwifty_validator from installpackage-sshwifty")
    return lib_match.group(1) + "\n" + main_match.group(1) + "\n"


class SshwiftyInstallerTests(unittest.TestCase):
    def test_runtime_validator_execstartpre_enforces_policy_on_every_start(self):
        with tempfile.TemporaryDirectory(prefix="af-sshwifty-validate-") as td:
            root = Path(td).resolve()
            validator = root / "opt/sshwifty/af-sshwifty-validate"
            validator.parent.mkdir(parents=True, exist_ok=True)
            validator.write_text(_extract_sshwifty_validator(), encoding="utf-8")
            validator.chmod(0o755)

            cfg_dir = root / "etc/sshwifty"
            cfg_dir.mkdir(parents=True, mode=0o750, exist_ok=True)
            (root / "run").mkdir(parents=True, exist_ok=True)

            cfg_path = cfg_dir / "sshwifty.conf.json"
            policy_path = cfg_dir / "policy.env"
            snapshot_path = root / "run/af-sshwifty/sshwifty.conf.json"

            base_cfg = {
                "HostName": "",
                "SharedKey": secrets.token_urlsafe(32),
                "DialTimeout": 5,
                "Socks5": "",
                "Socks5User": "",
                "Socks5Password": "",
                "Hooks": {"before_connecting": []},
                "HookTimeout": 30,
                "PinnedSSHFingerprints": {},
                "Servers": [
                    {
                        "ListenInterface": "127.0.0.1",
                        "ListenPort": 8530,
                        "InitialTimeout": 10,
                        "ReadTimeout": 120,
                        "WriteTimeout": 120,
                        "HeartbeatTimeout": 15,
                        "ReadDelay": 10,
                        "WriteDelay": 10,
                        "AllowedOrigins": "",
                        "TLSCertificateFile": "",
                        "TLSCertificateKeyFile": "",
                        "ServerMessage": "",
                    }
                ],
                "Presets": [],
                "OnlyAllowPresetRemotes": True,
            }
            cfg_path.write_text(json.dumps(base_cfg) + "\n", encoding="utf-8")
            cfg_path.chmod(0o640)
            policy_path.write_text(
                "AF_SSHWIFTY_ALLOW_PRESETS=0\nAF_SSHWIFTY_ALLOW_ANY_REMOTE=0\n",
                encoding="utf-8",
            )
            policy_path.chmod(0o640)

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
                ("dryrun_wrong_path", {"SSHWIFTY_CONFIG": str(root / "etc/sshwifty/other.json")}, None),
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

            sym_run_dir = root / "run/sym-sshwifty"
            real_target_dir = root / "run/real-target"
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
            cfg_path.write_text(
                '{"SharedKey":"StrongValidKey123456","SharedKey":"","Servers":[{"ListenInterface":"127.0.0.1","ListenPort":8530}],"OnlyAllowPresetRemotes":true}\n',
                encoding="utf-8",
            )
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


if __name__ == "__main__":
    unittest.main()
