#!/usr/bin/env python3
"""Focused WOPI and lok_allow regex classifier security tests for Collabora Online (CODE)."""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
INSTALL_SCRIPT = ROOT / "packages/package/install/installpackage-collabora"

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import (  # noqa: E402
    installer_common_functions,
    replace_paths_once,
)

EXPECTED_FPR = "7EB1530818B7683284483B7BD8915E456E7C440E"
FIXTURE_KEY_BYTES = b"\x99\x01\x0d\x04COLLABORA-TEST-BINARY-KEYRING-V1\n"
FIXTURE_KEY_SHA256 = hashlib.sha256(FIXTURE_KEY_BYTES).hexdigest()
_CACHED_COMMON_HELPERS: str | None = None
_CACHED_INSTALL_SOURCE: str | None = None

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
    """Disposable filesystem + mocked host toolchain for Collabora WOPI XML reconciliation tests."""

    def __init__(self, mem_total_kb: int = 8388608, mem_avail_kb: int = 6291456) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="af-collabora-test-")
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
        for name in ("apt-get", "apt-cache", "apt-mark", "dpkg", "dpkg-query"):
            _write_executable(self.root / "mock-bin" / name, rendered)
        rq = json.dumps(str(self.root))
        _write_executable(
            self.root / "mock-bin/curl",
            CURL_SHIM_TEMPLATE.format(root_quoted=rq),
        )
        _write_executable(
            self.root / "mock-bin/systemctl",
            f"""#!/bin/sh
ROOT={rq}
sub="$1"
case "$sub" in
    daemon-reload|reset-failed) exit 0 ;;
    mask) : > "$ROOT/systemd-masked"; exit 0 ;;
    unmask) rm -f "$ROOT/systemd-masked"; exit 0 ;;
    is-active)
        if [ -f "$ROOT/systemd-active" ]; then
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
    start|restart) : > "$ROOT/systemd-active"; exit 0 ;;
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
        printf 'pub:-:2048:1:D8915E456E7C440E:1750189145:::-:::scESC::::::23::0:\\n'
        printf 'fpr:::::::::%s:\\n' "{EXPECTED_FPR}"
        printf 'uid:-::::1750189145::9482207FA807E441F1B919C958913A3B476AD4BE::Collabora:::\\n'
        printf 'sub:-:2048:1:F82AA27C59E60D6B:1750189145::::::e::::::23:\\n'
        printf 'fpr:::::::::DA592661C6048494D8458CBDF82AA27C59E60D6B:\\n'
        exit 0
        ;;
esac
exit 0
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
        _write_executable(self.root / "mock-bin/hostname", "#!/bin/sh\necho aetherflow-test\nexit 0\n")
        _write_executable(self.root / "mock-bin/chown", "#!/bin/sh\nexit 0\n")
        _write_executable(self.root / "mock-bin/mountpoint", "#!/bin/sh\nexit 1\n")
        _write_executable(self.root / "mock-bin/sleep", "#!/bin/sh\nexit 0\n")

    def _setup_common_and_scripts(self) -> None:
        global _CACHED_COMMON_HELPERS, _CACHED_INSTALL_SOURCE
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

    def _base_env(self) -> dict[str, str]:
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

    @property
    def xml_path(self) -> Path:
        return self.root / "etc/coolwsd/coolwsd.xml"


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class CollaboraInstallerTests(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
