#!/usr/bin/env python3
"""Hermetic unit tests for the Collabora Online (CODE) Marketplace installer and remover.

Exercises the real `installpackage-collabora` and `removepackage-collabora` scripts
rebased into a disposable root under `/var/tmp` with every host command mocked
(`apt-get`, `apt-cache`, `dpkg`, `dpkg-query`, `systemctl`, `gpg`, `curl`, `sudo`,
`runuser`, `php`, `hostname`, `id`, `getent`, `userdel`, `groupdel`, `chown`,
`mountpoint`, `flock`). Never touches live host files, services, or packages.
"""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
INSTALL_SCRIPT = ROOT / "packages/package/install/installpackage-collabora"
REMOVE_SCRIPT = ROOT / "packages/package/remove/removepackage-collabora"

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402
from installer_test_helpers import (  # noqa: E402
    installer_common_functions,
    replace_paths_once,
)

EXPECTED_FPR = "7EB1530818B7683284483B7BD8915E456E7C440E"
FIXTURE_KEY_BYTES = b"\x99\x01\x0d\x04COLLABORA-TEST-BINARY-KEYRING-V1\n"
FIXTURE_KEY_SHA256 = hashlib.sha256(FIXTURE_KEY_BYTES).hexdigest()
_CACHED_COMMON_HELPERS: str | None = None
_CACHED_INSTALL_SOURCE: str | None = None
_CACHED_REMOVE_SOURCE: str | None = None

VENDOR_COOLWSD_XML = """\
<?xml version="1.0" encoding="utf-8"?>
<config>
    <!-- Upstream top-level comment that must be preserved -->
    <server_name desc="External hostname:port" type="string" default=""></server_name>
    <num_prespawn_children type="uint" default="4">4</num_prespawn_children>
    <fetch_update_check type="uint" default="10">10</fetch_update_check>
    <allow_update_popup type="bool" default="true">true</allow_update_popup>
    <home_mode>
        <enable type="bool" default="false">false</enable>
    </home_mode>
    <languagetool>
        <enabled type="bool" default="false">false</enabled>
    </languagetool>
    <deepl>
        <enabled type="bool" default="false">false</enabled>
    </deepl>
    <remote_font_config>
        <url type="string" default="">https://example.invalid/fonts.json</url>
    </remote_font_config>
    <net desc="Network settings">
        <!-- Upstream network comment -->
        <proto type="string" default="all">all</proto>
        <listen type="string" default="any">any</listen>
        <post_allow desc="Allow/deny client IP address for POST(REST).">
            <host desc="The IPv4 private 192.168.0.0/16 block.">192.168.0.0/16</host>
            <host desc="The IPv4 loopback (localhost) address.">127.0.0.1/32</host>
            <host desc="The IPv6 loopback (localhost) address.">::1/128</host>
            <host desc="The IPv4 private 172.16.0.0/12 block.">172.16.0.0/12</host>
            <host desc="The IPv4 private 10.0.0.0/8 block (Podman).">10.0.0.0/8</host>
            <!-- Upstream post_allow example comment -->
        </post_allow>
        <lok_allow desc="Allowed hosts as an external data source inside edited files.">
        </lok_allow>
    </net>
    <ssl desc="SSL settings">
        <!-- SSL off-load can be done in a proxy -->
        <enable type="bool" default="true">true</enable>
        <termination type="bool" default="false">false</termination>
    </ssl>
    <storage desc="Backend storage">
        <filesystem allow="false" />
        <wopi desc="Allow/deny wopi storage." allow="true">
            <host allow="true">.*</host>
            <alias_groups mode="first" />
        </wopi>
    </storage>
    <admin_console desc="Web admin console settings.">
        <enable type="bool" default="true">true</enable>
        <enable_pam type="bool" default="false">false</enable_pam>
        <username></username>
        <password>legacy-plaintext</password>
    </admin_console>
</config>
"""

WOPI_DISCOVERY_XML = """\
<?xml version="1.0" encoding="utf-8"?>
<wopi-discovery>
  <net-zone name="external-http">
    <app name="application/vnd.oasis.opendocument.text">
      <action ext="odt" name="edit" urlsrc="https://collabora.example.com/browser/dist/cool.html?"/>
    </app>
  </net-zone>
</wopi-discovery>
"""


def _write_executable(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)


MOCK_BINARY_TEMPLATE = """#!{python}
import fnmatch, json, os, re, shutil, subprocess, sys
from pathlib import Path

ROOT = Path({root!r})
CMD = Path(sys.argv[0]).name
ARGS = sys.argv[1:]

with (ROOT / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({{
        "cmd": CMD,
        "args": ARGS,
        "has_af_config_pass": "AF_CONFIG_PASS" in os.environ,
        "has_af_pass": "AF_PASS" in os.environ,
    }}) + "\\n")

def load_json(name, default):
    p = ROOT / name
    return json.loads(p.read_text(encoding="utf-8")) if p.exists() else default

def save_json(name, data):
    (ROOT / name).write_text(json.dumps(data, indent=2), encoding="utf-8")

if CMD == "dpkg":
    if "--print-architecture" in ARGS:
        print(os.environ.get("TEST_ARCH", "amd64"))
        sys.exit(0)
    if "--compare-versions" in ARGS:
        sys.path.insert(0, {tests_dir!r})
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(ARGS))
    sys.exit(0)

if CMD == "dpkg-query":
    if os.environ.get("TEST_FAIL_DPKG_QUERY") == "1":
        sys.stderr.write("dpkg-query: error: simulated dpkg database failure\\n")
        sys.exit(2)
    apt = load_json("apt-state.json", {{"packages": {{}}}})
    if "-W" in ARGS:
        fmt = "${{Package}}\\t${{Version}}\\n"
        patterns = []
        i = 0
        while i < len(ARGS):
            a = ARGS[i]
            if a == "-W":
                i += 1
            elif a.startswith("-f="):
                fmt = a[3:]
                i += 1
            elif a in ("-f", "--showformat") and i + 1 < len(ARGS):
                fmt = ARGS[i + 1]
                i += 2
            elif a.startswith("-"):
                i += 1
            else:
                patterns.append(a)
                i += 1

        matched = []
        if not patterns:
            matched = sorted(apt["packages"].keys())
        else:
            for pat in patterns:
                for pkg in sorted(apt["packages"].keys()):
                    if fnmatch.fnmatchcase(pkg, pat) and pkg not in matched:
                        matched.append(pkg)

        if not matched:
            sys.exit(1)

        def render(fmt_str, pkg_name, info):
            out = fmt_str.replace("\\\\n", "\\n").replace("\\\\t", "\\t")
            repls = {{
                "${{db:Status-Status}}": info.get("status", "not-installed"),
                "${{Status}}": f"install ok {{info.get('status', 'not-installed')}}",
                "${{Package}}": pkg_name,
                "${{Version}}": info.get("version", ""),
                "${{Depends}}": info.get("depends", ""),
                "${{Pre-Depends}}": info.get("pre_depends", ""),
                "${{Provides}}": info.get("provides", ""),
            }}
            for k, v in repls.items():
                out = out.replace(k, v)
            return out

        for pkg in matched:
            sys.stdout.write(render(fmt, pkg, apt["packages"][pkg]))
        sys.exit(0)
    sys.exit(0)

if CMD == "apt-cache":
    apt = load_json("apt-state.json", {{"packages": {{}}}})
    apt_cfg = load_json("apt-config.json", {{}})
    repo_uri = os.environ.get("AF_COLLABORA_REPO_URI", "https://www.collaboraoffice.com/repos/CollaboraOnline/CODE-deb").rstrip("/")
    coolwsd_ver = os.environ.get("TEST_COOLWSD_VERSION", "26.04.6.2-1")
    core_ver = os.environ.get("TEST_CORE_VERSION", coolwsd_ver)
    brand_ver = os.environ.get("TEST_BRAND_VERSION", "26.04.2-1")
    target_ver = os.environ.get("AF_TARGET_VERSION", "").strip()
    dropped = set(apt_cfg.get("dropped_repo_pkgs", []))
    explicit_repo_vers = apt_cfg.get("repo_versions", {{}})
    extra_dep_names = [e["name"] for e in apt_cfg.get("extra_coolwsd_deps", [])]
    default_core_pkgs = {{"collaboraoffice", "collaboraofficebasis-core", "collaboraoffice-ure"}} | set(extra_dep_names)

    if ARGS and ARGS[0] == "madison":
        for pkg in ARGS[1:]:
            if pkg.startswith("-"):
                continue
            if pkg in dropped:
                continue
            if explicit_repo_vers:
                vers = list(explicit_repo_vers.get(pkg, []))
            elif pkg == "coolwsd" or (pkg.startswith("coolwsd-") and pkg in apt["packages"]):
                vers = [coolwsd_ver]
                if target_ver and target_ver not in vers and not apt_cfg.get("exclude_target_coolwsd"):
                    vers.append(target_ver)
            elif pkg == "code-brand":
                vers = [brand_ver]
            elif pkg in default_core_pkgs or (pkg.startswith("collaboraoffice") and pkg in apt["packages"]):
                vers = [core_ver]
                if target_ver and target_ver not in vers and not apt_cfg.get("exclude_target_core"):
                    vers.append(target_ver)
            else:
                vers = []
            for v in vers:
                print(f"{{pkg:>30}} | {{v}} | {{repo_uri}} ./ Packages")
        sys.exit(0)
    sys.exit(0)

if CMD == "apt-mark":
    apt = load_json("apt-state.json", {{"packages": {{}}}})
    if ARGS and ARGS[0] == "showauto":
        patterns = ARGS[1:]
        for pkg in sorted(apt["packages"].keys()):
            info = apt["packages"][pkg]
            if info.get("status") != "installed" or not info.get("auto", False):
                continue
            if not patterns or any(fnmatch.fnmatchcase(pkg, pat) for pat in patterns):
                print(pkg)
        sys.exit(0)
    if ARGS and ARGS[0] in ("auto", "manual"):
        mark_auto = ARGS[0] == "auto"
        targets = [a for a in ARGS[1:] if not a.startswith("-")]
        for pkg in targets:
            info = apt["packages"].get(pkg)
            if not info or info.get("status") != "installed":
                sys.stderr.write(f"E: Unable to locate package {{pkg}}\\n")
                sys.exit(100)
            info["auto"] = mark_auto
        save_json("apt-state.json", apt)
        sys.exit(0)
    sys.exit(0)

if CMD == "apt-get":
    apt = load_json("apt-state.json", {{"packages": {{}}}})
    apt_cfg = load_json("apt-config.json", {{}})
    coolwsd_ver = os.environ.get("TEST_COOLWSD_VERSION", "26.04.6.2-1")
    core_ver = os.environ.get("TEST_CORE_VERSION", coolwsd_ver)
    brand_ver = os.environ.get("TEST_BRAND_VERSION", "26.04.2-1")
    subcmd = next((a for a in ARGS if a in ("update", "install", "remove", "purge")), "")

    sys.path.insert(0, {tests_dir!r})
    from installer_test_helpers import dpkg_compare_versions_exit_code

    def dep_list_for_coolwsd():
        deps = [
            ("collaboraoffice", "26.04", "collaboraofficebasis-core (>= 26.04), collaboraoffice-ure (>= 26.04)"),
            ("collaboraofficebasis-core", "26.04", "collaboraoffice-ure (>= 26.04)"),
            ("collaboraoffice-ure", "26.04", ""),
        ]
        for extra in apt_cfg.get("extra_coolwsd_deps", []):
            deps.append((extra["name"], extra.get("min", "26.04"), extra.get("depends", "")))
        return deps

    def coolwsd_depends_str():
        parts = ["collaboraoffice (>= 26.04)", "collaboraofficebasis-core (>= 26.04)"]
        for extra in apt_cfg.get("extra_coolwsd_deps", []):
            parts.append(f"{{extra['name']}} (>= {{extra.get('min', '26.04')}})")
        return ", ".join(parts)

    # Extract -o options cleanly.
    dpkg_opts = []
    pkg_specs = []
    is_simulate = False
    i = 0
    while i < len(ARGS):
        a = ARGS[i]
        if a in ("-s", "--simulate", "--just-print", "--dry-run", "--recon", "--no-act"):
            is_simulate = True
            i += 1
            continue
        if a in ("-o", "--option") and i + 1 < len(ARGS):
            dpkg_opts.append(ARGS[i + 1])
            i += 2
            continue
        if a.startswith("-o"):
            dpkg_opts.append(a[2:])
            i += 1
            continue
        if a.startswith("-") or a == subcmd:
            i += 1
            continue
        pkg_specs.append(a)
        i += 1

    if subcmd == "update":
        if os.environ.get("TEST_FAIL_APT_UPDATE") == "1":
            sys.stderr.write("E: Failed to fetch repository metadata\\n")
            sys.exit(100)
        sys.exit(0)

    if subcmd == "install":
        is_collabora_install = any(s.split("=", 1)[0] in ("coolwsd", "code-brand") for s in pkg_specs)
        is_rollback = "--allow-downgrades" in ARGS
        has_confdef = any("Dpkg::Options::=--force-confdef" in o for o in dpkg_opts)
        has_confold = any("Dpkg::Options::=--force-confold" in o for o in dpkg_opts)
        has_confmiss = any("Dpkg::Options::=--force-confmiss" in o for o in dpkg_opts)

        dropped_repo = set(apt_cfg.get("dropped_repo_pkgs", []))
        explicit_repo_vers = apt_cfg.get("repo_versions", {{}})
        remove_when_no_fit = bool(apt_cfg.get("remove_unpinned_coupled_when_no_fit"))
        op_map = {{"=": "eq", "<=": "le", ">=": "ge", "<<": "lt", ">>": "gt"}}

        def resolve_spec_version(spec):
            if "=" in spec:
                return spec.split("=", 1)
            if spec == "coolwsd" or spec.startswith("coolwsd-"):
                return spec, coolwsd_ver
            if spec == "code-brand":
                return spec, brand_ver
            if spec.startswith("collaboraoffice"):
                return spec, core_ver
            return spec, "1.0-1"

        def find_coupled_actions(changed_vers, explicit_pkgs, rollback_mode=False):
            to_drop = []
            to_upgrade = []
            for other_pkg, oinfo in sorted(apt["packages"].items()):
                if other_pkg in explicit_pkgs or oinfo.get("status") != "installed":
                    continue
                dep_str = oinfo.get("depends", "")
                violated_new_tv = None
                for dep_m in re.finditer(r"([a-z0-9][a-z0-9+.-]*)\\s*\\((=|<=|>=|<<|>>)\\s*([^)\\s]+)\\)", dep_str):
                    target_dep, cmp_op, dep_ver = dep_m.group(1), dep_m.group(2), dep_m.group(3)
                    if target_dep not in changed_vers:
                        continue
                    _old_tv, new_tv = changed_vers[target_dep]
                    if dpkg_compare_versions_exit_code(["--compare-versions", new_tv, op_map[cmp_op], dep_ver]) != 0:
                        violated_new_tv = new_tv
                        break
                if violated_new_tv is None:
                    continue
                if rollback_mode or other_pkg in dropped_repo or remove_when_no_fit:
                    to_drop.append((other_pkg, oinfo.get("version", "")))
                elif explicit_repo_vers and (
                    other_pkg not in explicit_repo_vers
                    or not explicit_repo_vers[other_pkg]
                    or violated_new_tv not in explicit_repo_vers[other_pkg]
                    or explicit_repo_vers[other_pkg][0] != violated_new_tv
                ):
                    to_drop.append((other_pkg, oinfo.get("version", "")))
                else:
                    to_upgrade.append((other_pkg, violated_new_tv))
            return to_drop, to_upgrade

        if is_simulate:
            for spec in pkg_specs:
                spkg = spec.split("=", 1)[0]
                if spkg in dropped_repo:
                    sys.stderr.write(f"E: Package '{{spkg}}' has no installation candidate\\n")
                    sys.exit(100)
            if is_collabora_install:
                sim_explicit = {{spec.split("=", 1)[0] for spec in pkg_specs}}
                sim_changed = {{}}
                sim_ver = coolwsd_ver
                sim_core = core_ver
                for s in pkg_specs:
                    sp, sv = resolve_spec_version(s)
                    if sp == "coolwsd":
                        sim_ver = sv
                    cur_s = apt["packages"].get(sp, {{}})
                    if cur_s.get("status") == "installed" and cur_s.get("version") and cur_s.get("version") != sv:
                        sim_changed[sp] = (cur_s["version"], sv)
                for dep_name, min_ver, _dep_deps in dep_list_for_coolwsd():
                    if dep_name in sim_explicit:
                        continue
                    cur = apt["packages"].get(dep_name, {{}})
                    if cur.get("status") != "installed":
                        print(f"Inst {{dep_name}} ({{sim_core}} Collabora CODE)")
                    elif dpkg_compare_versions_exit_code(["--compare-versions", cur.get("version", "0"), "ge", min_ver]) != 0:
                        sim_changed[dep_name] = (cur.get("version", "0"), sim_core)
                        print(f"Inst {{dep_name}} ({{sim_core}} Collabora CODE)")
                if sim_changed and not apt_cfg.get("skip_sim_remv"):
                    sim_drop, sim_upg = find_coupled_actions(sim_changed, sim_explicit, rollback_mode=False)
                    for dp, dv in sim_drop:
                        print(f"Remv {{dp}} [{{dv}}]")
                    for up, uv in sim_upg:
                        print(f"Inst {{up}} ({{uv}} Collabora CODE)")
                print(f"Inst coolwsd ({{sim_ver}} Collabora CODE)")
                if "code-brand" in sim_explicit:
                    cb_spec = next((s for s in pkg_specs if s == "code-brand" or s.startswith("code-brand=")), "code-brand")
                    _cbp, cbv = resolve_spec_version(cb_spec)
                    print(f"Inst code-brand ({{cbv}} Collabora CODE)")
            sys.exit(0)

        if is_collabora_install and not is_rollback and os.environ.get("TEST_FAIL_APT_INSTALL") == "1":
            sys.stderr.write("E: Sub-process /usr/bin/dpkg returned an error code (1)\\n")
            sys.exit(100)

        if is_rollback and apt_cfg.get("fail_rollback_downgrade"):
            sys.stderr.write("E: Version not found for rollback downgrade\\n")
            sys.exit(100)

        with (ROOT / "events.log").open("a", encoding="utf-8") as efh:
            efh.write(f"apt-get install {{'rollback' if is_rollback else 'forward'}} {{' '.join(pkg_specs)}}\\n")

        if is_rollback:
            for spec in pkg_specs:
                if "=" not in spec:
                    continue
                spkg, sver = spec.split("=", 1)
                if spkg in dropped_repo:
                    sys.stderr.write(f"E: Version '{{sver}}' for '{{spkg}}' was not found\\n")
                    sys.exit(100)
                if explicit_repo_vers:
                    avail_for_pkg = explicit_repo_vers.get(spkg)
                    if avail_for_pkg is None or sver not in avail_for_pkg:
                        sys.stderr.write(f"E: Version '{{sver}}' for '{{spkg}}' was not found\\n")
                        sys.exit(100)
        else:
            for spec in pkg_specs:
                spkg = spec.split("=", 1)[0]
                if spkg in dropped_repo:
                    sys.stderr.write(f"E: Package '{{spkg}}' has no installation candidate\\n")
                    sys.exit(100)

        explicit_target_pkgs = {{spec.split("=", 1)[0] for spec in pkg_specs}}
        changed_versions = {{}}

        for spec in pkg_specs:
            pkg, ver = resolve_spec_version(spec)

            if pkg == "coolwsd":
                cfg = ROOT / "etc/coolwsd/coolwsd.xml"
                prev_status = apt["packages"].get("coolwsd", {{}}).get("status", "not-installed")
                was_installed = prev_status == "installed"
                was_config_files = prev_status == "config-files"
                # Model dpkg conffile prompt EOF on upgrade AND rollback downgrade when coolwsd.xml was modified without confdef/confold.
                if was_installed and cfg.is_file():
                    if cfg.read_text(encoding="utf-8") != {vendor_xml!r} and not (has_confdef and has_confold):
                        sys.stderr.write("dpkg: error processing package coolwsd (--configure):\\n EOF on stdin at conffile prompt\\n")
                        sys.exit(100)

                (ROOT / "users").mkdir(parents=True, exist_ok=True)
                (ROOT / "groups").mkdir(parents=True, exist_ok=True)
                (ROOT / "users/cool").write_text(str(ROOT / "opt/cool") + "\\n", encoding="utf-8")
                (ROOT / "groups/cool").write_text("cool\\n", encoding="utf-8")
                (ROOT / "opt/cool/child-roots").mkdir(parents=True, exist_ok=True)
                (ROOT / "opt/cool/cache").mkdir(parents=True, exist_ok=True)
                (ROOT / "opt/cool/systemplate").mkdir(parents=True, exist_ok=True)
                (ROOT / "var/cache/coolwsd").mkdir(parents=True, exist_ok=True)
                (ROOT / "var/log/coolwsd").mkdir(parents=True, exist_ok=True)
                (ROOT / "etc/apt/apt.conf.d").mkdir(parents=True, exist_ok=True)
                (ROOT / "etc/apt/apt.conf.d/25coolwsd").write_text("// coolwsd systemplate hook\\n", encoding="utf-8")
                # Model coolwsd.postinst (dh_apparmor) creating empty /etc/apparmor.d/local/usr.bin.coolwsd
                aa_local = ROOT / "etc/apparmor.d/local/usr.bin.coolwsd"
                if not aa_local.exists():
                    aa_local.parent.mkdir(parents=True, exist_ok=True)
                    aa_local.write_text("", encoding="utf-8")
                    aa_local.chmod(0o644)

                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.parent.chmod(0o755)
                # Model dpkg treating a deleted conffile in config-files state (or simulated deleted conffile)
                # as admin-deleted unless --force-confmiss is passed.
                skip_conffile = (bool(apt_cfg.get("simulate_deleted_conffile")) or (was_config_files and not cfg.exists())) and not has_confmiss
                keep_missing = bool(apt_cfg.get("keep_conffile_missing"))
                if not cfg.exists() and not skip_conffile and not keep_missing:
                    cfg.write_text({vendor_xml!r}, encoding="utf-8")
                    cfg.chmod(0o640)

                # Model real 26.04.6.2-1 coolwsd.postinst (set -e): `chown cool: /etc/coolwsd/coolwsd.xml`
                # fails if the conffile is absent! (Bypassed only when keep_conffile_missing tests our post-apt fail-closed guard.)
                if not cfg.exists() and not keep_missing:
                    apt["packages"]["coolwsd"] = {{
                        "status": "half-configured",
                        "version": ver,
                        "depends": "collaboraoffice (>= 26.04), collaboraofficebasis-core (>= 26.04)",
                    }}
                    save_json("apt-state.json", apt)
                    sys.stderr.write("chown: cannot access '/etc/coolwsd/coolwsd.xml': No such file or directory\\n")
                    sys.stderr.write("dpkg: error processing package coolwsd (--configure):\\n installed coolwsd package post-installation script subprocess returned error exit status 1\\n")
                    sys.exit(100)

                # Model coolwsd.postinst generating /etc/coolwsd/proof_key
                proof_key = ROOT / "etc/coolwsd/proof_key"
                if not proof_key.exists():
                    proof_key.write_text("-----BEGIN RSA PRIVATE KEY-----\\nMOCK\\n-----END RSA PRIVATE KEY-----\\n", encoding="utf-8")
                    proof_key.chmod(0o600)

                unit = ROOT / "usr/lib/systemd/system/coolwsd.service"
                unit.parent.mkdir(parents=True, exist_ok=True)
                unit.write_text(
                    "[Unit]\\nDescription=Collabora Online WebSocket Daemon\\n"
                    "[Service]\\n"
                    "ExecStart=/usr/bin/coolwsd --version --o:sys_template_path=/opt/cool/systemplate "
                    "--o:child_root_path=/opt/cool/child-roots --o:file_server_root_path=/usr/share/coolwsd "
                    "--o:cache_files.path=/opt/cool/cache\\n"
                    "User=cool\\n[Install]\\nWantedBy=multi-user.target\\n",
                    encoding="utf-8",
                )
                apt["packages"]["coolwsd"] = {{
                    "status": "installed",
                    "version": ver,
                    "depends": coolwsd_depends_str() if not is_rollback else "collaboraoffice (>= 26.04), collaboraofficebasis-core (>= 26.04)",
                    "auto": False,
                }}
                # Realistic APT dependency solver: install missing deps with auto=True, and upgrade
                # already-installed deps ONLY when their version violates the >= constraint!
                if not is_rollback:
                    for dep_name, min_ver, dep_deps in dep_list_for_coolwsd():
                        if dep_name in explicit_target_pkgs:
                            continue
                        prev_dep = apt["packages"].get(dep_name)
                        if prev_dep is None or prev_dep.get("status") != "installed":
                            apt["packages"][dep_name] = {{
                                "status": "installed",
                                "version": core_ver,
                                "depends": dep_deps,
                                "auto": True,
                            }}
                        else:
                            cur_dep_ver = prev_dep.get("version", "0")
                            if dpkg_compare_versions_exit_code(["--compare-versions", cur_dep_ver, "ge", min_ver]) != 0:
                                prev_dep["version"] = core_ver
                                prev_dep["depends"] = dep_deps
                # Model dh_systemd_start: respects runtime mask so masked coolwsd.service is NOT started during postinst.
                if not (ROOT / "systemd-masked").exists():
                    (ROOT / "systemd-active").write_text("1\\n", encoding="utf-8")
                (ROOT / "systemd-enabled").write_text("1\\n", encoding="utf-8")
            elif pkg == "code-brand":
                apt["packages"]["code-brand"] = {{"status": "installed", "version": ver, "depends": "coolwsd", "auto": False}}
            elif pkg.startswith("coolwsd-") or pkg.startswith("collaboraoffice"):
                existing = apt["packages"].get(pkg, {{}})
                old_v = existing.get("version")
                existing["status"] = "installed"
                existing["version"] = ver
                if old_v and old_v != ver:
                    # Keep versioned Depends synchronized when a coupled package is explicitly downgraded/upgraded.
                    if existing.get("depends"):
                        existing["depends"] = re.sub(
                            r"\\((=|<=)\\s*" + re.escape(old_v) + r"\\)",
                            lambda m: f"({{m.group(1)}} {{ver}})",
                            existing["depends"],
                        )
                    changed_versions[pkg] = (old_v, ver)
                # Explicitly naming a package in `apt-get install` marks it manually installed in APT!
                existing["auto"] = False
                apt["packages"][pkg] = existing

        # Model exact-version and range coupling (e.g. operator-installed collaboraoffice-dict-* or
        # collaboraofficebasis-<lang> with Depends: collaboraofficebasis-core (>= X), (<= X-rev) or (= ver)):
        # - On forward upgrade, if remove_unpinned_coupled_when_no_fit is enabled or the coupled package
        #   has no fitting candidate (e.g. dropped or only a newer candidate exists under a target),
        #   APT's resolver removes the coupled package and proceeds under -y.
        # - Otherwise on untargeted forward upgrade, APT upgrades coupled packages to the new core version.
        # - On rollback downgrade, if a coupled package was NOT passed in pkg_specs to downgrade together,
        #   APT removes it to satisfy the broken version dependency.
        if changed_versions:
            to_drop_coupled, to_upgrade_coupled = find_coupled_actions(
                changed_versions,
                explicit_target_pkgs,
                rollback_mode=is_rollback,
            )
            for up_pkg, violated_new_tv in to_upgrade_coupled:
                oinfo = apt["packages"][up_pkg]
                old_ov = oinfo.get("version", "")
                dep_str = oinfo.get("depends", "")
                oinfo["version"] = violated_new_tv
                if old_ov:
                    oinfo["depends"] = re.sub(
                        r"\\((=|<=)\\s*" + re.escape(old_ov) + r"\\)",
                        lambda m: f"({{m.group(1)}} {{violated_new_tv}})",
                        dep_str,
                    )
            for drop_p, _drop_v in to_drop_coupled:
                apt["packages"].pop(drop_p, None)

        save_json("apt-state.json", apt)
        sys.exit(0)

    if subcmd in ("remove", "purge"):
        # Realistic apt-get behavior: unknown / not-installed package exits 100!
        for pkg in pkg_specs:
            if pkg not in apt["packages"]:
                sys.stderr.write(f"E: Unable to locate package {{pkg}}\\n")
                sys.exit(100)
        # Model APT reverse-dependency cascade: removing a package also removes installed packages
        # that depend on it (e.g. removing a dep of coolwsd cascades to coolwsd and code-brand).
        def parse_dep_names_mock(raw):
            names = set()
            for part in re.split(r"[,|]", raw or ""):
                tok = part.strip().split("(", 1)[0].split(":", 1)[0].strip()
                if tok:
                    names.add(tok)
            return names
        to_remove = list(pkg_specs)
        seen_remove = set(to_remove)
        queue = list(to_remove)
        while queue:
            cur = queue.pop()
            for other, oinfo in apt["packages"].items():
                if other in seen_remove or oinfo.get("status") != "installed":
                    continue
                if cur in parse_dep_names_mock(oinfo.get("depends", "")):
                    seen_remove.add(other)
                    to_remove.append(other)
                    queue.append(other)
        for pkg in to_remove:
            info = apt["packages"].get(pkg)
            if not info:
                continue
            if pkg == "coolwsd":
                (ROOT / "usr/lib/systemd/system/coolwsd.service").unlink(missing_ok=True)
            if subcmd == "purge":
                apt["packages"].pop(pkg, None)
                if pkg == "coolwsd":
                    shutil.rmtree(ROOT / "etc/coolwsd", ignore_errors=True)
            else:
                # coolwsd has conffiles -> config-files; code-brand has no conffiles -> removed completely.
                if pkg == "coolwsd":
                    info["status"] = "config-files"
                else:
                    apt["packages"].pop(pkg, None)
        save_json("apt-state.json", apt)
        sys.exit(0)

    sys.exit(0)

if CMD in ("php", "php8.4", "php8.3"):
    with (ROOT / "occ-env.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({{
            "keys": sorted(os.environ.keys()),
            "has_master_pass": "MASTER_PASS" in os.environ,
            "args": ARGS,
        }}) + "\\n")

    occ_cfg = load_json("occ-config.json", {{}})
    nc = load_json("nextcloud-occ.json", {{"enabled_apps": {{}}, "disabled_apps": {{}}, "app_config": {{}}, "activated": 0, "activate_calls": []}})
    nc.setdefault("disabled_apps", {{}})
    occ_args = ARGS[1:] if ARGS and ARGS[0].endswith("/occ") else ARGS
    if not occ_args:
        sys.exit(1)
    cmd = occ_args[0]

    if occ_cfg.get("fail_all"):
        sys.stderr.write("Nextcloud is in maintenance mode\\n")
        sys.exit(1)
    if cmd == "status":
        if occ_cfg.get("fail_status"):
            sys.stderr.write("Nextcloud status error\\n")
            sys.exit(1)
        print("  - installed: true")
        sys.exit(0)
    if cmd == "app:list":
        if occ_cfg.get("fail_app_list"):
            sys.stderr.write("Database error listing apps\\n")
            sys.exit(1)
        if occ_cfg.get("bad_app_list_json"):
            print("{{not-valid-json")
            sys.exit(0)
        print(json.dumps({{"enabled": nc["enabled_apps"], "disabled": nc["disabled_apps"]}}))
        sys.exit(0)
    if cmd == "config:list":
        app = occ_args[1] if len(occ_args) > 1 and not occ_args[1].startswith("-") else "all"
        if occ_cfg.get("fail_config_list") or occ_cfg.get("fail_get_keys"):
            sys.stderr.write(f"Database error listing config for {{app}}\\n")
            sys.exit(1)
        if occ_cfg.get("make_nc_receipt_dir_readonly"):
            nc_dir_path = ROOT / "var/lib/aetherflow/collabora"
            nc_dir_path.mkdir(parents=True, exist_ok=True)
            nc_dir_path.chmod(0o500)
        app_vals = nc["app_config"].get(app, {{}})
        # Match PHP json_encode([]) for empty app config.
        payload = app_vals if app_vals else []
        print(json.dumps({{"apps": {{app: payload}}}}))
        sys.exit(0)
    if cmd in ("app:enable", "app:install"):
        app = occ_args[1]
        if occ_cfg.get("fail_enable"):
            sys.stderr.write("Could not enable app\\n")
            sys.exit(1)
        if cmd == "app:enable" and occ_cfg.get("need_install") and app not in nc["enabled_apps"] and app not in nc["disabled_apps"]:
            sys.stderr.write("App not downloaded yet\\n")
            sys.exit(1)
        ver = nc["disabled_apps"].pop(app, "8.5.0")
        nc["enabled_apps"][app] = ver
        save_json("nextcloud-occ.json", nc)
        sys.exit(0)
    if cmd == "app:disable":
        app = occ_args[1]
        ver = nc["enabled_apps"].pop(app, None)
        if ver is not None:
            nc["disabled_apps"][app] = ver
        save_json("nextcloud-occ.json", nc)
        sys.exit(0)
    if cmd == "config:app:get":
        app, key = occ_args[1], occ_args[2]
        if key in occ_cfg.get("fail_get_keys", []):
            sys.stderr.write(f"Database error reading {{key}}\\n")
            sys.exit(1)
        val = nc["app_config"].get(app, {{}}).get(key)
        if val is None:
            sys.exit(1)
        print(val)
        sys.exit(0)
    if cmd == "config:app:set":
        app, key = occ_args[1], occ_args[2]
        if key in occ_cfg.get("fail_set_keys", []):
            sys.stderr.write(f"Database error writing {{key}}\\n")
            sys.exit(1)
        val = ""
        for a in occ_args[3:]:
            if a.startswith("--value="):
                val = a.split("=", 1)[1]
        nc["app_config"].setdefault(app, {{}})[key] = val
        save_json("nextcloud-occ.json", nc)
        sys.exit(0)
    if cmd == "config:app:delete":
        app, key = occ_args[1], occ_args[2]
        nc["app_config"].setdefault(app, {{}}).pop(key, None)
        save_json("nextcloud-occ.json", nc)
        sys.exit(0)
    if cmd == "richdocuments:activate-config":
        if occ_cfg.get("fail_activate"):
            sys.stderr.write("Could not reach discovery endpoint\\n")
            sys.exit(1)
        cb_opt = None
        for a in occ_args[1:]:
            if a.startswith("--callback-url="):
                cb_opt = a.split("=", 1)[1]
        # Model ActivateConfig.php: without --callback-url, resets wopi_callback_url to "".
        if cb_opt is not None:
            nc["app_config"].setdefault("richdocuments", {{}})["wopi_callback_url"] = cb_opt
        else:
            nc["app_config"].setdefault("richdocuments", {{}})["wopi_callback_url"] = ""
        # Model AetherFlow Nextcloud where overwrite.cli.url=http://localhost fails WOPI callback
        # verification when wopi_callback_url is empty or localhost.
        if occ_cfg.get("strict_wopi_callback"):
            eff_cb = nc["app_config"].get("richdocuments", {{}}).get("wopi_callback_url", "")
            if not eff_cb or eff_cb.startswith("http://localhost"):
                sys.stderr.write("Failed to verify WOPI connectivity: callback URL http://localhost rejected by coolwsd\\n")
                sys.exit(1)
        # Model autoConfigurePublicUrl() overwriting public_wopi_url from discovery response.
        if occ_cfg.get("activate_public_wopi_url"):
            nc["app_config"].setdefault("richdocuments", {{}})["public_wopi_url"] = occ_cfg["activate_public_wopi_url"]
        nc["activated"] = int(nc.get("activated", 0)) + 1
        nc.setdefault("activate_calls", []).append(occ_args[1:])
        save_json("nextcloud-occ.json", nc)
        sys.exit(0)
    sys.exit(0)

if CMD == "flock":
    real_flock = shutil.which("flock", path="/usr/bin:/bin")
    if real_flock:
        os.execv(real_flock, [real_flock, *ARGS])
    sys.exit(0)

sys.stderr.write(f"Unhandled mock command: {{CMD}} {{ARGS!r}}\\n")
sys.exit(1)
"""

CURL_SHIM_TEMPLATE = """#!/bin/sh
ROOT={root_quoted}
out_file=""
write_fmt=""
url=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o|--output)
            out_file="$2"
            shift 2
            ;;
        -w|--write-out)
            write_fmt="$2"
            shift 2
            ;;
        http://*|https://*)
            url="$1"
            shift
            ;;
        *)
            shift
            ;;
    esac
done

case "$url" in
    *collaboraonline-release-keyring.gpg*)
        if [ "${{TEST_TAMPER_KEY:-0}}" = "1" ]; then
            if [ -n "$out_file" ]; then
                printf 'TAMPERED-KEYRING-BYTES' > "$out_file"
            else
                printf 'TAMPERED-KEYRING-BYTES'
            fi
        else
            if [ -n "$out_file" ]; then
                cp -- "$ROOT/fixture-keyring.gpg" "$out_file"
            else
                cat -- "$ROOT/fixture-keyring.gpg"
            fi
        fi
        exit 0
        ;;
    */hosting/discovery*)
        active=0
        if [ -f "$ROOT/systemd-active" ]; then
            active=1
        fi
        port="9980"
        dropin="$ROOT/etc/systemd/system/coolwsd.service.d/20-aetherflow-port.conf"
        if [ -f "$dropin" ]; then
            p="$(sed -nE 's/^[[:space:]]*ExecStart=.*--port(=|[[:space:]]+)([0-9]+).*/\\2/p' "$dropin" | tail -n 1)"
            [ -n "$p" ] && port="$p"
        fi
        mode="${{TEST_READINESS_MODE:-ok}}"
        case "$url" in
            *"127.0.0.1:${{port}}/hosting/discovery"*) port_ok=1 ;;
            *) port_ok=0 ;;
        esac
        if [ "$active" -ne 1 ] || [ "$port_ok" -ne 1 ] || [ "$mode" = "refused" ]; then
            [ "$write_fmt" = "%{{http_code}}" ] && printf '000'
            exit 7
        fi
        code="200"
        body_src="$ROOT/fixture-discovery.xml"
        if [ "$mode" = "html" ]; then
            body_src="$ROOT/fixture-discovery-html.txt"
        elif [ "$mode" = "bad_xml" ]; then
            body_src="$ROOT/fixture-discovery-bad.xml"
        elif [ "$mode" = "503" ]; then
            body_src="$ROOT/fixture-discovery-503.txt"
            code="503"
        fi
        if [ -n "$out_file" ] && [ "$out_file" != "/dev/null" ]; then
            cp -- "$body_src" "$out_file"
        elif [ -z "$out_file" ]; then
            cat -- "$body_src"
        fi
        if [ "$write_fmt" = "%{{http_code}}" ]; then
            printf '%s' "$code"
            exit 0
        fi
        [ "$code" = "200" ] && exit 0 || exit 22
        ;;
esac
exit 22
"""


class CollaboraFixture:
    """Disposable filesystem + mocked host toolchain for Collabora lifecycle tests."""

    def __init__(self, mem_total_kb: int = 8388608, mem_avail_kb: int = 6291456) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="af-collabora-test-", dir="/var/tmp")
        self.root = Path(self._tmp.name)
        for rel in (
            "mock-bin",
            "root",
            "tmp",
            "opt/AetherFlow/packages",
            "etc/apt/keyrings",
            "etc/apt/sources.list.d",
            "etc/apt/apt.conf.d",
            "etc/apache2/sites-available",
            "etc/systemd/system",
            "usr/lib/systemd/system",
            "lib/systemd/system",
            "usr/bin",
            "var/lib/aetherflow/apt-reinstall-required",
            "var/log/aetherflow",
            "var/backups",
            "install",
            "proc",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        (self.root / "etc/os-release").write_text(
            'ID=debian\nVERSION_ID="12"\nVERSION_CODENAME=bookworm\n',
            encoding="utf-8",
        )
        (self.root / "fixture-keyring.gpg").write_bytes(FIXTURE_KEY_BYTES)
        (self.root / "fixture-discovery.xml").write_text(WOPI_DISCOVERY_XML, encoding="utf-8")
        (self.root / "fixture-discovery-html.txt").write_text(
            "<!DOCTYPE html><html><body>Apache Default Page</body></html>",
            encoding="utf-8",
        )
        (self.root / "fixture-discovery-bad.xml").write_text(
            "<not-wopi><ok/></not-wopi>",
            encoding="utf-8",
        )
        (self.root / "fixture-discovery-503.txt").write_text(
            "Service Unavailable",
            encoding="utf-8",
        )
        self.set_meminfo(mem_total_kb, mem_avail_kb)
        self._setup_mocks()
        self._setup_common_and_scripts()

    def close(self) -> None:
        self._tmp.cleanup()

    def set_meminfo(self, mem_total_kb: int, mem_avail_kb: int) -> None:
        (self.root / "proc/meminfo").write_text(
            f"MemTotal:       {mem_total_kb} kB\n"
            f"MemFree:        {mem_avail_kb // 2} kB\n"
            f"MemAvailable:   {mem_avail_kb} kB\n",
            encoding="utf-8",
        )

    def set_occ_config(self, **cfg: object) -> None:
        (self.root / "occ-config.json").write_text(json.dumps(cfg, indent=2), encoding="utf-8")

    def set_apt_config(self, **cfg: object) -> None:
        (self.root / "apt-config.json").write_text(json.dumps(cfg, indent=2), encoding="utf-8")

    def setup_nextcloud(
        self,
        pre_enabled: bool = False,
        pre_disabled: bool = False,
        prev_wopi_url: str = "",
        prev_public_wopi_url: str = "",
        prev_callback_url: str = "",
    ) -> None:
        (self.root / "install/.nextcloud.lock").write_text("", encoding="utf-8")
        nc_dir = self.root / "var/www/nextcloud"
        (nc_dir / "config").mkdir(parents=True, exist_ok=True)
        (nc_dir / "occ").write_text("#!/usr/bin/env php\n", encoding="utf-8")
        (nc_dir / "config/config.php").write_text("<?php $CONFIG = [];\n", encoding="utf-8")
        state: dict = {
            "enabled_apps": {},
            "disabled_apps": {},
            "app_config": {},
            "activated": 0,
            "activate_calls": [],
        }
        if pre_enabled:
            state["enabled_apps"]["richdocuments"] = "8.4.0"
        elif pre_disabled:
            state["disabled_apps"]["richdocuments"] = "8.4.0"
        if prev_wopi_url:
            state["app_config"].setdefault("richdocuments", {})["wopi_url"] = prev_wopi_url
        if prev_public_wopi_url:
            state["app_config"].setdefault("richdocuments", {})["public_wopi_url"] = prev_public_wopi_url
        if prev_callback_url:
            state["app_config"].setdefault("richdocuments", {})["wopi_callback_url"] = prev_callback_url
        (self.root / "nextcloud-occ.json").write_text(json.dumps(state, indent=2), encoding="utf-8")

    def rewrite(self, source: str) -> str:
        prefixes = (
            "/opt/",
            "/var/",
            "/etc/",
            "/usr/lib/systemd/system/",
            "/lib/systemd/system/",
            "/usr/bin/php8.4",
            "/usr/bin/php8.5",
            "/usr/bin/php8.3",
            "/install/",
            ":-/install}",
            "/proc/meminfo",
        )
        mapping = [
            (p, f":-{self.root}/install}}" if p == ":-/install}" else str(self.root) + p)
            for p in prefixes
        ]
        return replace_paths_once(source, mapping)

    def _setup_mocks(self) -> None:
        rendered = MOCK_BINARY_TEMPLATE.format(
            python=sys.executable,
            root=str(self.root),
            tests_dir=str(Path(__file__).resolve().parent),
            vendor_xml=VENDOR_COOLWSD_XML,
            expected_fpr=EXPECTED_FPR,
        )
        for name in (
            "apt-get",
            "apt-cache",
            "apt-mark",
            "dpkg",
            "dpkg-query",
            "php",
        ):
            _write_executable(self.root / "mock-bin" / name, rendered)
        rq = json.dumps(str(self.root))
        # Fast /bin/sh shims for high-frequency commands & readiness checks.
        _write_executable(
            self.root / "mock-bin/curl",
            CURL_SHIM_TEMPLATE.format(root_quoted=rq),
        )
        _write_executable(
            self.root / "mock-bin/systemctl",
            f"""#!/bin/sh
ROOT={rq}
printf '%s\\n' "$*" >> "$ROOT/systemctl-calls.log"
printf 'systemctl %s\\n' "$*" >> "$ROOT/events.log"
sub="$1"
case "$sub" in
    daemon-reload|reset-failed) exit 0 ;;
    mask)
        if [ "${{TEST_FAIL_MASK:-0}}" = "1" ]; then
            echo "Failed to mask unit." >&2
            exit 1
        fi
        : > "$ROOT/systemd-masked"
        exit 0
        ;;
    unmask) rm -f "$ROOT/systemd-masked"; exit 0 ;;
    is-active)
        if [ -f "$ROOT/systemd-active" ] && [ "${{TEST_FAIL_ACTIVE:-0}}" != "1" ]; then
            case " $* " in *" --quiet "*) ;; *) echo active ;; esac
            exit 0
        fi
        case " $* " in *" --quiet "*) ;; *) echo inactive ;; esac
        exit 3
        ;;
    is-enabled)
        if [ -f "$ROOT/systemd-enabled" ]; then
            case " $* " in *" --quiet "*) ;; *) echo enabled ;; esac
            exit 0
        fi
        case " $* " in *" --quiet "*) ;; *) echo disabled ;; esac
        exit 1
        ;;
    show)
        if [ -f "$ROOT/systemd-active" ]; then a=active; pid=4321; else a=inactive; pid=0; fi
        if [ -f "$ROOT/systemd-enabled" ]; then e=enabled; else e=disabled; fi
        printf 'LoadState=loaded\\nActiveState=%s\\nMainPID=%s\\nUnitFileState=%s\\n' "$a" "$pid" "$e"
        exit 0
        ;;
    stop) rm -f "$ROOT/systemd-active"; exit 0 ;;
    enable)
        : > "$ROOT/systemd-enabled"
        case " $* " in *" --now "*) : > "$ROOT/systemd-active" ;; esac
        exit 0
        ;;
    disable) rm -f "$ROOT/systemd-enabled"; exit 0 ;;
    start|restart)
        if [ -f "$ROOT/systemd-masked" ]; then
            echo "Failed to $sub coolwsd.service: Unit coolwsd.service is masked." >&2
            exit 1
        fi
        if [ "$sub" = "restart" ] && [ "${{TEST_FAIL_RESTART:-0}}" = "1" ]; then
            rm -f "$ROOT/systemd-active"
            echo "Job failed." >&2
            exit 1
        fi
        : > "$ROOT/systemd-active"
        exit 0
        ;;
esac
exit 0
""",
        )
        _write_executable(
            self.root / "mock-bin/gpg",
            f"""#!/bin/sh
case " $* " in
    *" --dearmor "*)
        out=""
        prev=""
        last=""
        for a in "$@"; do
            [ "$prev" = "-o" ] && out="$a"
            prev="$a"
            last="$a"
        done
        cp -- "$last" "$out"
        exit 0
        ;;
    *" --show-keys "*)
        fpr="${{TEST_GPG_FPR:-{EXPECTED_FPR}}}"
        printf 'pub:-:2048:1:D8915E456E7C440E:1750189145:::-:::scESC::::::23::0:\\n'
        printf 'fpr:::::::::%s:\\n' "$fpr"
        printf 'uid:-::::1750189145::9482207FA807E441F1B919C958913A3B476AD4BE::Collabora:::\\n'
        printf 'sub:-:2048:1:F82AA27C59E60D6B:1750189145::::::e::::::23:\\n'
        printf 'fpr:::::::::DA592661C6048494D8458CBDF82AA27C59E60D6B:\\n'
        if [ -n "${{TEST_GPG_EXTRA_FPR:-}}" ]; then
            printf 'pub:-:2048:1:DEADBEEFDEADBEEF:1750189145:::-:::scESC::::::23::0:\\n'
            printf 'fpr:::::::::%s:\\n' "$TEST_GPG_EXTRA_FPR"
        fi
        exit 0
        ;;
esac
exit 0
""",
        )
        _write_executable(
            self.root / "mock-bin/sudo",
            """#!/bin/sh
while [ "$#" -gt 0 ]; do
    case "$1" in
        -u) shift 2 ;;
        --) shift; break ;;
        -*) shift ;;
        *) break ;;
    esac
done
exec "$@"
""",
        )
        _write_executable(
            self.root / "mock-bin/runuser",
            f"""#!/bin/sh
printf '%s\\n' "$*" >> {json.dumps(str(self.root / "runuser-calls.log"))}
while [ "$#" -gt 0 ]; do
    case "$1" in
        -u) shift 2 ;;
        --) shift; break ;;
        -*) shift ;;
        *) break ;;
    esac
done
exec "$@"
""",
        )
        _write_executable(
            self.root / "mock-bin/id",
            f"""#!/bin/sh
ROOT={rq}
if [ "$1" = "-u" ] && [ -n "$2" ]; then
    [ -f "$ROOT/users/$2" ] && {{ echo 998; exit 0; }}
    exit 1
fi
if [ "$1" = "-gn" ] && [ -n "$2" ]; then
    [ -f "$ROOT/users/$2" ] && {{ echo "$2"; exit 0; }}
    exit 1
fi
echo 0
exit 0
""",
        )
        _write_executable(
            self.root / "mock-bin/getent",
            f"""#!/bin/sh
ROOT={rq}
if [ "$1" = "passwd" ] && [ -f "$ROOT/users/$2" ]; then
    home="$(cat "$ROOT/users/$2")"
    printf '%s:x:998:998::%s:/usr/sbin/nologin\\n' "$2" "$home"
    exit 0
fi
if [ "$1" = "group" ] && [ -f "$ROOT/groups/$2" ]; then
    printf '%s:x:998:\\n' "$2"
    exit 0
fi
exit 2
""",
        )
        _write_executable(
            self.root / "mock-bin/userdel",
            f'#!/bin/sh\nROOT={rq}\nlast=""\nfor a in "$@"; do last="$a"; done\nrm -f "$ROOT/users/$last"\nexit 0\n',
        )
        _write_executable(
            self.root / "mock-bin/groupdel",
            f'#!/bin/sh\nROOT={rq}\nlast=""\nfor a in "$@"; do last="$a"; done\nrm -f "$ROOT/groups/$last"\nexit 0\n',
        )
        _write_executable(
            self.root / "mock-bin/hostname",
            f'#!/bin/sh\nprintf \'{{"cmd":"hostname","args":[]}}\\n\' >> {json.dumps(str(self.root / "commands.jsonl"))}\necho aetherflow-test\nexit 0\n',
        )
        _write_executable(
            self.root / "mock-bin/chown",
            f'#!/bin/sh\nprintf \'%s\\n\' "$*" >> {json.dumps(str(self.root / "chown-calls.log"))}\nexit 0\n',
        )
        _write_executable(self.root / "mock-bin/mountpoint", "#!/bin/sh\nexit 1\n")
        _write_executable(self.root / "mock-bin/sleep", "#!/bin/sh\nexit 0\n")
        # Rebased PHP 8.4 binary path used by detect_nextcloud_php_bin
        _write_executable(self.root / "usr/bin/php8.4", rendered)

    def _setup_common_and_scripts(self) -> None:
        global _CACHED_COMMON_HELPERS, _CACHED_INSTALL_SOURCE, _CACHED_REMOVE_SOURCE
        if _CACHED_COMMON_HELPERS is None:
            _CACHED_COMMON_HELPERS = installer_common_functions(
                "verify_deb_installed",
                "write_config_file",
                "purge_systemd_unit",
                "purge_system_user",
                "purge_app_backups",
                "lock_path",
                "retained_lock_path",
                "legacy_swizzin_lock_path",
                "remove_legacy_swizzin_lock",
                "has_lock",
                "write_lock",
                "remove_lock",
                "report_progress",
            )
        if _CACHED_INSTALL_SOURCE is None:
            _CACHED_INSTALL_SOURCE = INSTALL_SCRIPT.read_text(encoding="utf-8")
        if _CACHED_REMOVE_SOURCE is None:
            _CACHED_REMOVE_SOURCE = REMOVE_SCRIPT.read_text(encoding="utf-8")
        helpers = self.rewrite(_CACHED_COMMON_HELPERS)
        common_body = (
            'export LOCK_DIR="${LOCK_DIR:-' + str(self.root / "install") + '}"\n'
            'export AF_TEST_DISABLE_DETACHED_HELPERS=1\n'
            'export AF_CERTBOT_SYNC_BIN="' + str(self.root / "usr/local/bin/af-certbot-sync") + '"\n'
            'require_root() { :; }\n'
            'get_base_domain() { printf \'%s\\n\' "${AETHERFLOW_BASE_DOMAIN:-}"; }\n'
            'timestamp() { date "+%Y-%m-%d %H:%M:%S"; }\n'
            'log() {\n'
            '    local target="${LOGFILE:-/dev/null}"\n'
            '    [[ "$target" != "/dev/null" ]] || return 0\n'
            '    mkdir -p "$(dirname "$target")"\n'
            '    printf \'[%s] %s\\n\' "$(timestamp)" "$*" >> "$target"\n'
            '}\n'
            'log_info() { log "[INFO] $*"; }\n'
            'log_warn() { log "[WARN] $*"; }\n'
            'log_error() { log "[ERROR] $*"; }\n'
            'print_info() { printf \'[INFO] %s\\n\' "$*"; log_info "$*"; }\n'
            'print_warn() { printf \'[WARN] %s\\n\' "$*" >&2; log_warn "$*"; }\n'
            'print_error() { printf \'[ERROR] %s\\n\' "$*" >&2; log_error "$*"; }\n'
            + helpers
        )
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(common_body, encoding="utf-8")

        self.install_script = self.root / "installpackage-collabora"
        self.install_script.write_text(
            self.rewrite(_CACHED_INSTALL_SOURCE),
            encoding="utf-8",
        )
        self.install_script.chmod(0o755)

        self.remove_script = self.root / "removepackage-collabora"
        self.remove_script.write_text(
            self.rewrite(_CACHED_REMOVE_SOURCE),
            encoding="utf-8",
        )
        self.remove_script.chmod(0o755)

    def _base_env(self) -> dict[str, str]:
        # Strictly allowlisted hermetic environment (never **os.environ, never inherit LOCK_DIR/LOGFILE).
        sys_path = os.environ.get("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        py_dir = str(Path(sys.executable).parent)
        path_parts = [str(self.root / "mock-bin"), py_dir, sys_path]
        return {
            "PATH": ":".join(dict.fromkeys(path_parts)),
            "HOME": str(self.root / "root"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "TMPDIR": str(self.root / "tmp"),
            "TEST_ROOT": str(self.root),
            "AETHERFLOW_FS_ROOT": str(self.root),
        }

    def run_install(self, use_fixture_key_sha: bool = True, **extra_env: str | None) -> subprocess.CompletedProcess[str]:
        env = self._base_env()
        env.update(
            {
                "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
                "AF_READINESS_ATTEMPTS": "2",
                "AETHERFLOW_BASE_DOMAIN": "example.com",
                "MASTER_USER": "admin",
                "MASTER_PASS": "MasterSeedSecret_99!",
            }
        )
        if use_fixture_key_sha:
            env["AF_COLLABORA_KEY_SHA256"] = FIXTURE_KEY_SHA256
        for k, v in extra_env.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        return subprocess.run(
            ["bash", str(self.install_script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=180,
        )

    def run_remove(self, **extra_env: str | None) -> subprocess.CompletedProcess[str]:
        env = self._base_env()
        env["MASTER_PASS"] = "MasterSeedSecret_99!"
        for k, v in extra_env.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        return subprocess.run(
            ["bash", str(self.remove_script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=180,
        )

    @property
    def xml_path(self) -> Path:
        return self.root / "etc/coolwsd/coolwsd.xml"

    @property
    def dropin_path(self) -> Path:
        return self.root / "etc/systemd/system/coolwsd.service.d/20-aetherflow-port.conf"

    @property
    def sources_path(self) -> Path:
        return self.root / "etc/apt/sources.list.d/collaboraonline.sources"

    @property
    def keyring_path(self) -> Path:
        return self.root / "etc/apt/keyrings/collaboraonline-release-keyring.gpg"

    @property
    def receipt_path(self) -> Path:
        return self.root / "var/lib/collabora/.af-version"

    @property
    def port_receipt_path(self) -> Path:
        return self.root / "var/lib/collabora/port"

    @property
    def nc_receipt_path(self) -> Path:
        return self.root / "var/lib/aetherflow/collabora/nextcloud-integration.json"

    @property
    def nc_receipt_corrupt_path(self) -> Path:
        return self.root / "var/lib/aetherflow/collabora/nextcloud-integration.json.corrupt"

    @property
    def apparmor_local_path(self) -> Path:
        return self.root / "etc/apparmor.d/local/usr.bin.coolwsd"

    def events(self) -> list[str]:
        p = self.root / "events.log"
        if not p.exists():
            return []
        return [line.strip() for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    @property
    def legacy_nc_receipt_path(self) -> Path:
        return self.root / "var/lib/collabora/nextcloud-integration.json"

    @property
    def apt_owned_receipt_path(self) -> Path:
        return self.root / "var/lib/aetherflow/collabora/apt-installed-packages.json"

    @property
    def legacy_apt_owned_receipt_path(self) -> Path:
        return self.root / "var/lib/collabora/apt-installed-packages.json"

    @property
    def managed_state_path(self) -> Path:
        return self.root / "var/lib/collabora/wopi-managed.json"

    def systemctl_calls(self) -> list[str]:
        p = self.root / "systemctl-calls.log"
        if not p.exists():
            return []
        return [line.strip() for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    @property
    def admin_pass_path(self) -> Path:
        return self.root / "var/lib/collabora/admin-console.password"

    @property
    def lock_path(self) -> Path:
        return self.root / "install/.collabora.lock"

    @property
    def retained_path(self) -> Path:
        return self.root / "install/.collabora.retained"

    def commands(self) -> list[dict]:
        p = self.root / "commands.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def occ_envs(self) -> list[dict]:
        p = self.root / "occ-env.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines() if line.strip()]

    def apt_state(self) -> dict:
        p = self.root / "apt-state.json"
        return json.loads(p.read_text(encoding="utf-8")) if p.exists() else {"packages": {}}

    def nc_state(self) -> dict:
        p = self.root / "nextcloud-occ.json"
        return json.loads(p.read_text(encoding="utf-8")) if p.exists() else {}


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class CollaboraInstallerTests(unittest.TestCase):
    def test_fresh_install_configures_repo_conffile_opts_xml_wopi_post_allow_and_lok_allow(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res = fx.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Monotonic progress milestones ending at 100
        progress = [int(m) for m in re.findall(r"\[PROGRESS:(\d+)\]", res.stdout)]
        self.assertGreaterEqual(len(progress), 7)
        self.assertEqual(progress[-1], 100)
        self.assertEqual(progress, sorted(progress))

        # Non-interactive conffile options (including --force-confmiss) asserted on real coolwsd install
        cool_installs = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"] and "coolwsd" in c["args"]
        ]
        self.assertTrue(cool_installs)
        self.assertIn("Dpkg::Options::=--force-confdef", cool_installs[0])
        self.assertIn("Dpkg::Options::=--force-confold", cool_installs[0])
        self.assertIn("Dpkg::Options::=--force-confmiss", cool_installs[0])

        # Runtime mask applied before apt-get install and unmasked before restart
        sc_calls = fx.systemctl_calls()
        self.assertIn("mask --runtime coolwsd.service", sc_calls)
        self.assertIn("unmask --runtime coolwsd.service", sc_calls)
        self.assertLess(
            sc_calls.index("mask --runtime coolwsd.service"),
            sc_calls.index("unmask --runtime coolwsd.service"),
        )
        self.assertLess(
            sc_calls.index("unmask --runtime coolwsd.service"),
            sc_calls.index("restart coolwsd.service"),
        )
        self.assertFalse((fx.root / "systemd-masked").exists())

        # Signed DEB822 repo + keyring
        self.assertTrue(fx.keyring_path.is_file())
        self.assertEqual(fx.keyring_path.stat().st_mode & 0o777, 0o644)
        self.assertTrue(fx.sources_path.is_file())
        sources_text = fx.sources_path.read_text(encoding="utf-8")
        self.assertIn("Types: deb", sources_text)
        self.assertIn("URIs: https://www.collaboraoffice.com/repos/CollaboraOnline/CODE-deb", sources_text)
        self.assertIn("Suites: ./", sources_text)
        self.assertIn("Architectures: amd64", sources_text)
        self.assertIn(f"Signed-By: {fx.keyring_path}", sources_text)

        # /etc/coolwsd mode 0755, coolwsd.xml mode 0600, chown invoked with -h
        self.assertEqual((fx.root / "etc/coolwsd").stat().st_mode & 0o777, 0o755)
        self.assertEqual(fx.xml_path.stat().st_mode & 0o777, 0o600)
        chown_log = (fx.root / "chown-calls.log").read_text(encoding="utf-8")
        self.assertIn("-h cool:cool", chown_log)

        # coolwsd.xml preserves upstream XML comments
        xml_text = fx.xml_path.read_text(encoding="utf-8")
        self.assertIn("<!-- Upstream top-level comment that must be preserved -->", xml_text)
        self.assertIn("<!-- Upstream network comment -->", xml_text)
        self.assertIn("<!-- Upstream post_allow example comment -->", xml_text)
        self.assertIn("<!-- SSL off-load can be done in a proxy -->", xml_text)

        # coolwsd.xml verified with ElementTree
        xml_root = ET.fromstring(xml_text)
        self.assertEqual(xml_root.findtext("./net/proto"), "IPv4")
        self.assertEqual(xml_root.findtext("./net/listen"), "loopback")
        self.assertEqual(xml_root.findtext("./ssl/enable"), "false")
        self.assertEqual(xml_root.findtext("./ssl/termination"), "true")
        self.assertEqual(xml_root.findtext("./server_name"), "collabora.example.com")
        self.assertEqual(xml_root.findtext("./num_prespawn_children"), "4")  # >= 4 GiB host keeps vendor default
        self.assertEqual(xml_root.findtext("./fetch_update_check"), "0")
        self.assertEqual(xml_root.findtext("./allow_update_popup"), "false")
        self.assertEqual(xml_root.findtext("./home_mode/enable"), "true")
        self.assertEqual(xml_root.findtext("./languagetool/enabled"), "false")
        self.assertEqual(xml_root.findtext("./deepl/enabled"), "false")
        self.assertEqual(xml_root.findtext("./remote_font_config/url") or "", "")

        # APT ownership receipt lives outside snapshotted /var/lib/collabora
        self.assertTrue(fx.apt_owned_receipt_path.is_file())
        self.assertFalse(fx.legacy_apt_owned_receipt_path.exists())
        self.assertEqual(fx.apt_owned_receipt_path.stat().st_mode & 0o777, 0o600)
        apt_owned = json.loads(fx.apt_owned_receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(
            apt_owned["packages"],
            ["collaboraoffice", "collaboraoffice-ure", "collaboraofficebasis-core"],
        )

        # net.post_allow restricted to loopback only (no RFC1918 ranges!)
        post_hosts = [el.text for el in xml_root.findall("./net/post_allow/host")]
        self.assertEqual(post_hosts, ["127.0.0.1/32", "::1/128"])

        # net.lok_allow MUST be present (denying all external hosts except WOPI hosts)
        lok_allow = xml_root.find("./net/lok_allow")
        self.assertIsNotNone(lok_allow)
        assert lok_allow is not None
        self.assertEqual(lok_allow.findall("host"), [])

        # Admin console disabled by default; plaintext password cleared
        self.assertEqual(xml_root.findtext("./admin_console/enable"), "false")
        self.assertEqual(xml_root.findtext("./admin_console/password") or "", "")

        # WOPI allow-list: single managed group with escaped regex host + aether.local alias; NO loopback entries
        wopi = xml_root.find("./storage/wopi")
        assert wopi is not None
        self.assertEqual(wopi.attrib.get("allow"), "true")
        self.assertEqual(wopi.findall("host"), [])
        alias_groups = wopi.find("alias_groups")
        assert alias_groups is not None
        self.assertEqual(alias_groups.attrib.get("mode"), "groups")
        groups = alias_groups.findall("group")
        self.assertEqual(len(groups), 1)
        self.assertEqual(groups[0].findtext("host"), r"https://nextcloud\.example\.com:443")
        self.assertEqual(
            [a.text for a in groups[0].findall("alias")],
            [r"http://nextcloud\.aether\.local:80"],
        )
        wopi_text = ET.tostring(wopi, encoding="unicode")
        self.assertNotIn("localhost", wopi_text)
        self.assertNotIn("127.0.0.1", wopi_text)

        # Systemd port drop-in & receipts & lock
        dropin_text = fx.dropin_path.read_text(encoding="utf-8")
        self.assertIn("ExecStart=\n", dropin_text)
        self.assertIn("--port=8456", dropin_text)
        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), "26.04.6.2-1")
        self.assertEqual(fx.port_receipt_path.read_text(encoding="utf-8").strip(), "8456")
        self.assertTrue(fx.lock_path.is_file())

    def test_confmiss_recovers_deleted_conffile_and_still_missing_fails_closed(self) -> None:
        # 1. Verify our mock genuinely models 26.04.6.2-1 postinst chown failure when coolwsd.xml
        #    is missing and --force-confmiss is NOT passed.
        fx0 = CollaboraFixture()
        self.addCleanup(fx0.close)
        (fx0.root / "apt-state.json").write_text(
            json.dumps({"packages": {"coolwsd": {"status": "config-files", "version": "26.04.6.2-1", "depends": ""}}}),
            encoding="utf-8",
        )
        raw_fail = subprocess.run(
            [str(fx0.root / "mock-bin/apt-get"), "install", "-y", "coolwsd"],
            env=fx0._base_env(),
            capture_output=True,
            text=True,
            timeout=180,
        )
        self.assertEqual(raw_fail.returncode, 100)
        self.assertIn("chown: cannot access '/etc/coolwsd/coolwsd.xml'", raw_fail.stderr)

        # 2. Deleted conffile (including coolwsd in config-files state) recovered on main install via --force-confmiss
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        fx1.set_apt_config(simulate_deleted_conffile=True, keep_conffile_missing=False)
        (fx1.root / "apt-state.json").write_text(
            json.dumps({"packages": {"coolwsd": {"status": "config-files", "version": "26.04.6.2-1", "depends": ""}}}),
            encoding="utf-8",
        )

        res1 = fx1.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        confmiss_cmds = [
            c["args"]
            for c in fx1.commands()
            if c["cmd"] == "apt-get" and "Dpkg::Options::=--force-confmiss" in c["args"]
        ]
        self.assertTrue(confmiss_cmds, "Expected --force-confmiss on main coolwsd install")
        self.assertTrue(fx1.xml_path.is_file())
        self.assertTrue(fx1.lock_path.is_file())

        # 3. Failed fresh install (readiness failure) -> rollback cleans up -> retry succeeds!
        fx_retry = CollaboraFixture()
        self.addCleanup(fx_retry.close)
        res_fail = fx_retry.run_install(TEST_READINESS_MODE="refused")
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertFalse(fx_retry.xml_path.exists())
        self.assertFalse(fx_retry.lock_path.exists())
        self.assertFalse((fx_retry.root / "systemd-masked").exists())
        # Rollback removed newly installed collaboraoffice* packages and purged residual coolwsd config-files state
        apt_after_fail = fx_retry.apt_state()["packages"]
        self.assertNotIn("coolwsd", apt_after_fail)
        self.assertNotIn("collaboraoffice", apt_after_fail)
        self.assertNotIn("collaboraofficebasis-core", apt_after_fail)
        self.assertNotIn("collaboraoffice-ure", apt_after_fail)

        # Retry succeeds cleanly
        res_retry = fx_retry.run_install(TEST_READINESS_MODE="ok")
        self.assertEqual(res_retry.returncode, 0, res_retry.stdout + res_retry.stderr)
        self.assertTrue(fx_retry.xml_path.is_file())
        self.assertTrue(fx_retry.lock_path.is_file())

        # 4. Still missing after --force-confmiss MUST fail closed (no skeleton fallback!)
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        fx2.set_apt_config(simulate_deleted_conffile=True, keep_conffile_missing=True)

        res2 = fx2.run_install()
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("missing after --force-confmiss", res2.stderr)
        self.assertFalse(fx2.xml_path.exists())
        self.assertFalse(fx2.lock_path.exists())

    def test_wopi_stale_domain_pruning_and_wildcard_filtering_preserve_operator_groups(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(AETHERFLOW_BASE_DOMAIN="old.example.com")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Operator adds a legitimate group, a subdomain regex group, and a dangerous wildcard group + wildcard alias
        xml_root = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        ag = xml_root.find("./storage/wopi/alias_groups")
        assert ag is not None
        g_ok = ET.SubElement(ag, "group")
        ET.SubElement(g_ok, "host", {"allow": "true"}).text = r"https://cloud2\.example\.org:443"
        ET.SubElement(g_ok, "alias").text = r"https://.*\.example\.org:443"
        ET.SubElement(g_ok, "alias").text = "https://.*:443"  # wildcard alias must be stripped
        g_wild = ET.SubElement(ag, "group")
        ET.SubElement(g_wild, "host", {"allow": "true"}).text = "^.*$"
        g_legacy_loop = ET.SubElement(ag, "group")
        ET.SubElement(g_legacy_loop, "host", {"allow": "true", "desc": "AetherFlow managed WOPI host"}).text = "http://127.0.0.1:8088"
        fx.xml_path.write_text(ET.tostring(xml_root, encoding="unicode"), encoding="utf-8")

        # Update with a new base domain
        res2 = fx.run_install(AF_PACKAGE_ACTION="update", AETHERFLOW_BASE_DOMAIN="new.example.net")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        updated = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        groups = updated.findall("./storage/wopi/alias_groups/group")
        hosts = [g.findtext("host") for g in groups]
        self.assertIn(r"https://nextcloud\.new\.example\.net:443", hosts)
        self.assertIn(r"https://cloud2\.example\.org:443", hosts)
        self.assertNotIn(r"https://nextcloud\.old\.example\.com:443", hosts)
        self.assertNotIn("^.*$", hosts)
        self.assertNotIn("http://127.0.0.1:8088", hosts)
        # Operator subdomain regex alias preserved, wildcard alias stripped
        op_group = next(g for g in groups if g.findtext("host") == r"https://cloud2\.example\.org:443")
        self.assertEqual([a.text for a in op_group.findall("alias")], [r"https://.*\.example\.org:443"])

    def test_without_base_domain_disables_ssl_termination_and_skips_nextcloud_integration(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False)

        res = fx.run_install(AETHERFLOW_BASE_DOMAIN="")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        xml_root = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        self.assertEqual(xml_root.findtext("./ssl/enable"), "false")
        self.assertEqual(xml_root.findtext("./ssl/termination"), "false")
        # Nextcloud occ MUST NOT have been called; warning with manual steps emitted
        self.assertEqual(fx.occ_envs(), [])
        self.assertFalse(fx.nc_receipt_path.exists())
        self.assertIn("No public base domain configured", res.stderr)
        self.assertIn("external access with TLS", res.stderr)

    def test_nextcloud_integration_scrubs_occ_env_uses_empty_allowlist_and_records_actual_public_url(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False, prev_callback_url="https://nextcloud.example.com")
        fx.set_occ_config(
            need_install=True,
            activate_public_wopi_url="https://collabora.example.com/",
        )

        res = fx.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Every occ invocation had a scrubbed environment (MASTER_PASS absent!)
        occ_envs = fx.occ_envs()
        self.assertTrue(occ_envs)
        for entry in occ_envs:
            self.assertFalse(entry["has_master_pass"], f"MASTER_PASS leaked to occ: {entry}")
            self.assertNotIn("MASTER_PASS", entry["keys"])
            self.assertNotIn("AF_OCC_APP_LIST", entry["keys"])

        # hostname -I was NEVER invoked
        self.assertFalse(any(c["cmd"] == "hostname" for c in fx.commands()))

        # Nextcloud configured with loopback internal wopi_url, external public_wopi_url, and empty wopi_allowlist
        nc = fx.nc_state()
        self.assertIn("richdocuments", nc["enabled_apps"])
        rc = nc["app_config"]["richdocuments"]
        self.assertEqual(rc["wopi_url"], "http://127.0.0.1:8456")
        self.assertEqual(rc["public_wopi_url"], "https://collabora.example.com/")
        self.assertNotIn("wopi_allowlist", rc)
        # activate-config preserved existing wopi_callback_url
        self.assertEqual(rc["wopi_callback_url"], "https://nextcloud.example.com")
        self.assertEqual(nc["activated"], 1)
        self.assertIn("--callback-url=https://nextcloud.example.com", nc["activate_calls"][0])

        # Receipt lives OUTSIDE snapshotted /var/lib/collabora and records ACTUAL post-activate-config public_wopi_url
        self.assertTrue(fx.nc_receipt_path.is_file())
        self.assertFalse(fx.legacy_nc_receipt_path.exists())
        receipt = json.loads(fx.nc_receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(fx.nc_receipt_path.stat().st_mode & 0o777, 0o600)
        self.assertTrue(receipt["app_enabled_by_installer"])
        self.assertEqual(receipt["settings"]["wopi_url"]["set"], "http://127.0.0.1:8456")
        self.assertEqual(receipt["settings"]["public_wopi_url"]["set"], "https://collabora.example.com/")
        self.assertNotIn("wopi_allowlist", receipt["settings"])

    def test_wopi_allowlist_override_validated_and_applied(self) -> None:
        # 1. Invalid allowlist (0.0.0.0/0 or junk) fails BEFORE apt-get
        for bad in ("0.0.0.0/0", "::/0", "not-a-cidr"):
            with self.subTest(bad=bad):
                fx_bad = CollaboraFixture()
                self.addCleanup(fx_bad.close)
                res_bad = fx_bad.run_install(AF_COLLABORA_WOPI_ALLOWLIST=bad)
                self.assertNotEqual(res_bad.returncode, 0)
                self.assertIn("AF_COLLABORA_WOPI_ALLOWLIST", res_bad.stderr)
                self.assertEqual([c for c in fx_bad.commands() if c["cmd"] == "apt-get"], [])

        # 2. Valid CIDR list applied and recorded in receipt
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False)

        res = fx.run_install(AF_COLLABORA_WOPI_ALLOWLIST="198.51.100.10/32, 2001:db8::1/128")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        rc = fx.nc_state()["app_config"]["richdocuments"]
        self.assertEqual(rc["wopi_allowlist"], "198.51.100.10/32,2001:db8::1/128")
        receipt = json.loads(fx.nc_receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(receipt["settings"]["wopi_allowlist"]["set"], "198.51.100.10/32,2001:db8::1/128")

    def test_occ_runuser_fallback_also_scrubs_env(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False)
        # Build a sudo-free PATH so run_nextcloud_occ genuinely takes the runuser branch.
        (fx.root / "mock-bin/sudo").unlink()
        safe_bin = fx.root / "no-sudo-bin"
        safe_bin.mkdir(parents=True, exist_ok=True)
        for tool in (
            "bash", "sh", "env", "awk", "sed", "grep", "cat", "cp", "rm", "mv",
            "mkdir", "rmdir", "mktemp", "tr", "chmod", "install", "head", "tail",
            "sha256sum", "date", "df", "sleep", "dirname", "basename", "touch",
            "flock", "python3", "uname", "wc", "sort", "cut", "find", "ln",
            "stat", "readlink", "tee", "timeout",
        ):
            found = shutil.which(tool)
            if found:
                (safe_bin / tool).symlink_to(found)
        no_sudo_path = f"{fx.root / 'mock-bin'}:{safe_bin}"

        res = fx.run_install(PATH=no_sudo_path)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        res_rm = fx.run_remove(DELETE_DATA="false", PATH=no_sudo_path)
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        runuser_log = fx.root / "runuser-calls.log"
        self.assertTrue(runuser_log.is_file(), "Expected runuser branch to execute when sudo is absent")
        self.assertIn("env -i", runuser_log.read_text(encoding="utf-8"))
        occ_envs = fx.occ_envs()
        self.assertTrue(occ_envs)
        for entry in occ_envs:
            self.assertFalse(entry["has_master_pass"], f"MASTER_PASS leaked via runuser: {entry}")

    def test_nextcloud_occ_failure_is_non_fatal_and_partial_failure_keeps_receipt(self) -> None:
        # 1. occ status failure skips cleanly without mutating
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        fx1.setup_nextcloud()
        fx1.set_occ_config(fail_status=True)

        res1 = fx1.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(fx1.lock_path.is_file())
        self.assertFalse(fx1.nc_receipt_path.exists())
        self.assertIn("occ status", res1.stderr)

        # 2. Mid-way config:app:set failure keeps receipt written BEFORE mutation so partial changes can be reverted
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        fx2.setup_nextcloud(pre_enabled=False)
        fx2.set_occ_config(fail_set_keys=["public_wopi_url"])

        res2 = fx2.run_install()
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertTrue(fx2.nc_receipt_path.is_file())
        receipt = json.loads(fx2.nc_receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(receipt["settings"]["wopi_url"]["previous"], "")
        self.assertEqual(receipt["settings"]["wopi_url"]["set"], "http://127.0.0.1:8456")

        # 3. Failed richdocuments:activate-config on first install is a non-fatal warning with manual env -i command
        fx3 = CollaboraFixture()
        self.addCleanup(fx3.close)
        fx3.setup_nextcloud(pre_enabled=False, prev_callback_url="https://nextcloud.example.com")
        fx3.set_occ_config(fail_activate=True)

        res3 = fx3.run_install()
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertIn("richdocuments:activate-config", res3.stderr)
        self.assertIn("env -i", res3.stderr)
        self.assertIn("--callback-url=https://nextcloud.example.com", res3.stderr)
        self.assertEqual(fx3.nc_state()["app_config"]["richdocuments"]["wopi_url"], "http://127.0.0.1:8456")
        self.assertEqual(fx3.nc_state()["app_config"]["richdocuments"]["public_wopi_url"], "https://collabora.example.com")
        self.assertTrue(fx3.nc_receipt_path.is_file())

    def test_admin_console_generates_random_password_file_and_never_reuses_master_pass(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res = fx.run_install(AF_COLLABORA_ENABLE_ADMIN_CONSOLE="1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        self.assertTrue(fx.admin_pass_path.is_file())
        self.assertEqual(fx.admin_pass_path.stat().st_mode & 0o777, 0o600)
        generated_pw = fx.admin_pass_path.read_text(encoding="utf-8").strip()
        self.assertGreaterEqual(len(generated_pw), 20)
        self.assertNotEqual(generated_pw, "MasterSeedSecret_99!")

        # Printed ONLY the path, NEVER the password
        self.assertIn(str(fx.admin_pass_path), res.stdout)
        self.assertNotIn(generated_pw, res.stdout + res.stderr)
        log_text = (fx.root / "var/log/aetherflow/install-collabora.log").read_text(encoding="utf-8")
        self.assertNotIn(generated_pw, log_text)

        # PBKDF2-SHA512 hash in coolwsd.xml matches the generated password
        xml_root = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        self.assertEqual(xml_root.findtext("./admin_console/enable"), "true")
        self.assertEqual(xml_root.findtext("./admin_console/password") or "", "")
        sec = xml_root.findtext("./admin_console/secure_password") or ""
        parts = sec.split(".")
        self.assertEqual(parts[:3], ["pbkdf2", "sha512", "10000"])
        dk = hashlib.pbkdf2_hmac("sha512", generated_pw.encode("utf-8"), bytes.fromhex(parts[3]), 10000, dklen=128)
        self.assertEqual(dk, bytes.fromhex(parts[4]))

        # Update with AF_COLLABORA_ENABLE_ADMIN_CONSOLE unset MUST preserve enabled admin console & hash!
        res_upd = fx.run_install(AF_PACKAGE_ACTION="update", TEST_COOLWSD_VERSION="26.04.7.1-1")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        xml_after = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        self.assertEqual(xml_after.findtext("./admin_console/enable"), "true")
        self.assertEqual(xml_after.findtext("./admin_console/secure_password"), sec)

    def test_admin_console_explicit_pass_validated_before_apt_and_never_leaked(self) -> None:
        # 1. Invalid explicit AF_CONFIG_PASS fails BEFORE apt-get
        fx_bad = CollaboraFixture()
        self.addCleanup(fx_bad.close)
        res_bad = fx_bad.run_install(AF_COLLABORA_ENABLE_ADMIN_CONSOLE="1", AF_CONFIG_PASS="   ")
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("AF_CONFIG_PASS", res_bad.stderr)
        self.assertEqual([c for c in fx_bad.commands() if c["cmd"] == "apt-get"], [])

        # 2. Set-but-empty AF_CONFIG_PASS is treated as unset (generates random password instead of failing)
        fx_empty = CollaboraFixture()
        self.addCleanup(fx_empty.close)
        res_empty = fx_empty.run_install(AF_COLLABORA_ENABLE_ADMIN_CONSOLE="1", AF_CONFIG_PASS="")
        self.assertEqual(res_empty.returncode, 0, res_empty.stdout + res_empty.stderr)
        self.assertTrue(fx_empty.admin_pass_path.is_file())
        self.assertGreaterEqual(len(fx_empty.admin_pass_path.read_text(encoding="utf-8").strip()), 20)

        # 3. Valid explicit AF_CONFIG_PASS hashes cleanly without leaking
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        secret = "CollaboraAdminSecret!77"
        res = fx.run_install(AF_COLLABORA_ENABLE_ADMIN_CONSOLE="true", AF_CONFIG_PASS=secret)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        xml_text = fx.xml_path.read_text(encoding="utf-8")
        xml_root = ET.fromstring(xml_text)
        sec = xml_root.findtext("./admin_console/secure_password") or ""
        parts = sec.split(".")
        dk = hashlib.pbkdf2_hmac("sha512", secret.encode("utf-8"), bytes.fromhex(parts[3]), 10000, dklen=128)
        self.assertEqual(dk, bytes.fromhex(parts[4]))
        self.assertNotIn(secret, xml_text)
        self.assertNotIn(secret, res.stdout + res.stderr)
        self.assertNotIn(secret, (fx.root / "commands.jsonl").read_text(encoding="utf-8"))
        # AF_CONFIG_PASS and AF_PASS MUST be unset before child commands (apt-get, etc.) run
        for cmd in fx.commands():
            self.assertFalse(cmd.get("has_af_config_pass"), f"AF_CONFIG_PASS leaked to child: {cmd}")
            self.assertFalse(cmd.get("has_af_pass"), f"AF_PASS leaked to child: {cmd}")

    def test_update_and_reinstall_preserve_operator_xml_and_nextcloud_and_support_new_port(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False, prev_callback_url="https://nextcloud.example.com")

        res1 = fx.run_install(AF_APP_PORT="8499", TEST_COOLWSD_VERSION="26.04.6.2-1")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(fx.nc_state()["activated"], 1)

        # Operator customizes coolwsd.xml fields & custom server_name & Nextcloud wopi_url
        xml_root = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        xml_root.find("./server_name").text = "office.custom.example"
        xml_root.find("./home_mode/enable").text = "false"
        xml_root.find("./languagetool/enabled").text = "true"
        xml_root.find("./deepl/enabled").text = "true"
        xml_root.find("./remote_font_config/url").text = "https://fonts.custom.example/fonts.json"
        xml_root.find("./num_prespawn_children").text = "6"
        fx.xml_path.write_text(ET.tostring(xml_root, encoding="unicode"), encoding="utf-8")

        nc = fx.nc_state()
        nc["app_config"]["richdocuments"]["wopi_url"] = "https://custom-office.example.net"
        (fx.root / "nextcloud-occ.json").write_text(json.dumps(nc, indent=2), encoding="utf-8")

        # Update without AF_APP_PORT preserves port 8499, operator coolwsd.xml, operator Nextcloud, and skips activate-config
        res2 = fx.run_install(AF_PACKAGE_ACTION="update", TEST_COOLWSD_VERSION="26.04.7.1-1")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        # NIT 6: coolwsd.xml existed before apt ran, so --force-confmiss MUST NOT be passed on update
        upd_installs = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"] and "coolwsd" in c["args"]
        ]
        self.assertGreaterEqual(len(upd_installs), 2)
        self.assertIn("Dpkg::Options::=--force-confmiss", upd_installs[0])
        self.assertNotIn("Dpkg::Options::=--force-confmiss", upd_installs[-1])
        self.assertIn("--port=8499", fx.dropin_path.read_text(encoding="utf-8"))
        self.assertEqual(fx.port_receipt_path.read_text(encoding="utf-8").strip(), "8499")

        upd_root = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        self.assertEqual(upd_root.findtext("./server_name"), "office.custom.example")
        self.assertEqual(upd_root.findtext("./home_mode/enable"), "false")
        self.assertEqual(upd_root.findtext("./languagetool/enabled"), "true")
        self.assertEqual(upd_root.findtext("./deepl/enabled"), "true")
        self.assertEqual(upd_root.findtext("./remote_font_config/url"), "https://fonts.custom.example/fonts.json")
        self.assertEqual(upd_root.findtext("./num_prespawn_children"), "6")

        nc_after = fx.nc_state()
        self.assertEqual(nc_after["app_config"]["richdocuments"]["wopi_url"], "https://custom-office.example.net")
        self.assertEqual(nc_after["app_config"]["richdocuments"]["wopi_callback_url"], "https://nextcloud.example.com")
        self.assertEqual(nc_after["activated"], 1, "activate-config must NOT run on update")

        # Reinstall ALSO preserves custom server_name
        res3 = fx.run_install(AF_PACKAGE_ACTION="reinstall", TEST_COOLWSD_VERSION="26.04.7.1-1")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        re_root = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        self.assertEqual(re_root.findtext("./server_name"), "office.custom.example")

        # Update with an EXPLICIT new AF_APP_PORT applies the new port
        res4 = fx.run_install(AF_PACKAGE_ACTION="update", AF_APP_PORT="8491", TEST_COOLWSD_VERSION="26.04.7.1-1")
        self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
        self.assertIn("--port=8491", fx.dropin_path.read_text(encoding="utf-8"))
        self.assertEqual(fx.port_receipt_path.read_text(encoding="utf-8").strip(), "8491")

    def test_pinned_af_target_version_succeeds_when_code_brand_version_differs(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res = fx.run_install(
            AF_TARGET_VERSION="26.04.6.1-1",
            TEST_COOLWSD_VERSION="26.04.6.2-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        apt = fx.apt_state()["packages"]
        self.assertEqual(apt["coolwsd"]["version"], "26.04.6.1-1")
        self.assertEqual(apt["code-brand"]["version"], "26.04.2-1")
        self.assertEqual(fx.receipt_path.read_text(encoding="utf-8").strip(), "26.04.6.1-1")

    def test_failed_upgrade_rolls_back_coolwsd_and_collaboraoffice_packages(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(TEST_COOLWSD_VERSION="26.04.6.1-1")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(fx.apt_state()["packages"]["collaboraoffice"]["version"], "26.04.6.1-1")
        # coolwsd.xml now differs from VENDOR_COOLWSD_XML, so rollback downgrade hits conffile-prompt logic!
        self.assertNotEqual(fx.xml_path.read_text(encoding="utf-8"), VENDOR_COOLWSD_XML)

        # Upgrade to 26.04.6.2-1 fails readiness -> rollback downgrades coolwsd AND collaboraoffice*
        # using --force-confdef/--force-confold (now passing conffile prompt check in mock!)
        res2 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.6.2-1",
            TEST_READINESS_MODE="refused",
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("wopi-discovery", res2.stderr)
        self.assertNotIn("Rollback incomplete", res2.stderr)
        downgrade_cmds = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "--allow-downgrades" in c["args"]
        ]
        self.assertTrue(downgrade_cmds, "Expected rollback_apt_packages downgrade command")
        self.assertIn("Dpkg::Options::=--force-confdef", downgrade_cmds[0])
        self.assertIn("Dpkg::Options::=--force-confold", downgrade_cmds[0])
        apt = fx.apt_state()["packages"]
        self.assertEqual(apt["coolwsd"]["version"], "26.04.6.1-1")
        self.assertEqual(apt["collaboraoffice"]["version"], "26.04.6.1-1")
        self.assertEqual(apt["collaboraofficebasis-core"]["version"], "26.04.6.1-1")
        self.assertFalse((fx.root / "systemd-masked").exists())

    def test_invalid_repo_uri_rejected_before_apt(self) -> None:
        for bad_uri in (
            "http://insecure.example.com/repo",
            "https://example.com/repo\nSigned-By: /tmp/evil",
            "https://example.com/repo with spaces",
        ):
            with self.subTest(bad_uri=bad_uri):
                fx = CollaboraFixture()
                self.addCleanup(fx.close)
                res = fx.run_install(AF_COLLABORA_REPO_URI=bad_uri)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("AF_COLLABORA_REPO_URI", res.stderr)
                self.assertEqual([c for c in fx.commands() if c["cmd"] == "apt-get"], [])

    def test_signing_key_sha256_and_gpg_fingerprint_mismatch_fail_closed(self) -> None:
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        res1 = fx1.run_install(use_fixture_key_sha=False)
        self.assertNotEqual(res1.returncode, 0)
        self.assertIn("SHA-256", res1.stdout + res1.stderr)
        self.assertFalse(fx1.lock_path.exists())
        self.assertFalse(fx1.keyring_path.exists())
        self.assertFalse(fx1.sources_path.exists())

        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        res2 = fx2.run_install(TEST_GPG_FPR="0000000000000000000000000000000000000000")
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("fingerprint", (res2.stdout + res2.stderr).lower())
        self.assertFalse(fx2.lock_path.exists())
        self.assertFalse(fx2.keyring_path.exists())

        fx3 = CollaboraFixture()
        self.addCleanup(fx3.close)
        res3 = fx3.run_install(TEST_GPG_EXTRA_FPR="1111111111111111111111111111111111111111")
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("fingerprint", (res3.stdout + res3.stderr).lower())
        self.assertFalse(fx3.lock_path.exists())

    def test_readiness_failure_modes_roll_back_with_no_lock(self) -> None:
        for mode in ("refused", "html", "bad_xml", "503"):
            with self.subTest(mode=mode):
                fx = CollaboraFixture()
                self.addCleanup(fx.close)

                res = fx.run_install(TEST_READINESS_MODE=mode)
                self.assertNotEqual(res.returncode, 0, f"Mode {mode} must not pass readiness")
                self.assertIn("wopi-discovery", res.stderr)
                self.assertFalse(fx.lock_path.exists())
                self.assertFalse(fx.receipt_path.exists())
                self.assertFalse(fx.sources_path.exists())
                self.assertFalse(fx.keyring_path.exists())
                self.assertFalse(fx.dropin_path.exists())

    def test_ram_floors_and_low_mem_prespawn_tuning(self) -> None:
        # 1. MemTotal < 1800 MiB aborts before apt
        fx_low = CollaboraFixture(mem_total_kb=1048576, mem_avail_kb=900000)
        self.addCleanup(fx_low.close)
        res_low = fx_low.run_install()
        self.assertNotEqual(res_low.returncode, 0)
        self.assertIn("1800 MiB", res_low.stderr)
        self.assertEqual([c for c in fx_low.commands() if c["cmd"] == "apt-get"], [])

        # 2. MemTotal >= 1800 MiB but MemAvailable < 1024 MiB ALSO aborts before apt
        fx_avail = CollaboraFixture(mem_total_kb=4194304, mem_avail_kb=524288)
        self.addCleanup(fx_avail.close)
        res_avail = fx_avail.run_install()
        self.assertNotEqual(res_avail.returncode, 0)
        self.assertIn("1024 MiB", res_avail.stderr)
        self.assertEqual([c for c in fx_avail.commands() if c["cmd"] == "apt-get"], [])

        # 3. AF_COLLABORA_IGNORE_RAM=true overrides both and sets num_prespawn_children=1 on < 4 GiB host
        fx_2gb = CollaboraFixture(mem_total_kb=2097152, mem_avail_kb=800000)
        self.addCleanup(fx_2gb.close)
        res_ov = fx_2gb.run_install(AF_COLLABORA_IGNORE_RAM="TRUE")
        self.assertEqual(res_ov.returncode, 0, res_ov.stdout + res_ov.stderr)
        xml_2gb = ET.fromstring(fx_2gb.xml_path.read_text(encoding="utf-8"))
        self.assertEqual(xml_2gb.findtext("./num_prespawn_children"), "1")

        # 4. 1024 MiB <= MemAvailable < 1536 MiB warns and succeeds
        fx_warn = CollaboraFixture(mem_total_kb=4194304, mem_avail_kb=1200000)
        self.addCleanup(fx_warn.close)
        res_warn = fx_warn.run_install()
        self.assertEqual(res_warn.returncode, 0, res_warn.stdout + res_warn.stderr)
        self.assertIn("Low available memory detected", res_warn.stderr)

        # 5. On update/reinstall, low MemAvailable (< 1024 MiB, e.g. coolwsd already holding RAM) warns instead of aborting
        fx_warn.set_meminfo(mem_total_kb=4194304, mem_avail_kb=524288)
        res_upd = fx_warn.run_install(AF_PACKAGE_ACTION="update", TEST_COOLWSD_VERSION="26.04.7.1-1")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        self.assertIn("below the 1024 MiB install floor", res_upd.stderr)
        res_re = fx_warn.run_install(AF_PACKAGE_ACTION="reinstall", TEST_COOLWSD_VERSION="26.04.7.1-1")
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)
        self.assertIn("below the 1024 MiB install floor", res_re.stderr)

    def test_retained_uninstall_then_purge_handles_unknown_packages_and_protects_operator_and_shared_deps(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False)

        # Pre-seed an operator-installed Collabora Office desktop package BEFORE installing Collabora CODE
        pre_apt = {
            "packages": {
                "collaboraoffice-desktop": {
                    "status": "installed",
                    "version": "26.04.6.2-1",
                    "depends": "collaboraoffice-shared-ext (>= 26.04)",
                    "auto": False,
                },
                "collaboraoffice-shared-ext": {
                    "status": "installed",
                    "version": "26.04.6.2-1",
                    "depends": "",
                    "auto": True,
                },
            }
        }
        (fx.root / "apt-state.json").write_text(json.dumps(pre_apt, indent=2), encoding="utf-8")

        self.assertEqual(fx.run_install(AF_APP_PORT="8488").returncode, 0)

        # Simulate an unrelated package also depending on another collaboraoffice* package
        apt = fx.apt_state()
        apt["packages"]["collaboraoffice-custom-dep"] = {
            "status": "installed",
            "version": "26.04.6.2-1",
            "depends": "",
            "auto": True,
        }
        apt["packages"]["custom-office-tool"] = {
            "status": "installed",
            "version": "1.0-1",
            "depends": "collaboraoffice-custom-dep (>= 26.04)",
            "auto": False,
        }
        (fx.root / "apt-state.json").write_text(json.dumps(apt, indent=2), encoding="utf-8")

        # 1. Retained uninstall (DELETE_DATA=false): removes coolwsd, code-brand, AND unprotected
        #    installer-pulled collaboraoffice* packages; protects operator desktop + shared deps.
        res_rm = fx.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        # Remover occ calls ALSO scrubbed MASTER_PASS
        for entry in fx.occ_envs():
            self.assertFalse(entry["has_master_pass"], f"MASTER_PASS leaked in remover: {entry}")
        self.assertTrue(fx.retained_path.is_file())
        self.assertTrue((fx.root / "users/cool").is_file())
        self.assertTrue(fx.xml_path.is_file())
        self.assertFalse(fx.nc_receipt_path.exists())
        self.assertNotIn("richdocuments", fx.nc_state()["enabled_apps"])
        apt_mid = fx.apt_state()["packages"]
        # code-brand & unprotected installer-pulled collaboraoffice* removed; coolwsd left config-files
        self.assertNotIn("code-brand", apt_mid)
        self.assertNotIn("collaboraoffice", apt_mid)
        self.assertNotIn("collaboraofficebasis-core", apt_mid)
        self.assertNotIn("collaboraoffice-ure", apt_mid)
        self.assertEqual(apt_mid["coolwsd"]["status"], "config-files")
        # Operator desktop + its dep + unrelated tool's dep ALL preserved
        self.assertIn("collaboraoffice-desktop", apt_mid)
        self.assertIn("collaboraoffice-shared-ext", apt_mid)
        self.assertIn("collaboraoffice-custom-dep", apt_mid)
        self.assertIn("custom-office-tool", apt_mid)

        # Simulate one installer-owned collaboraoffice* package remaining in config-files state
        apt_mid["collaboraoffice"] = {"status": "config-files", "version": "26.04.6.2-1", "depends": "", "auto": False}
        (fx.root / "apt-state.json").write_text(json.dumps({"packages": apt_mid}, indent=2), encoding="utf-8")

        # 2. Subsequent purge (DELETE_DATA=true): mock apt exits 100 on unknown packages!
        res_purge = fx.run_remove(DELETE_DATA="TRUE")
        self.assertEqual(res_purge.returncode, 0, res_purge.stdout + res_purge.stderr)

        purge_cmds = [c["args"] for c in fx.commands() if c["cmd"] == "apt-get" and "purge" in c["args"]]
        self.assertTrue(purge_cmds)
        self.assertIn("coolwsd", purge_cmds[-1])
        self.assertIn("collaboraoffice", purge_cmds[-1])
        self.assertNotIn("code-brand", purge_cmds[-1])
        self.assertNotIn("collaboraoffice-desktop", purge_cmds[-1])
        self.assertNotIn("collaboraoffice-shared-ext", purge_cmds[-1])
        self.assertNotIn("collaboraoffice-custom-dep", purge_cmds[-1])

        apt_after = fx.apt_state()["packages"]
        self.assertNotIn("coolwsd", apt_after)
        self.assertNotIn("collaboraoffice", apt_after)
        self.assertIn("collaboraoffice-desktop", apt_after)
        self.assertIn("collaboraoffice-shared-ext", apt_after)
        self.assertIn("collaboraoffice-custom-dep", apt_after)
        self.assertIn("custom-office-tool", apt_after)
        self.assertFalse((fx.root / "etc/coolwsd").exists())
        self.assertFalse((fx.root / "var/lib/collabora").exists())
        self.assertFalse((fx.root / "users/cool").exists())
        self.assertFalse(fx.retained_path.exists())

    def test_remover_occ_failures_keep_receipt_even_on_purge_and_print_quoted_env_i_manual_revert(self) -> None:
        # 1. occ status failure keeps receipt on retained uninstall AND prints env -i manual revert
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        fx1.setup_nextcloud(pre_enabled=False)
        self.assertEqual(fx1.run_install().returncode, 0)
        fx1.set_occ_config(fail_status=True)

        res1 = fx1.run_remove(DELETE_DATA="false")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(fx1.nc_receipt_path.is_file(), "Receipt must be kept on occ status failure")
        self.assertIn("Manual revert:", res1.stderr)
        self.assertIn("env -i", res1.stderr)
        self.assertIn("config:app:delete richdocuments wopi_url", res1.stderr)
        self.assertIn("config:app:delete richdocuments wopi_callback_url", res1.stderr)
        # NIT 9: manual revert commands must be joined with "; " (with space), not bare ";"
        manual_part = res1.stderr.split("Manual revert:", 1)[1]
        self.assertIn("; sudo -u www-data", manual_part)
        self.assertNotIn(";sudo -u www-data", manual_part)

        # 2. DELETE_DATA=true purge with failed Nextcloud revert STILL keeps receipt (outside /var/lib/collabora)
        #    and safely quotes values with single quotes!
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        fx2.setup_nextcloud(pre_enabled=False)
        self.assertEqual(fx2.run_install().returncode, 0)
        # Inject a previous value with a single quote to verify safe shell quoting in manual commands
        receipt = json.loads(fx2.nc_receipt_path.read_text(encoding="utf-8"))
        receipt["settings"]["wopi_url"]["previous"] = "https://o'brien.example.org"
        fx2.nc_receipt_path.write_text(json.dumps(receipt, indent=2), encoding="utf-8")
        fx2.set_occ_config(fail_config_list=True)

        res2 = fx2.run_remove(DELETE_DATA="true")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertFalse((fx2.root / "var/lib/collabora").exists())
        self.assertTrue(fx2.nc_receipt_path.is_file(), "Receipt must survive DELETE_DATA=true purge when revert fails")
        self.assertIn("Retaining Nextcloud integration receipt", res2.stderr)
        rm_log2 = (fx2.root / "var/log/aetherflow/remove-collabora.log").read_text(encoding="utf-8")
        self.assertIn("Retaining Nextcloud integration receipt", rm_log2)
        self.assertIn("Manual revert:", res2.stderr)
        self.assertIn("env -i", res2.stderr)
        self.assertNotIn("--value='https://o'brien.example.org'", res2.stderr)
        self.assertIn("o\\'brien.example.org", res2.stderr)

        # 3. Legacy receipt in /var/lib/collabora is read by remover AND preserved to /var/lib/aetherflow/collabora on failed purge
        fx3 = CollaboraFixture()
        self.addCleanup(fx3.close)
        fx3.setup_nextcloud(pre_enabled=False)
        self.assertEqual(fx3.run_install().returncode, 0)
        fx3.legacy_nc_receipt_path.write_text(fx3.nc_receipt_path.read_text(encoding="utf-8"), encoding="utf-8")
        fx3.nc_receipt_path.unlink()
        fx3.set_occ_config(fail_status=True)

        res3 = fx3.run_remove(DELETE_DATA="true")
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertFalse((fx3.root / "var/lib/collabora").exists())
        self.assertTrue(fx3.nc_receipt_path.is_file(), "Legacy failed receipt must be migrated and kept on purge")
        self.assertIn("Retaining Nextcloud integration receipt", res3.stderr)

    @unittest.skipIf(os.geteuid() == 0, "chmod 0500 does not block directory writes when running as root (euid == 0)")
    def test_failed_nc_receipt_write_aborts_before_occ_mutations(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False)
        # Make /var/lib/aetherflow/collabora read-only right when occ config:list runs (after
        # apt-installed-packages.json is written and committed, before write_nc_receipt runs) so
        # plan_out passes (receipt absent) while write_nc_receipt fails with PermissionError.
        fx.set_occ_config(make_nc_receipt_dir_readonly=True)
        self.addCleanup(lambda: fx.nc_receipt_path.parent.chmod(0o700) if fx.nc_receipt_path.parent.exists() else None)

        res = fx.run_install()
        # Installer exits 0 (Nextcloud integration is optional), warns, and MUST NOT mutate Nextcloud
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue(fx.lock_path.is_file())
        self.assertIn("Failed to write Nextcloud integration receipt", res.stderr)
        self.assertIn("aborting automatic integration before modifying Nextcloud", res.stderr)
        nc = fx.nc_state()
        self.assertEqual(nc["enabled_apps"], {}, "richdocuments must NOT be enabled when receipt write fails")
        self.assertEqual(nc["app_config"], {}, "richdocuments config must NOT be mutated when receipt write fails")

    def test_operator_wopi_url_preserved_on_install_and_reinstall_without_receipt(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(
            pre_enabled=True,
            prev_wopi_url="https://operator-office.example.org",
            prev_public_wopi_url="https://operator-office.example.org",
        )

        # Fresh install without receipt MUST preserve operator's wopi_url and public_wopi_url
        res1 = fx.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        rc1 = fx.nc_state()["app_config"]["richdocuments"]
        self.assertEqual(rc1["wopi_url"], "https://operator-office.example.org")
        self.assertEqual(rc1["public_wopi_url"], "https://operator-office.example.org")
        self.assertFalse(fx.nc_receipt_path.exists())

        # Reinstall without receipt ALSO preserves operator's values
        res2 = fx.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        rc2 = fx.nc_state()["app_config"]["richdocuments"]
        self.assertEqual(rc2["wopi_url"], "https://operator-office.example.org")
        self.assertEqual(rc2["public_wopi_url"], "https://operator-office.example.org")

    def test_disabled_richdocuments_not_reenabled_on_update(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False)

        self.assertEqual(fx.run_install().returncode, 0)
        self.assertIn("richdocuments", fx.nc_state()["enabled_apps"])

        # Operator disables richdocuments in Nextcloud
        nc = fx.nc_state()
        nc["disabled_apps"]["richdocuments"] = nc["enabled_apps"].pop("richdocuments")
        (fx.root / "nextcloud-occ.json").write_text(json.dumps(nc, indent=2), encoding="utf-8")

        res_upd = fx.run_install(AF_PACKAGE_ACTION="update", TEST_COOLWSD_VERSION="26.04.7.1-1")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        nc_after = fx.nc_state()
        self.assertNotIn("richdocuments", nc_after["enabled_apps"])
        self.assertIn("richdocuments", nc_after["disabled_apps"])

        # Also test update without receipt when operator had disabled richdocuments beforehand
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        fx2.setup_nextcloud(pre_disabled=True)
        res_upd2 = fx2.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res_upd2.returncode, 0, res_upd2.stdout + res_upd2.stderr)
        self.assertNotIn("richdocuments", fx2.nc_state()["enabled_apps"])
        self.assertIn("richdocuments", fx2.nc_state()["disabled_apps"])

    def test_occ_read_failure_aborts_integration_without_mutating(self) -> None:
        # 1. app:list failure must NOT treat richdocuments as absent/disabled
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        fx1.setup_nextcloud(pre_enabled=False)
        fx1.set_occ_config(fail_app_list=True)

        res1 = fx1.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertIn("app:list", res1.stderr)
        self.assertFalse(fx1.nc_receipt_path.exists())
        self.assertEqual(fx1.nc_state()["enabled_apps"], {})
        self.assertEqual(fx1.nc_state()["app_config"], {})

        # 2. config:list failure must NOT record previous="" or mutate Nextcloud
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        fx2.setup_nextcloud(pre_enabled=True, prev_wopi_url="https://prior-office.example.org")
        fx2.set_occ_config(fail_config_list=True)

        res2 = fx2.run_install()
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertIn("config:list", res2.stderr)
        self.assertFalse(fx2.nc_receipt_path.exists())
        self.assertEqual(fx2.nc_state()["app_config"]["richdocuments"]["wopi_url"], "https://prior-office.example.org")

    def test_base_domain_removal_clears_managed_server_name_and_preserves_custom_server_name(self) -> None:
        # 1. Managed server_name is cleared when base domain is removed
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        self.assertEqual(fx1.run_install(AETHERFLOW_BASE_DOMAIN="example.com").returncode, 0)
        self.assertEqual(ET.fromstring(fx1.xml_path.read_text(encoding="utf-8")).findtext("./server_name"), "collabora.example.com")

        res_clear = fx1.run_install(AF_PACKAGE_ACTION="update", AETHERFLOW_BASE_DOMAIN="")
        self.assertEqual(res_clear.returncode, 0, res_clear.stdout + res_clear.stderr)
        xml_cleared = fx1.xml_path.read_text(encoding="utf-8")
        # XML comments also preserved across update
        self.assertIn("<!-- Upstream top-level comment that must be preserved -->", xml_cleared)
        root_cleared = ET.fromstring(xml_cleared)
        self.assertEqual((root_cleared.findtext("./server_name") or "").strip(), "")
        self.assertEqual(root_cleared.findtext("./ssl/termination"), "false")
        managed = json.loads(fx1.managed_state_path.read_text(encoding="utf-8"))
        self.assertEqual(managed["managed_server_name"], "")

        # 2. Operator-customized server_name is preserved when base domain is removed, while stored managed value is cleared
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        self.assertEqual(fx2.run_install(AETHERFLOW_BASE_DOMAIN="example.com").returncode, 0)
        root2 = ET.fromstring(fx2.xml_path.read_text(encoding="utf-8"))
        root2.find("./server_name").text = "office.custom.example"
        fx2.xml_path.write_text(ET.tostring(root2, encoding="unicode"), encoding="utf-8")

        res_keep = fx2.run_install(AF_PACKAGE_ACTION="update", AETHERFLOW_BASE_DOMAIN="")
        self.assertEqual(res_keep.returncode, 0, res_keep.stdout + res_keep.stderr)
        self.assertEqual(ET.fromstring(fx2.xml_path.read_text(encoding="utf-8")).findtext("./server_name"), "office.custom.example")
        managed2 = json.loads(fx2.managed_state_path.read_text(encoding="utf-8"))
        self.assertEqual(managed2["managed_server_name"], "")

    def test_legacy_receipts_migrated_and_remover_corrupt_receipt_fallback_and_preflight_order(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False)
        self.assertEqual(fx.run_install().returncode, 0)

        # Move both receipts back to legacy /var/lib/collabora paths to simulate pre-fix install
        fx.legacy_nc_receipt_path.write_text(fx.nc_receipt_path.read_text(encoding="utf-8"), encoding="utf-8")
        fx.nc_receipt_path.unlink()
        fx.legacy_apt_owned_receipt_path.write_text(fx.apt_owned_receipt_path.read_text(encoding="utf-8"), encoding="utf-8")
        fx.apt_owned_receipt_path.unlink()

        res_upd = fx.run_install(AF_PACKAGE_ACTION="update")
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        self.assertTrue(fx.nc_receipt_path.is_file(), "Legacy NC receipt must be migrated to /var/lib/aetherflow/collabora")
        self.assertFalse(fx.legacy_nc_receipt_path.exists())
        self.assertTrue(fx.apt_owned_receipt_path.is_file(), "Legacy APT owned receipt must be migrated to /var/lib/aetherflow/collabora")
        self.assertFalse(fx.legacy_apt_owned_receipt_path.exists())

        # MIN 5 (part 1): Genuine package selection failure (dpkg-query error) aborts BEFORE
        # purge_systemd_unit or undo_nextcloud_integration!
        res_dpkg_fail = fx.run_remove(DELETE_DATA="false", TEST_FAIL_DPKG_QUERY="1")
        self.assertNotEqual(res_dpkg_fail.returncode, 0)
        self.assertIn("Failed to determine Collabora APT packages", res_dpkg_fail.stderr)
        self.assertTrue(fx.dropin_path.is_file(), "Systemd drop-in must remain intact when package selection fails")
        self.assertTrue((fx.root / "systemd-active").is_file(), "Service must not be stopped before package selection")
        self.assertTrue(fx.nc_receipt_path.is_file(), "Nextcloud receipt must remain intact when package selection fails")
        self.assertIn("richdocuments", fx.nc_state()["enabled_apps"])

        # MIN 5 (part 2): Corrupt apt-installed-packages.json warns naming the path and falls back
        # to apt-mark showauto instead of aborting removal!
        fx.apt_owned_receipt_path.write_text("{corrupt-json", encoding="utf-8")
        res_corrupt = fx.run_remove(DELETE_DATA="false")
        self.assertEqual(res_corrupt.returncode, 0, res_corrupt.stdout + res_corrupt.stderr)
        self.assertIn(str(fx.apt_owned_receipt_path), res_corrupt.stderr)
        self.assertIn("apt-mark showauto", res_corrupt.stderr)
        apt_after = fx.apt_state()["packages"]
        self.assertNotIn("collaboraoffice", apt_after)
        self.assertNotIn("collaboraofficebasis-core", apt_after)
        self.assertNotIn("collaboraoffice-ure", apt_after)
        self.assertNotIn("code-brand", apt_after)

    def test_update_upgrades_collaboraoffice_core_past_satisfied_ge_and_preserves_auto_marks(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        # Seed an operator-installed desktop package that must NOT be upgraded or modified
        (fx.root / "apt-state.json").write_text(
            json.dumps({
                "packages": {
                    "collaboraoffice-desktop": {
                        "status": "installed",
                        "version": "26.04.6-1",
                        "depends": "",
                        "auto": False,
                    },
                }
            }, indent=2),
            encoding="utf-8",
        )

        # Fresh install: coolwsd 26.04.6.1-1 pulls core packages at 26.04.6-1 (auto=True)
        res1 = fx.run_install(
            TEST_COOLWSD_VERSION="26.04.6.1-1",
            TEST_CORE_VERSION="26.04.6-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        apt1 = fx.apt_state()["packages"]
        self.assertEqual(apt1["coolwsd"]["version"], "26.04.6.1-1")
        for pkg in ("collaboraoffice", "collaboraofficebasis-core", "collaboraoffice-ure"):
            self.assertEqual(apt1[pkg]["version"], "26.04.6-1")
            self.assertTrue(apt1[pkg]["auto"], f"{pkg} should start marked auto")

        # Update: coolwsd 26.04.6.1-1 -> 26.04.6.2-1 still only requires >= 26.04,
        # so core packages MUST be explicitly upgraded 26.04.6-1 -> 26.04.6-2 AND keep auto=True!
        res2 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.6.2-1",
            TEST_CORE_VERSION="26.04.6-2",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        apt2 = fx.apt_state()["packages"]
        self.assertEqual(apt2["coolwsd"]["version"], "26.04.6.2-1")
        for pkg in ("collaboraoffice", "collaboraofficebasis-core", "collaboraoffice-ure"):
            self.assertEqual(apt2[pkg]["version"], "26.04.6-2", f"{pkg} must upgrade to 26.04.6-2")
            self.assertTrue(apt2[pkg]["auto"], f"{pkg} must retain apt-mark auto after upgrade")
        # Operator desktop package was NOT touched
        self.assertEqual(apt2["collaboraoffice-desktop"]["version"], "26.04.6-1")
        self.assertFalse(apt2["collaboraoffice-desktop"]["auto"])

        # Failed subsequent update (26.04.6.3-1 / core 26.04.6-3) rolls back BOTH coolwsd and core AND preserves auto=True
        res3 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.6.3-1",
            TEST_CORE_VERSION="26.04.6-3",
            TEST_READINESS_MODE="refused",
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("wopi-discovery", res3.stderr)
        self.assertNotIn("Rollback incomplete", res3.stderr)
        apt3 = fx.apt_state()["packages"]
        self.assertEqual(apt3["coolwsd"]["version"], "26.04.6.2-1")
        for pkg in ("collaboraoffice", "collaboraofficebasis-core", "collaboraoffice-ure"):
            self.assertEqual(apt3[pkg]["version"], "26.04.6-2", f"{pkg} must roll back to 26.04.6-2")
            self.assertTrue(apt3[pkg]["auto"], f"{pkg} must retain apt-mark auto after rollback")

    def test_nextcloud_empty_callback_url_sets_domain_callback_and_remover_reverts_it(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False, prev_callback_url="")
        # strict_wopi_callback models real AetherFlow Nextcloud where empty callback_url fails activate-config
        fx.set_occ_config(strict_wopi_callback=True)

        res1 = fx.run_install(AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        nc1 = fx.nc_state()
        self.assertEqual(nc1["activated"], 1)
        self.assertIn("--callback-url=https://nextcloud.example.com", nc1["activate_calls"][0])
        self.assertEqual(nc1["app_config"]["richdocuments"]["wopi_callback_url"], "https://nextcloud.example.com")

        receipt1 = json.loads(fx.nc_receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(
            receipt1["settings"]["wopi_callback_url"],
            {"previous": "", "set": "https://nextcloud.example.com"},
        )

        # Updating base domain updates managed wopi_callback_url while preserving original previous=""
        res2 = fx.run_install(AF_PACKAGE_ACTION="update", AETHERFLOW_BASE_DOMAIN="new.example.net")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        nc2 = fx.nc_state()
        self.assertEqual(nc2["app_config"]["richdocuments"]["wopi_callback_url"], "https://nextcloud.new.example.net")
        receipt2 = json.loads(fx.nc_receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(
            receipt2["settings"]["wopi_callback_url"],
            {"previous": "", "set": "https://nextcloud.new.example.net"},
        )

        # Remover reverts wopi_callback_url back to unset (deleted)
        res_rm = fx.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertNotIn("wopi_callback_url", fx.nc_state()["app_config"].get("richdocuments", {}))

    def test_failed_update_with_new_collaboraoffice_dep_preserves_code_brand(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(
            TEST_COOLWSD_VERSION="26.04.6.1-1",
            TEST_CORE_VERSION="26.04.6-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(fx.apt_state()["packages"]["code-brand"]["version"], "26.04.2-1")

        # Update introduces a brand-new collaboraofficebasis-extra dependency of coolwsd and fails readiness
        fx.set_apt_config(
            extra_coolwsd_deps=[{"name": "collaboraofficebasis-extra", "min": "26.04", "depends": ""}]
        )
        res2 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.2-1",
            TEST_READINESS_MODE="refused",
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("wopi-discovery", res2.stderr)
        self.assertNotIn("Rollback incomplete", res2.stderr)
        apt_after = fx.apt_state()["packages"]
        self.assertEqual(apt_after["coolwsd"]["status"], "installed")
        self.assertEqual(apt_after["coolwsd"]["version"], "26.04.6.1-1")
        # code-brand MUST remain installed (NOT silently cascade-removed by rollback!)
        self.assertIn("code-brand", apt_after)
        self.assertEqual(apt_after["code-brand"]["status"], "installed")
        self.assertEqual(apt_after["code-brand"]["version"], "26.04.2-1")
        self.assertEqual(apt_after["collaboraoffice"]["version"], "26.04.6-1")
        self.assertEqual(apt_after["collaboraofficebasis-core"]["version"], "26.04.6-1")

    def test_apt_owned_receipt_survives_runner_rollback_and_retry_keeps_auto_marks(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        # 1. Fresh install succeeds
        res1 = fx.run_install()
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(fx.apt_owned_receipt_path.is_file())
        self.assertFalse(fx.legacy_apt_owned_receipt_path.exists())

        # 2. Simulate af-runner post-install ingress failure rolling back /var/lib/collabora and /etc/coolwsd
        #    (while dpkg packages and /var/lib/aetherflow/collabora survive!)
        shutil.rmtree(fx.root / "var/lib/collabora", ignore_errors=True)
        shutil.rmtree(fx.root / "etc/coolwsd", ignore_errors=True)
        fx.lock_path.unlink(missing_ok=True)
        self.assertTrue(fx.apt_owned_receipt_path.is_file())

        # 3. Retry install succeeds, restores coolwsd.xml via --force-confmiss, keeps ownership receipt AND auto marks
        res2 = fx.run_install()
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertTrue(fx.xml_path.is_file())
        owned = json.loads(fx.apt_owned_receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(
            owned["packages"],
            ["collaboraoffice", "collaboraoffice-ure", "collaboraofficebasis-core"],
        )
        apt_mid = fx.apt_state()["packages"]
        for pkg in ("collaboraoffice", "collaboraoffice-ure", "collaboraofficebasis-core"):
            self.assertTrue(apt_mid[pkg]["auto"], f"{pkg} must remain auto after runner-rollback retry")

        # 4. Subsequent removal cleans up ALL collaboraoffice* packages
        res_rm = fx.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        apt_after = fx.apt_state()["packages"]
        self.assertNotIn("collaboraoffice", apt_after)
        self.assertNotIn("collaboraoffice-ure", apt_after)
        self.assertNotIn("collaboraofficebasis-core", apt_after)

    def test_runtime_mask_failure_warns_and_remover_defensively_unmasks(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(TEST_FAIL_MASK="1")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertIn("Could not apply runtime mask", res1.stderr)

        # Simulate a stale runtime mask left behind before running remover
        (fx.root / "systemd-masked").write_text("1\n", encoding="utf-8")
        res_rm = fx.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertIn("unmask --runtime coolwsd.service", fx.systemctl_calls())
        self.assertFalse((fx.root / "systemd-masked").exists())

    def test_failed_update_with_exact_version_coupled_langpack_preserves_langpack_at_old_version(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(
            TEST_COOLWSD_VERSION="26.04.6.1-1",
            TEST_CORE_VERSION="26.04.6-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Operator installs a language dictionary with exact-version coupling to collaboraoffice!
        apt = fx.apt_state()
        apt["packages"]["collaboraoffice-dict-fr"] = {
            "status": "installed",
            "version": "26.04.6-1",
            "depends": "collaboraoffice (= 26.04.6-1), collaboraofficebasis-core (= 26.04.6-1)",
            "auto": False,
        }
        (fx.root / "apt-state.json").write_text(json.dumps(apt, indent=2), encoding="utf-8")

        # Update upgrades core 26.04.6-1 -> 26.04.6-2 (which upgrades collaboraoffice-dict-fr to 26.04.6-2
        # as a side effect), then fails readiness -> rollback MUST downgrade collaboraoffice-dict-fr
        # together with core instead of letting APT remove it!
        res2 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.6.2-1",
            TEST_CORE_VERSION="26.04.6-2",
            TEST_BRAND_VERSION="26.04.2-1",
            TEST_READINESS_MODE="refused",
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("wopi-discovery", res2.stderr)
        self.assertNotIn("Rollback incomplete", res2.stderr)

        apt_after = fx.apt_state()["packages"]
        self.assertEqual(apt_after["coolwsd"]["version"], "26.04.6.1-1")
        self.assertEqual(apt_after["collaboraoffice"]["version"], "26.04.6-1")
        self.assertIn("collaboraoffice-dict-fr", apt_after, "Coupled langpack must NOT be removed by rollback")
        self.assertEqual(apt_after["collaboraoffice-dict-fr"]["status"], "installed")
        self.assertEqual(apt_after["collaboraoffice-dict-fr"]["version"], "26.04.6-1")
        self.assertFalse(apt_after["collaboraoffice-dict-fr"]["auto"], "Operator-installed langpack must remain manual")

        # Verify rollback downgraded collaboraoffice-dict-fr explicitly and logged the restored version
        downgrade_cmds = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "--allow-downgrades" in c["args"]
        ]
        self.assertTrue(downgrade_cmds)
        self.assertIn("collaboraoffice-dict-fr=26.04.6-1", downgrade_cmds[-1])
        log_text = (fx.root / "var/log/aetherflow/install-collabora.log").read_text(encoding="utf-8")
        self.assertIn("collaboraoffice-dict-fr=26.04.6-1", log_text)

    def test_remover_leaves_related_nextcloud_keys_untouched_when_wopi_url_changed(self) -> None:
        # 1. Operator changes ONLY wopi_url away from AetherFlow's value -> remover must leave
        #    public_wopi_url, wopi_allowlist, wopi_callback_url, AND enabled app untouched!
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        fx1.setup_nextcloud(pre_enabled=False, prev_callback_url="")

        res1 = fx1.run_install(AF_COLLABORA_WOPI_ALLOWLIST="198.51.100.10/32")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        nc1 = fx1.nc_state()
        nc1["app_config"]["richdocuments"]["wopi_url"] = "https://other-collabora.example.org"
        (fx1.root / "nextcloud-occ.json").write_text(json.dumps(nc1, indent=2), encoding="utf-8")

        res_rm1 = fx1.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm1.returncode, 0, res_rm1.stdout + res_rm1.stderr)
        nc1_after = fx1.nc_state()
        rc1_after = nc1_after["app_config"]["richdocuments"]
        self.assertEqual(rc1_after["wopi_url"], "https://other-collabora.example.org")
        self.assertEqual(rc1_after["public_wopi_url"], "https://collabora.example.com")
        self.assertEqual(rc1_after["wopi_allowlist"], "198.51.100.10/32")
        self.assertEqual(rc1_after["wopi_callback_url"], "https://nextcloud.example.com")
        self.assertIn("richdocuments", nc1_after["enabled_apps"])
        self.assertFalse(fx1.nc_receipt_path.exists())

        # 2. Contrast: when wopi_url STILL matches what we recorded, remover reverts our keys
        #    while preserving any single key customized by the operator (per-key compare).
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        fx2.setup_nextcloud(pre_enabled=False, prev_callback_url="")
        self.assertEqual(fx2.run_install(AF_COLLABORA_WOPI_ALLOWLIST="198.51.100.10/32").returncode, 0)
        nc2 = fx2.nc_state()
        nc2["app_config"]["richdocuments"]["public_wopi_url"] = "https://custom-public.example.org"
        (fx2.root / "nextcloud-occ.json").write_text(json.dumps(nc2, indent=2), encoding="utf-8")

        res_rm2 = fx2.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm2.returncode, 0, res_rm2.stdout + res_rm2.stderr)
        rc2_after = fx2.nc_state()["app_config"].get("richdocuments", {})
        self.assertNotIn("wopi_url", rc2_after)
        self.assertNotIn("wopi_allowlist", rc2_after)
        self.assertNotIn("wopi_callback_url", rc2_after)
        self.assertEqual(rc2_after.get("public_wopi_url"), "https://custom-public.example.org")
        self.assertNotIn("richdocuments", fx2.nc_state()["enabled_apps"])

    def test_update_omits_dropped_repo_package_with_warning(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.set_apt_config(
            extra_coolwsd_deps=[{"name": "collaboraofficebasis-obsolete", "min": "26.04", "depends": ""}]
        )
        res1 = fx.run_install(
            TEST_COOLWSD_VERSION="26.04.6.1-1",
            TEST_CORE_VERSION="26.04.6-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertIn("collaboraofficebasis-obsolete", fx.apt_state()["packages"])

        # Upstream drops collaboraofficebasis-obsolete from the repo; mock apt-get fails if passed it!
        fx.set_apt_config(
            extra_coolwsd_deps=[],
            dropped_repo_pkgs=["collaboraofficebasis-obsolete"],
        )
        res2 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertIn("collaboraofficebasis-obsolete", res2.stderr)
        self.assertIn("no longer available", res2.stderr)
        apt2 = fx.apt_state()["packages"]
        self.assertEqual(apt2["coolwsd"]["version"], "26.04.7.1-1")
        self.assertEqual(apt2["collaboraoffice"]["version"], "26.04.7-1")
        # Confirm collaboraofficebasis-obsolete was omitted from the update apt-get install call
        upd_installs = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"] and "coolwsd" in c["args"]
        ]
        self.assertNotIn("collaboraofficebasis-obsolete", upd_installs[-1])

    def test_af_target_version_pins_coupled_core_packages_or_refuses_when_unpinnable(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(
            TEST_COOLWSD_VERSION="26.04.6.1-1",
            TEST_CORE_VERSION="26.04.6-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # 1. Repo has newer 26.04.7.1-1 / 26.04.7-1 AND target 26.04.6.2-1 / 26.04.6-2:
        #    AF_TARGET_VERSION=26.04.6.2-1 MUST pin core packages to 26.04.6-2 (NOT 26.04.7-1)!
        fx.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.2-1", "26.04.6.1-1"],
                "code-brand": ["26.04.2-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-2", "26.04.6-1"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-2", "26.04.6-1"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-2", "26.04.6-1"],
            }
        )
        res2 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.2-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        apt2 = fx.apt_state()["packages"]
        self.assertEqual(apt2["coolwsd"]["version"], "26.04.6.2-1")
        for pkg in ("collaboraoffice", "collaboraofficebasis-core", "collaboraoffice-ure"):
            self.assertEqual(apt2[pkg]["version"], "26.04.6-2", f"{pkg} must be pinned to 26.04.6-2, not upgraded to 26.04.7-1")
        upd_installs = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"]
            and any(a.startswith("coolwsd") for a in c["args"])
        ]
        self.assertIn("collaboraoffice=26.04.6-2", upd_installs[-1])
        self.assertIn("collaboraofficebasis-core=26.04.6-2", upd_installs[-1])
        self.assertIn("collaboraoffice-ure=26.04.6-2", upd_installs[-1])

        # 2. When coupled core packages CANNOT be pinned (repo only has 26.04.7-1, no 26.04.6-*):
        #    update MUST refuse with a clear error BEFORE calling apt-get install!
        fx.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.3-1"],
                "code-brand": ["26.04.2-1"],
                "collaboraoffice": ["26.04.7-1"],
                "collaboraofficebasis-core": ["26.04.7-1"],
                "collaboraoffice-ure": ["26.04.7-1"],
            }
        )
        before_install_count = len(upd_installs)
        res3 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.3-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("Cannot pin coupled Collabora package(s)", res3.stderr)
        self.assertIn("dictionaries/language packs", res3.stderr)
        self.assertIn("apt-get remove", res3.stderr)
        self.assertIn("collaboraoffice", res3.stderr)
        after_installs = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"]
            and any(a.startswith("coolwsd") for a in c["args"])
        ]
        self.assertEqual(len(after_installs), before_install_count, "Must refuse before running apt-get install")
        self.assertEqual(fx.apt_state()["packages"]["coolwsd"]["version"], "26.04.6.2-1")
        self.assertEqual(fx.apt_state()["packages"]["collaboraoffice"]["version"], "26.04.6-2")

    def test_activate_config_preserves_operator_customized_public_wopi_url(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(
            pre_enabled=True,
            prev_wopi_url="",
            prev_public_wopi_url="https://custom-public.example.org",
            prev_callback_url="https://nextcloud.example.com",
        )
        fx.set_occ_config(activate_public_wopi_url="https://collabora.example.com/")

        res = fx.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        nc = fx.nc_state()
        self.assertEqual(nc["activated"], 1)
        rc = nc["app_config"]["richdocuments"]
        self.assertEqual(rc["wopi_url"], "http://127.0.0.1:8456")
        self.assertEqual(
            rc["public_wopi_url"],
            "https://custom-public.example.org",
            "activate-config must not leave operator-customized public_wopi_url overwritten",
        )
        receipt = json.loads(fx.nc_receipt_path.read_text(encoding="utf-8"))
        self.assertNotIn("public_wopi_url", receipt["settings"])

        # 2. If activate-config overwrites operator-customized public_wopi_url and restoring it
        #    via occ config:app:set FAILS, the info summary MUST report the actual observed URL!
        fx_fail = CollaboraFixture()
        self.addCleanup(fx_fail.close)
        fx_fail.setup_nextcloud(
            pre_enabled=True,
            prev_wopi_url="",
            prev_public_wopi_url="https://custom-public.example.org",
            prev_callback_url="https://nextcloud.example.com",
        )
        fx_fail.set_occ_config(
            activate_public_wopi_url="https://collabora.example.com/",
            fail_set_keys=["public_wopi_url"],
        )
        res_fail = fx_fail.run_install()
        self.assertEqual(res_fail.returncode, 0, res_fail.stdout + res_fail.stderr)
        self.assertIn("restoring it failed", res_fail.stderr)
        self.assertIn("public_wopi_url=https://collabora.example.com/", res_fail.stdout)
        self.assertNotIn("public_wopi_url=https://custom-public.example.org", res_fail.stdout)

    def test_failed_install_unmasks_coolwsd_after_cleanup_state_transaction(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        # Fail immediately after apt-get install while COOLWSD_RUNTIME_MASKED is STILL true!
        fx.set_apt_config(simulate_deleted_conffile=True, keep_conffile_missing=True)

        res = fx.run_install()
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("missing after --force-confmiss", res.stderr)
        self.assertFalse((fx.root / "systemd-masked").exists())

        events = fx.events()
        unmask_indices = [i for i, e in enumerate(events) if e == "systemctl unmask --runtime coolwsd.service"]
        stop_indices = [i for i, e in enumerate(events) if e.startswith("systemctl stop ") and "coolwsd.service" in e]
        reload_indices = [i for i, e in enumerate(events) if e == "systemctl daemon-reload"]
        self.assertTrue(unmask_indices, f"Expected unmask event in {events}")
        self.assertTrue(stop_indices, f"Expected stop event in {events}")
        self.assertTrue(reload_indices, f"Expected daemon-reload event in {events}")
        self.assertGreater(
            unmask_indices[-1],
            stop_indices[-1],
            f"unmask must happen AFTER cleanup_state_transaction quiesce/rollback; events={events}",
        )
        self.assertGreater(
            unmask_indices[-1],
            reload_indices[0],
            f"unmask must happen AFTER cleanup_state_transaction daemon-reload; events={events}",
        )

    def test_corrupt_nc_receipt_warns_and_preserves_0600_corrupt_backup(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        fx.setup_nextcloud(pre_enabled=False)

        corrupt_payload = "{this is not valid json!!\n"
        fx.nc_receipt_path.parent.mkdir(parents=True, exist_ok=True)
        fx.nc_receipt_path.write_text(corrupt_payload, encoding="utf-8")
        fx.nc_receipt_path.chmod(0o600)

        res = fx.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("corrupt", res.stderr.lower())
        self.assertIn(str(fx.nc_receipt_corrupt_path), res.stderr)
        self.assertTrue(fx.nc_receipt_corrupt_path.is_file())
        self.assertEqual(fx.nc_receipt_corrupt_path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(fx.nc_receipt_corrupt_path.read_text(encoding="utf-8"), corrupt_payload)
        # New valid receipt is written cleanly
        new_receipt = json.loads(fx.nc_receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(new_receipt["managed_by"], "collabora")
        self.assertEqual(new_receipt["settings"]["wopi_url"]["set"], "http://127.0.0.1:8456")

    def test_wopi_wildcard_validation_rejects_hostname_only_and_unanchored_allow_all_variants(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        self.assertEqual(fx.run_install(AETHERFLOW_BASE_DOMAIN="example.com").returncode, 0)

        bad_patterns = [
            ".*",
            ".+",
            "^.*$",
            "^.+$",
            ".",
            "[a-z.-]+",
            r".+\.[a-z]+",
            r".*\.[a-z]{2,}",
            "https?://.*:[0-9]+",
            "http(s)?://.*",
            "https://[^/]+",
            r"^\d+\.\d+\.\d+\.\d+$",
            r"\V+",
            r"\N+",
            r"[[:print:]]+",
            r"\p{Any}+",
            r"https://[[:alnum:].-]+:443",
            r"[unclosed",
        ]
        good_patterns = [
            r"https://cloud2\.example\.org:443",
            r"https://.*\.example\.org:443",
            r"nextcloud\.other\.org",
            r"10\.0\.0\.[0-9]+",
            r"(foo)?",
        ]

        xml_root = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        wopi = xml_root.find("./storage/wopi")
        ag = xml_root.find("./storage/wopi/alias_groups")
        lok = xml_root.find("./net/lok_allow")
        assert wopi is not None and ag is not None and lok is not None
        for pat in bad_patterns:
            ET.SubElement(wopi, "host", {"allow": "true"}).text = pat
            grp = ET.SubElement(ag, "group")
            ET.SubElement(grp, "host", {"allow": "true"}).text = pat
            ET.SubElement(lok, "host").text = pat
        for pat in good_patterns:
            grp = ET.SubElement(ag, "group")
            ET.SubElement(grp, "host", {"allow": "true"}).text = pat
            for bad_alias in (".+", "[a-z.-]+", "https?://.*:[0-9]+", r"\V+", r"[[:print:]]+"):
                ET.SubElement(grp, "alias").text = bad_alias
        fx.xml_path.write_text(ET.tostring(xml_root, encoding="unicode"), encoding="utf-8")

        res = fx.run_install(AF_PACKAGE_ACTION="update", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        # Fail-closed warnings emitted via print_warn for unparseable/PCRE and allow-all patterns
        self.assertIn(r"\V+", res.stderr)
        self.assertIn(r"\N+", res.stderr)
        self.assertIn(r"[[:print:]]+", res.stderr)
        self.assertIn(r"\p{Any}+", res.stderr)
        self.assertIn(r"https://[[:alnum:].-]+:443", res.stderr)
        self.assertIn("fail-closed", res.stderr)

        updated = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        self.assertEqual(updated.findall("./storage/wopi/host"), [])
        self.assertEqual(updated.findall("./net/lok_allow/host"), [])
        kept_groups = updated.findall("./storage/wopi/alias_groups/group")
        kept_hosts = [g.findtext("host") for g in kept_groups]
        for pat in bad_patterns:
            self.assertNotIn(pat, kept_hosts, f"Allow-all pattern {pat!r} must be rejected")
        for pat in good_patterns:
            self.assertIn(pat, kept_hosts, f"Legitimate pattern {pat!r} must be preserved")
            g = next(x for x in kept_groups if x.findtext("host") == pat)
            self.assertEqual(g.findall("alias"), [], f"Wildcard aliases on {pat!r} must be stripped")

    def test_explicit_admin_pass_tmp_never_ends_up_in_recovery_backup(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)
        self.assertEqual(fx.run_install(TEST_COOLWSD_VERSION="26.04.6.1-1").returncode, 0)

        # Trigger an update with explicit AF_CONFIG_PASS that fails readiness AND fails rollback
        # so the recovery backup directory under AF_RECOVERY_ROOT is PRESERVED on disk!
        fx.set_apt_config(fail_rollback_downgrade=True)
        secret = "SuperSecretExplicitAdmin_42!"
        res = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.6.2-1",
            AF_COLLABORA_ENABLE_ADMIN_CONSOLE="1",
            AF_CONFIG_PASS=secret,
            TEST_READINESS_MODE="refused",
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("Rollback incomplete", res.stderr)

        recovery_root = fx.root / "var/backups/aetherflow-recovery"
        preserved_dirs = list(recovery_root.glob("af-state-*"))
        self.assertTrue(preserved_dirs, "Expected preserved recovery backup on incomplete rollback")
        for fpath in recovery_root.rglob("*"):
            self.assertNotEqual(fpath.name, "admin-pass.tmp", f"admin-pass.tmp leaked into recovery backup: {fpath}")
            if fpath.is_file():
                self.assertNotIn(secret, fpath.read_text(encoding="utf-8", errors="ignore"))
        # Also confirm temporary staging dir under TMPDIR was cleaned up
        self.assertEqual(list((fx.root / "tmp").glob("af-collabora-admin.*")), [])

    def test_purge_removes_empty_apparmor_local_override_and_preserves_operator_override(self) -> None:
        # 1. Empty /etc/apparmor.d/local/usr.bin.coolwsd created by coolwsd.postinst is retained on
        #    DELETE_DATA=false and removed on DELETE_DATA=true purge.
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        self.assertEqual(fx1.run_install().returncode, 0)
        self.assertTrue(fx1.apparmor_local_path.is_file())
        self.assertEqual(fx1.apparmor_local_path.stat().st_size, 0)

        self.assertEqual(fx1.run_remove(DELETE_DATA="false").returncode, 0)
        self.assertTrue(fx1.apparmor_local_path.is_file(), "Retained uninstall must not delete AppArmor local file")

        self.assertEqual(fx1.run_remove(DELETE_DATA="true").returncode, 0)
        self.assertFalse(fx1.apparmor_local_path.exists(), "Purge must remove untouched empty AppArmor local override")

        # 2. Non-empty operator-customized /etc/apparmor.d/local/usr.bin.coolwsd is preserved on purge!
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        self.assertEqual(fx2.run_install().returncode, 0)
        custom_rule = "# Operator local override\n/srv/fonts/** r,\n"
        fx2.apparmor_local_path.write_text(custom_rule, encoding="utf-8")

        self.assertEqual(fx2.run_remove(DELETE_DATA="true").returncode, 0)
        self.assertTrue(fx2.apparmor_local_path.is_file(), "Operator-customized AppArmor override must survive purge")
        self.assertEqual(fx2.apparmor_local_path.read_text(encoding="utf-8"), custom_rule)

    def test_targeted_update_pins_operator_langpacks_and_rolls_back_if_apt_removes_preinstalled(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(
            TEST_COOLWSD_VERSION="26.04.6.1-1",
            TEST_CORE_VERSION="26.04.6-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Seed operator-installed dictionary (manual) and language pack (auto) with range coupling
        # Depends: collaboraofficebasis-core (>= 26.04.6), collaboraofficebasis-core (<= 26.04.6-1)
        apt = fx.apt_state()
        apt["packages"]["collaboraoffice-dict-fr"] = {
            "status": "installed",
            "version": "26.04.6-1",
            "depends": "collaboraofficebasis-core (>= 26.04.6), collaboraofficebasis-core (<= 26.04.6-1)",
            "auto": False,
        }
        apt["packages"]["collaboraofficebasis-fr"] = {
            "status": "installed",
            "version": "26.04.6-1",
            "depends": "collaboraofficebasis-core (>= 26.04.6), collaboraofficebasis-core (<= 26.04.6-1)",
            "auto": True,
        }
        (fx.root / "apt-state.json").write_text(json.dumps(apt, indent=2), encoding="utf-8")

        # 1. Targeted update where repo has both 26.04.7-1 (newest) and 26.04.6-2 (target match):
        #    With remove_unpinned_coupled_when_no_fit=True, any unpinned coupled package would be
        #    silently removed by apt-get -y. Installer MUST pin BOTH langpacks and restore auto marks.
        fx.set_apt_config(
            remove_unpinned_coupled_when_no_fit=True,
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.2-1", "26.04.6.1-1"],
                "code-brand": ["26.04.2-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-2", "26.04.6-1"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-2", "26.04.6-1"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-2", "26.04.6-1"],
                "collaboraoffice-dict-fr": ["26.04.7-1", "26.04.6-2", "26.04.6-1"],
                "collaboraofficebasis-fr": ["26.04.7-1", "26.04.6-2", "26.04.6-1"],
            },
        )
        res2 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.2-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        apt2 = fx.apt_state()["packages"]
        self.assertEqual(apt2["coolwsd"]["version"], "26.04.6.2-1")
        self.assertEqual(apt2["collaboraoffice-dict-fr"]["status"], "installed")
        self.assertEqual(apt2["collaboraoffice-dict-fr"]["version"], "26.04.6-2")
        self.assertFalse(apt2["collaboraoffice-dict-fr"]["auto"], "Manual dict package must remain manual")
        self.assertEqual(apt2["collaboraofficebasis-fr"]["status"], "installed")
        self.assertEqual(apt2["collaboraofficebasis-fr"]["version"], "26.04.6-2")
        self.assertTrue(apt2["collaboraofficebasis-fr"]["auto"], "Auto langpack must retain auto mark")
        upd_installs = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"]
            and any(a.startswith("coolwsd") for a in c["args"])
        ]
        self.assertIn("collaboraoffice-dict-fr=26.04.6-2", upd_installs[-1])
        self.assertIn("collaboraofficebasis-fr=26.04.6-2", upd_installs[-1])

        # 2. Under AF_TARGET_VERSION, a pre-installed package with NO candidate in the repo MUST
        #    be a HARD error BEFORE real apt-get install runs (no upgrade-then-broken-rollback cycle!).
        apt2_mut = fx.apt_state()
        apt2_mut["packages"]["collaboraoffice-dict-de"] = {
            "status": "installed",
            "version": "26.04.6-2",
            "depends": "collaboraofficebasis-core (>= 26.04.6), collaboraofficebasis-core (<= 26.04.6-2)",
            "auto": False,
        }
        (fx.root / "apt-state.json").write_text(json.dumps(apt2_mut, indent=2), encoding="utf-8")
        fx.set_apt_config(
            remove_unpinned_coupled_when_no_fit=True,
            dropped_repo_pkgs=["collaboraoffice-dict-de"],
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.3-1", "26.04.6.2-1"],
                "code-brand": ["26.04.2-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-3", "26.04.6-2"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-3", "26.04.6-2"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-3", "26.04.6-2"],
                "collaboraoffice-dict-fr": ["26.04.7-1", "26.04.6-3", "26.04.6-2"],
                "collaboraofficebasis-fr": ["26.04.7-1", "26.04.6-3", "26.04.6-2"],
            },
        )
        before_real_installs = len(upd_installs)
        res3 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.3-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("no installation candidate", res3.stderr)
        self.assertIn("collaboraoffice-dict-de", res3.stderr)
        self.assertIn("apt-get remove collaboraoffice-dict-de", res3.stderr)
        self.assertNotIn("no longer available", res3.stderr)
        after_real_installs = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"]
            and any(a.startswith("coolwsd") for a in c["args"])
        ]
        self.assertEqual(len(after_real_installs), before_real_installs, "Must refuse BEFORE running real apt-get install")
        apt3 = fx.apt_state()["packages"]
        self.assertEqual(apt3["coolwsd"]["version"], "26.04.6.2-1")
        self.assertEqual(apt3["collaboraofficebasis-core"]["version"], "26.04.6-2")
        self.assertIn("collaboraoffice-dict-de", apt3)
        self.assertEqual(apt3["collaboraoffice-dict-de"]["version"], "26.04.6-2")

        # 3. Defense-in-depth post-apt check: if simulation somehow did not foresee a removal
        #    (skip_sim_remv=True) while prior version 26.04.6-2 IS still in the index, post-apt check
        #    fails closed and rolls back cleanly.
        fx.set_apt_config(
            skip_sim_remv=True,
            remove_unpinned_coupled_when_no_fit=True,
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.2-1"],
                "code-brand": ["26.04.2-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-2"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-2"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-2"],
                "collaboraoffice-dict-fr": ["26.04.7-1", "26.04.6-2"],
                "collaboraofficebasis-fr": ["26.04.7-1", "26.04.6-2"],
                "collaboraoffice-dict-de": ["26.04.6-2"],
            },
        )
        res4 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertNotEqual(res4.returncode, 0)
        self.assertIn("removed pre-installed Collabora package", res4.stderr)
        self.assertIn("collaboraoffice-dict-de", res4.stderr)
        apt4 = fx.apt_state()["packages"]
        self.assertEqual(apt4["coolwsd"]["version"], "26.04.6.2-1")
        self.assertEqual(apt4["collaboraofficebasis-core"]["version"], "26.04.6-2")
        self.assertIn("collaboraoffice-dict-de", apt4)
        self.assertEqual(apt4["collaboraoffice-dict-de"]["version"], "26.04.6-2")

    def test_nextcloud_operator_wopi_url_gates_public_url_and_allowlist_and_logs_actual_values(self) -> None:
        # 1. Fresh install when operator's wopi_url points at another Collabora server while
        #    public_wopi_url and wopi_allowlist are empty: MUST NOT take over either key!
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        fx1.setup_nextcloud(
            pre_enabled=True,
            prev_wopi_url="https://other-collabora.example.org",
            prev_public_wopi_url="",
            prev_callback_url="",
        )
        res1 = fx1.run_install(AF_COLLABORA_WOPI_ALLOWLIST="198.51.100.10/32")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        rc1 = fx1.nc_state()["app_config"]["richdocuments"]
        self.assertEqual(rc1["wopi_url"], "https://other-collabora.example.org")
        self.assertNotIn("public_wopi_url", rc1)
        self.assertNotIn("wopi_allowlist", rc1)
        self.assertNotIn("wopi_callback_url", rc1)
        self.assertFalse(fx1.nc_receipt_path.exists())
        self.assertNotIn("Configured Nextcloud Office", res1.stdout)
        self.assertIn("appear operator-customized", res1.stdout)

        # 2. Update after prior receipt where operator switched ONLY wopi_url to another Collabora server:
        #    MUST NOT overwrite public_wopi_url, wopi_allowlist, or wopi_callback_url!
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        fx2.setup_nextcloud(pre_enabled=False, prev_callback_url="")
        self.assertEqual(fx2.run_install(AETHERFLOW_BASE_DOMAIN="old.example.com").returncode, 0)
        nc2 = fx2.nc_state()
        nc2["app_config"]["richdocuments"]["wopi_url"] = "https://other-collabora.example.org"
        (fx2.root / "nextcloud-occ.json").write_text(json.dumps(nc2, indent=2), encoding="utf-8")

        res2 = fx2.run_install(
            AF_PACKAGE_ACTION="update",
            AETHERFLOW_BASE_DOMAIN="new.example.net",
            AF_COLLABORA_WOPI_ALLOWLIST="198.51.100.20/32",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        rc2 = fx2.nc_state()["app_config"]["richdocuments"]
        self.assertEqual(rc2["wopi_url"], "https://other-collabora.example.org")
        self.assertEqual(rc2["public_wopi_url"], "https://collabora.old.example.com")
        self.assertNotIn("wopi_allowlist", rc2)
        self.assertEqual(rc2["wopi_callback_url"], "https://nextcloud.old.example.com")

        # 3. When apply_wopi=true and operator pre-configured a custom wopi_allowlist (and
        #    AF_COLLABORA_WOPI_ALLOWLIST is unset), info message reports the ACTUAL preserved allowlist.
        fx3 = CollaboraFixture()
        self.addCleanup(fx3.close)
        fx3.setup_nextcloud(pre_enabled=True, prev_wopi_url="", prev_callback_url="https://nextcloud.example.com")
        nc3 = fx3.nc_state()
        nc3["app_config"].setdefault("richdocuments", {})["wopi_allowlist"] = "10.20.30.40/32"
        (fx3.root / "nextcloud-occ.json").write_text(json.dumps(nc3, indent=2), encoding="utf-8")

        res3 = fx3.run_install()
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(fx3.nc_state()["app_config"]["richdocuments"]["wopi_allowlist"], "10.20.30.40/32")
        self.assertIn("WOPI allow-list preserved: 10.20.30.40/32", res3.stdout)
        self.assertNotIn("wopi_allowlist left empty", res3.stdout)

    def test_installed_coolwsd_extras_upgraded_and_pinned_to_exact_target_version(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(
            TEST_COOLWSD_VERSION="26.04.6.1-1",
            TEST_CORE_VERSION="26.04.6-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Seed installed coolwsd-deprecated extra (auto=True) coupled to coolwsd
        apt = fx.apt_state()
        apt["packages"]["coolwsd-deprecated"] = {
            "status": "installed",
            "version": "26.04.6.1-1",
            "depends": "coolwsd (= 26.04.6.1-1)",
            "auto": True,
        }
        (fx.root / "apt-state.json").write_text(json.dumps(apt, indent=2), encoding="utf-8")

        # 1. Untargeted update upgrades coolwsd-deprecated alongside coolwsd and preserves auto=True
        res2 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.6.2-1",
            TEST_CORE_VERSION="26.04.6-2",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        apt2 = fx.apt_state()["packages"]
        self.assertEqual(apt2["coolwsd"]["version"], "26.04.6.2-1")
        self.assertEqual(apt2["coolwsd-deprecated"]["version"], "26.04.6.2-1")
        self.assertTrue(apt2["coolwsd-deprecated"]["auto"], "Auto coolwsd-* extra must retain auto mark")

        # 2. Targeted update pins coolwsd-deprecated to coolwsd's exact AF_TARGET_VERSION
        fx.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.3-1", "26.04.6.2-1"],
                "coolwsd-deprecated": ["26.04.7.1-1", "26.04.6.3-1", "26.04.6.2-1"],
                "code-brand": ["26.04.2-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-3", "26.04.6-2"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-3", "26.04.6-2"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-3", "26.04.6-2"],
            }
        )
        res3 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.3-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        apt3 = fx.apt_state()["packages"]
        self.assertEqual(apt3["coolwsd"]["version"], "26.04.6.3-1")
        self.assertEqual(apt3["coolwsd-deprecated"]["version"], "26.04.6.3-1")
        self.assertTrue(apt3["coolwsd-deprecated"]["auto"])
        upd_installs = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"]
            and any(a.startswith("coolwsd") for a in c["args"])
        ]
        self.assertIn("coolwsd-deprecated=26.04.6.3-1", upd_installs[-1])

        # 3. Targeted update refuses when coolwsd-deprecated lacks the exact target version (even if same series exists)
        fx.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.4-1"],
                "coolwsd-deprecated": ["26.04.7.1-1", "26.04.6.3-1"],
                "code-brand": ["26.04.2-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-4"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-4"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-4"],
            }
        )
        res4 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.4-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertNotEqual(res4.returncode, 0)
        self.assertIn("Cannot pin coupled Collabora package(s)", res4.stderr)
        self.assertIn("coolwsd-* extras", res4.stderr)
        self.assertIn("apt-get remove coolwsd-deprecated", res4.stderr)
        self.assertIn("coolwsd-deprecated", res4.stderr)

    def test_targeted_code_brand_never_upgrades_past_target_or_downgrades_and_warns(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(
            TEST_COOLWSD_VERSION="26.04.6.1-1",
            TEST_CORE_VERSION="26.04.6-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # 1. Repo only has code-brand 26.04.7-1 (> target 26.04.6.2-1):
        #    MUST keep installed code-brand 26.04.2-1 and emit print_warn (never upgrade past target!)
        fx.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.2-1"],
                "code-brand": ["26.04.7-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-2"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-2"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-2"],
            }
        )
        res2 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.2-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.7-1",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(fx.apt_state()["packages"]["code-brand"]["version"], "26.04.2-1")
        self.assertIn("keeping installed code-brand", res2.stderr)

        # 2. Repo has 26.04.7-1 (> target) and 26.04.5-1 (<= target):
        #    MUST pin code-brand=26.04.5-1 (newest <= target) and emit print_warn!
        fx.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.3-1"],
                "code-brand": ["26.04.7-1", "26.04.5-1", "26.04.2-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-3"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-3"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-3"],
            }
        )
        res3 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.3-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.7-1",
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(fx.apt_state()["packages"]["code-brand"]["version"], "26.04.5-1")
        self.assertIn("pinning code-brand=26.04.5-1", res3.stderr)

        # 3. Installed code-brand (26.04.6-2) is newer than repo's <= target build (26.04.5-1):
        #    MUST keep installed code-brand without downgrading or upgrading to 26.04.7-1, and warn!
        apt_mid = fx.apt_state()
        apt_mid["packages"]["code-brand"]["version"] = "26.04.6-2"
        (fx.root / "apt-state.json").write_text(json.dumps(apt_mid, indent=2), encoding="utf-8")
        fx.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.4-1"],
                "code-brand": ["26.04.7-1", "26.04.5-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-4"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-4"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-4"],
            }
        )
        res4 = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.4-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.7-1",
        )
        self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
        self.assertEqual(fx.apt_state()["packages"]["code-brand"]["version"], "26.04.6-2")
        self.assertIn("without downgrading", res4.stderr)

    def test_failed_fresh_install_preserves_preexisting_coolwsd_xml_without_purging(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        # Pre-seed an operator-authored /etc/coolwsd/coolwsd.xml while coolwsd is NOT installed in dpkg
        preexisting_xml = VENDOR_COOLWSD_XML.replace(
            "<server_name desc=\"External hostname:port\" type=\"string\" default=\"\"></server_name>",
            "<server_name desc=\"External hostname:port\" type=\"string\" default=\"\">preexisting.example.org</server_name>",
        )
        fx.xml_path.parent.mkdir(parents=True, exist_ok=True)
        fx.xml_path.write_text(preexisting_xml, encoding="utf-8")
        fx.xml_path.chmod(0o600)

        res = fx.run_install(TEST_READINESS_MODE="refused")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("wopi-discovery", res.stderr)
        purge_cmds = [
            c["args"]
            for c in fx.commands()
            if c["cmd"] == "apt-get" and "purge" in c["args"] and "coolwsd" in c["args"]
        ]
        self.assertEqual(purge_cmds, [], "Failed fresh install must NOT purge coolwsd when coolwsd.xml pre-existed")
        self.assertTrue(fx.xml_path.is_file(), "Pre-existing /etc/coolwsd/coolwsd.xml must survive failed fresh install")
        self.assertEqual(fx.xml_path.read_text(encoding="utf-8"), preexisting_xml)

    def test_purge_removes_validated_corrupt_nc_receipt_and_skips_symlink(self) -> None:
        # 1. Corrupt backup created by installer is retained on DELETE_DATA=false and removed on DELETE_DATA=true
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        fx1.setup_nextcloud(pre_enabled=False)
        fx1.nc_receipt_path.parent.mkdir(parents=True, exist_ok=True)
        fx1.nc_receipt_path.write_text("{bad json\n", encoding="utf-8")
        fx1.nc_receipt_path.chmod(0o600)

        res_inst = fx1.run_install()
        self.assertEqual(res_inst.returncode, 0, res_inst.stdout + res_inst.stderr)
        self.assertTrue(fx1.nc_receipt_corrupt_path.is_file())

        res_rm = fx1.run_remove(DELETE_DATA="false")
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertTrue(fx1.nc_receipt_corrupt_path.is_file(), "Retained uninstall must keep corrupt receipt backup")

        res_purge = fx1.run_remove(DELETE_DATA="true")
        self.assertEqual(res_purge.returncode, 0, res_purge.stdout + res_purge.stderr)
        self.assertFalse(fx1.nc_receipt_corrupt_path.exists(), "Purge must remove validated corrupt receipt backup")
        self.assertFalse(fx1.nc_receipt_path.parent.exists(), "Empty /var/lib/aetherflow/collabora dir should be removed on purge")

        # 2. Symlink at nextcloud-integration.json.corrupt MUST fail validation and NOT be unlinked
        fx2 = CollaboraFixture()
        self.addCleanup(fx2.close)
        self.assertEqual(fx2.run_install().returncode, 0)
        victim = fx2.root / "var/backups/do-not-delete.txt"
        victim.write_text("keep-me\n", encoding="utf-8")
        fx2.nc_receipt_corrupt_path.parent.mkdir(parents=True, exist_ok=True)
        fx2.nc_receipt_corrupt_path.symlink_to(victim)

        res_purge2 = fx2.run_remove(DELETE_DATA="true")
        self.assertEqual(res_purge2.returncode, 0, res_purge2.stdout + res_purge2.stderr)
        self.assertIn("Refusing to remove unsafe path", res_purge2.stderr)
        self.assertTrue(victim.is_file())
        self.assertEqual(victim.read_text(encoding="utf-8"), "keep-me\n")
        self.assertTrue(fx2.nc_receipt_corrupt_path.is_symlink())

    def test_update_simulation_refuses_remv_rejects_older_series_fallback_and_models_missing_rollback_index(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        res1 = fx.run_install(
            TEST_COOLWSD_VERSION="26.04.1.2-1",
            TEST_CORE_VERSION="26.04.1-2",
            TEST_BRAND_VERSION="26.04.1-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # Seed real-world coupled packages:
        # - collaboraofficebasis-base (only existed in 26.04.1-x, dropped later)
        # - collaboraoffice-dict-lt (missing 26.04.1-3..26.04.6-2; only has 26.04.1-2)
        apt = fx.apt_state()
        apt["packages"]["collaboraofficebasis-base"] = {
            "status": "installed",
            "version": "26.04.1-2",
            "depends": "collaboraofficebasis-core (>= 26.04.1), collaboraofficebasis-core (<= 26.04.1-2)",
            "auto": False,
        }
        apt["packages"]["collaboraoffice-dict-lt"] = {
            "status": "installed",
            "version": "26.04.1-2",
            "depends": "collaboraofficebasis-core (>= 26.04.1), collaboraofficebasis-core (<= 26.04.1-2)",
            "auto": False,
        }
        (fx.root / "apt-state.json").write_text(json.dumps(apt, indent=2), encoding="utf-8")

        def real_cool_install_count() -> int:
            return len([
                c for c in fx.commands()
                if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"]
                and any(a.startswith("coolwsd") for a in c["args"])
            ])

        # 1. Untargeted update: apt-get install -s emits Remv for collaboraofficebasis-base and
        #    collaboraoffice-dict-lt -> installer refuses BEFORE masking or running real apt-get install!
        fx.set_apt_config(
            dropped_repo_pkgs=["collaboraofficebasis-base"],
            repo_versions={
                "coolwsd": ["26.04.6.2-1"],
                "code-brand": ["26.04.2-1"],
                "collaboraoffice": ["26.04.6-2"],
                "collaboraofficebasis-core": ["26.04.6-2"],
                "collaboraoffice-ure": ["26.04.6-2"],
                "collaboraoffice-dict-lt": ["26.04.1-2"],
            },
        )
        before_real = real_cool_install_count()
        before_masks = len([s for s in fx.systemctl_calls() if s.startswith("mask ")])
        res_remv = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.6.2-1",
            TEST_CORE_VERSION="26.04.6-2",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertNotEqual(res_remv.returncode, 0)
        self.assertIn("APT simulation would remove pre-installed Collabora package(s)", res_remv.stderr)
        self.assertIn("collaboraofficebasis-base", res_remv.stderr)
        self.assertIn("collaboraoffice-dict-lt", res_remv.stderr)
        self.assertIn("apt-get remove", res_remv.stderr)
        self.assertIn("choose another target", res_remv.stderr)
        self.assertEqual(real_cool_install_count(), before_real, "Must NOT run real apt-get install after simulation Remv")
        self.assertEqual(len([s for s in fx.systemctl_calls() if s.startswith("mask ")]), before_masks)
        apt_unchanged = fx.apt_state()["packages"]
        self.assertEqual(apt_unchanged["coolwsd"]["version"], "26.04.1.2-1")
        self.assertEqual(apt_unchanged["collaboraofficebasis-core"]["version"], "26.04.1-2")
        self.assertIn("collaboraofficebasis-base", apt_unchanged)
        self.assertIn("collaboraoffice-dict-lt", apt_unchanged)

        # 2. Targeted update (26.04.1.4-1): core pins to 26.04.1-4, while collaboraoffice-dict-lt
        #    only has 26.04.1-2 in the same series (older than core pin!) -> MUST reject series-fallback
        #    pin older than core pin BEFORE touching the host!
        apt_no_base = fx.apt_state()
        apt_no_base["packages"].pop("collaboraofficebasis-base", None)
        (fx.root / "apt-state.json").write_text(json.dumps(apt_no_base, indent=2), encoding="utf-8")
        fx.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.1.4-1", "26.04.1.2-1"],
                "code-brand": ["26.04.1-1"],
                "collaboraoffice": ["26.04.1-4", "26.04.1-2"],
                "collaboraofficebasis-core": ["26.04.1-4", "26.04.1-2"],
                "collaboraoffice-ure": ["26.04.1-4", "26.04.1-2"],
                "collaboraoffice-dict-lt": ["26.04.1-2"],
            },
        )
        res_older_fb = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.1.4-1",
            TEST_COOLWSD_VERSION="26.04.1.4-1",
            TEST_CORE_VERSION="26.04.1-4",
            TEST_BRAND_VERSION="26.04.1-1",
        )
        self.assertNotEqual(res_older_fb.returncode, 0)
        self.assertIn("Cannot pin coupled Collabora package(s)", res_older_fb.stderr)
        self.assertIn("collaboraoffice-dict-lt", res_older_fb.stderr)
        self.assertIn("apt-get remove collaboraoffice-dict-lt", res_older_fb.stderr)
        self.assertEqual(real_cool_install_count(), before_real, "Must refuse older series-fallback pin before real apt-get install")
        self.assertEqual(fx.apt_state()["packages"]["coolwsd"]["version"], "26.04.1.2-1")

        # 3. Targeted update with a desktop collaboraoffice-desktop package (never in CODE repo):
        #    HARD error BEFORE apt-get install with NO misleading "no longer available" wording!
        apt_desk = fx.apt_state()
        apt_desk["packages"].pop("collaboraoffice-dict-lt", None)
        apt_desk["packages"]["collaboraoffice-desktop"] = {
            "status": "installed",
            "version": "26.04.1-2",
            "depends": "",
            "auto": False,
        }
        (fx.root / "apt-state.json").write_text(json.dumps(apt_desk, indent=2), encoding="utf-8")
        res_desk = fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.1.4-1",
            TEST_COOLWSD_VERSION="26.04.1.4-1",
            TEST_CORE_VERSION="26.04.1-4",
            TEST_BRAND_VERSION="26.04.1-1",
        )
        self.assertNotEqual(res_desk.returncode, 0)
        self.assertIn("collaboraoffice-desktop", res_desk.stderr)
        self.assertIn("no installation candidate", res_desk.stderr)
        self.assertIn("apt-get remove collaboraoffice-desktop", res_desk.stderr)
        self.assertNotIn("no longer available", res_desk.stderr)
        self.assertEqual(real_cool_install_count(), before_real)

        # 4. APT mock models rollback install failing when prior version is missing from the index:
        #    remove desktop pkg, retire 26.04.1.2-1 from repo_versions, fail readiness -> rollback fails closed!
        apt_clean = fx.apt_state()
        apt_clean["packages"].pop("collaboraoffice-desktop", None)
        (fx.root / "apt-state.json").write_text(json.dumps(apt_clean, indent=2), encoding="utf-8")
        fx.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.6.2-1"],
                "code-brand": ["26.04.2-1"],
                "collaboraoffice": ["26.04.6-2"],
                "collaboraofficebasis-core": ["26.04.6-2"],
                "collaboraoffice-ure": ["26.04.6-2"],
            },
        )
        res_rb_miss = fx.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_COOLWSD_VERSION="26.04.6.2-1",
            TEST_CORE_VERSION="26.04.6-2",
            TEST_BRAND_VERSION="26.04.2-1",
            TEST_READINESS_MODE="refused",
        )
        self.assertNotEqual(res_rb_miss.returncode, 0)
        self.assertIn("Rollback incomplete", res_rb_miss.stderr)
        log_text = (fx.root / "var/log/aetherflow/install-collabora.log").read_text(encoding="utf-8")
        self.assertIn("was not found", log_text)

    def test_wopi_classifier_keeps_valid_bracket_and_pcre_quote_and_strips_alpha_allow_all(self) -> None:
        fx = CollaboraFixture()
        self.addCleanup(fx.close)

        self.assertEqual(fx.run_install(AETHERFLOW_BASE_DOMAIN="example.com").returncode, 0)

        valid_patterns = [
            r"https://nextcloud[.]example[.]org:443",
            r"cloud[.]example[.]com",
            r"https://cloud\.example\.com[:0-9]*",
            r"\[::1\]",
            r"\Qcloud.example.com\E",
        ]
        near_allow_all_patterns = [
            r"[a-z.]+",
            r"[[:alpha:].]+",
            r"[[:lower:].]+",
            r"\w+\.\w+",
            r"[a-z]+\.[a-z]+",
            r"https?://[a-z.]+(:[0-9]+)?",
        ]
        unsupported_posix_patterns = [
            r"[[.ch.]]",
            r"[[=a=]]",
            r"[[:bogus:]]",
            r"[[:123]]",
        ]

        xml_root = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        ag = xml_root.find("./storage/wopi/alias_groups")
        lok = xml_root.find("./net/lok_allow")
        assert ag is not None and lok is not None
        for pat in valid_patterns:
            grp = ET.SubElement(ag, "group")
            ET.SubElement(grp, "host", {"allow": "true"}).text = pat
            ET.SubElement(lok, "host").text = pat
        for pat in near_allow_all_patterns + unsupported_posix_patterns:
            grp = ET.SubElement(ag, "group")
            ET.SubElement(grp, "host", {"allow": "true"}).text = pat
            ET.SubElement(lok, "host").text = pat
        fx.xml_path.write_text(ET.tostring(xml_root, encoding="unicode"), encoding="utf-8")

        res = fx.run_install(AF_PACKAGE_ACTION="update", AETHERFLOW_BASE_DOMAIN="example.com")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        updated = ET.fromstring(fx.xml_path.read_text(encoding="utf-8"))
        kept_hosts = [g.findtext("host") for g in updated.findall("./storage/wopi/alias_groups/group")]
        kept_lok = [h.text for h in updated.findall("./net/lok_allow/host")]

        for pat in valid_patterns:
            self.assertIn(pat, kept_hosts, f"Valid WOPI pattern {pat!r} must NOT be stripped")
            self.assertIn(pat, kept_lok, f"Valid LOK pattern {pat!r} must NOT be stripped")
        for pat in near_allow_all_patterns:
            self.assertNotIn(pat, kept_hosts, f"Near allow-all pattern {pat!r} must be stripped from WOPI")
            self.assertNotIn(pat, kept_lok, f"Near allow-all pattern {pat!r} must be stripped from lok_allow")
            self.assertIn(pat, res.stderr, f"Expected warning for stripped allow-all pattern {pat!r}")
        for pat in unsupported_posix_patterns:
            self.assertNotIn(pat, kept_hosts, f"Unsupported POSIX pattern {pat!r} must be stripped")
            self.assertNotIn(pat, kept_lok, f"Unsupported POSIX pattern {pat!r} must be stripped")
            self.assertIn(pat, res.stderr, f"Expected fail-closed warning for unsupported POSIX pattern {pat!r}")

    def test_targeted_code_brand_keep_clears_reinstall_set_on_marker_and_missing_receipt(self) -> None:
        # 1. Reinstall marker for code-brand exists while target forces code-brand <keep>:
        #    must remove code-brand from AF_APT_REINSTALL_PACKAGES with print_warn so shared wrapper
        #    does NOT append bare `code-brand --reinstall` and upgrade past target!
        fx1 = CollaboraFixture()
        self.addCleanup(fx1.close)
        res1 = fx1.run_install(
            TEST_COOLWSD_VERSION="26.04.6.1-1",
            TEST_CORE_VERSION="26.04.6-1",
            TEST_BRAND_VERSION="26.04.2-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        marker = fx1.root / "var/lib/aetherflow/apt-reinstall-required/code-brand"
        marker.parent.mkdir(parents=True, exist_ok=True)
        marker.write_text("26.04.2-1\n", encoding="utf-8")
        marker.chmod(0o600)

        fx1.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.2-1"],
                "code-brand": ["26.04.7-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-2"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-2"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-2"],
            }
        )
        res1_upd = fx1.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.2-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.7-1",
        )
        self.assertEqual(res1_upd.returncode, 0, res1_upd.stdout + res1_upd.stderr)
        self.assertEqual(fx1.apt_state()["packages"]["code-brand"]["version"], "26.04.2-1")
        self.assertIn("Removed code-brand from pending APT reinstall set", res1_upd.stderr)
        real_installs1 = [
            c["args"]
            for c in fx1.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"]
            and any(a.startswith("coolwsd") for a in c["args"])
        ]
        self.assertTrue(real_installs1)
        self.assertFalse(
            any(a == "code-brand" or a.startswith("code-brand=") for a in real_installs1[-1]),
            f"Shared wrapper must NOT append code-brand when kept; args={real_installs1[-1]}",
        )

        # 2. Missing .af-version receipt also puts installed code-brand into AF_APT_REINSTALL_PACKAGES:
        #    must STILL keep code-brand at 26.04.2-1 with warning!
        fx1.receipt_path.unlink()
        fx1.set_apt_config(
            repo_versions={
                "coolwsd": ["26.04.7.1-1", "26.04.6.3-1"],
                "code-brand": ["26.04.7-1"],
                "collaboraoffice": ["26.04.7-1", "26.04.6-3"],
                "collaboraofficebasis-core": ["26.04.7-1", "26.04.6-3"],
                "collaboraoffice-ure": ["26.04.7-1", "26.04.6-3"],
            }
        )
        res2_upd = fx1.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="26.04.6.3-1",
            TEST_COOLWSD_VERSION="26.04.7.1-1",
            TEST_CORE_VERSION="26.04.7-1",
            TEST_BRAND_VERSION="26.04.7-1",
        )
        self.assertEqual(res2_upd.returncode, 0, res2_upd.stdout + res2_upd.stderr)
        self.assertEqual(fx1.apt_state()["packages"]["code-brand"]["version"], "26.04.2-1")
        self.assertIn("Removed code-brand from pending APT reinstall set", res2_upd.stderr)
        real_installs2 = [
            c["args"]
            for c in fx1.commands()
            if c["cmd"] == "apt-get" and "install" in c["args"] and "-s" not in c["args"]
            and any(a.startswith("coolwsd") for a in c["args"])
        ]
        self.assertFalse(
            any(a == "code-brand" or a.startswith("code-brand=") for a in real_installs2[-1]),
            f"Shared wrapper must NOT append code-brand on missing receipt; args={real_installs2[-1]}",
        )

    def test_default_paths_are_rewritable_without_env_overrides(self) -> None:
        installer_src = INSTALL_SCRIPT.read_text(encoding="utf-8")
        remover_src = REMOVE_SCRIPT.read_text(encoding="utf-8")
        for label, src in (("installpackage-collabora", installer_src), ("removepackage-collabora", remover_src)):
            for forbidden in (
                ":-/var/log/aetherflow",
                ":-/install",
                ":-/tmp",
                ":-/proc/meminfo",
            ):
                self.assertNotIn(
                    forbidden,
                    src,
                    f"{label} must assign default paths to plain variables before parameter expansion so fixture path rewriting captures them",
                )
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/install-${PACKAGE_NAME}.log"', installer_src)
        self.assertIn('DEFAULT_LOCK_DIR="/install"', installer_src)
        self.assertIn('DEFAULT_TMPDIR="/tmp"', installer_src)
        self.assertIn('DEFAULT_MEMINFO_PATH="/proc/meminfo"', installer_src)
        self.assertIn('DEFAULT_MEMINFO_PATH="${AF_PROC_ROOT}/meminfo"', installer_src)
        self.assertIn('DEFAULT_LOGFILE="/var/log/aetherflow/remove-${PACKAGE_NAME}.log"', remover_src)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class CollaboraCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self) -> None:
        self.assert_catalog_package_lifecycle("collabora")


if __name__ == "__main__":
    unittest.main()
