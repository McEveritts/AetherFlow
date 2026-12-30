"""Load production shell helpers without sourcing host paths or credentials."""
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

COMMON_LIB_MODULES = (
    "logging_archives.sh",
    "versions_apt.sh",
    "state_downloads.sh",
    "state_restore.sh",
    "config_database.sh",
    "vpn_dns.sh",
    "firewall.sh",
    "apache_dns_locks.sh",
    "package_locks.sh",
    "redaction_receipts.sh",
    "systemd_credentials.sh",
)


def read_common_sh_source(root=ROOT):
    """Return the resolved self-contained source of packages/common.sh + packages/lib/*.sh in exact loader order."""
    base = Path(root)
    loader = (base / "packages/common.sh").read_text(encoding="utf-8")
    lib_dir = base / "packages/lib"
    if not lib_dir.is_dir():
        return loader
    preamble = loader.split("_AF_COMMON_DIR=", 1)[0]
    logging_src = (lib_dir / "logging_archives.sh").read_text(encoding="utf-8").rstrip("\n")
    marker = "\ntimestamp() {"
    if marker in logging_src:
        logging_src = logging_src.replace(
            marker,
            '\nif [[ "${AF_SKIP_COMMON_INIT:-0}" != "1" ]]; then\n    af_ensure_lock_dir "$LOCK_DIR"\n    af_prepare_logfile_path "$LOGFILE"\nfi\n' + marker,
            1,
        )
    parts = [
        preamble.rstrip("\n"),
        logging_src,
    ]
    for module in COMMON_LIB_MODULES[1:]:
        parts.append((lib_dir / module).read_text(encoding="utf-8").rstrip("\n"))
    parts.append("load_master_credentials\n_AF_COMMON_SH_LOADED=1\n")
    return "\n\n".join(parts)


def stage_common_sh_into(dst_packages_dir, root=ROOT, rebase_root=None):
    """Copy packages/common.sh and packages/lib/*.sh into a staged packages directory.

    When *rebase_root* is provided, rewrite host filesystem paths in common.sh
    and every module under lib/*.sh so staged helpers remain strictly confined
    under *rebase_root*.
    """
    import shutil

    base = Path(root)
    dst = Path(dst_packages_dir)
    dst.mkdir(parents=True, exist_ok=True)
    shutil.copy2(base / "packages/common.sh", dst / "common.sh")
    src_lib = base / "packages/lib"
    if src_lib.is_dir():
        dst_lib = dst / "lib"
        if dst_lib.exists():
            shutil.rmtree(dst_lib)
        shutil.copytree(src_lib, dst_lib)
    if rebase_root is not None:
        common_dst = dst / "common.sh"
        common_dst.write_text(
            rebase_host_paths(common_dst.read_text(encoding="utf-8"), rebase_root),
            encoding="utf-8",
        )
        dst_lib = dst / "lib"
        if dst_lib.is_dir():
            for lib_file in sorted(dst_lib.glob("*.sh")):
                lib_file.write_text(
                    rebase_host_paths(lib_file.read_text(encoding="utf-8"), rebase_root),
                    encoding="utf-8",
                )
    return dst / "common.sh"


def common_functions(*names):
    names = tuple(dict.fromkeys((
        'af_prepare_logfile_path', 'af_mkdir_p_0755', 'af_open_package_lock', 'af_logged', 'af_logged_stderr', 'af_github_curl', 'deb_compare_versions',
        'af_strip_version_prefix', 'af_normalize_exact_registry_version', 'af_read_npm_package_version',
        'af_validate_exact_apt_version', 'installed_apt_package_version', 'apt_package_raw_status',
        'apt_package_has_active_or_transitional_payload', 'apt_package_is_lockstep',
        'verify_apt_package_installed', 'resolve_installed_apt_package_version',
        'af_resolve_recovery_root', 'af_prepare_recovery_root', 'af_create_recovery_backup_dir',
        'af_update_channel', 'af_is_nightly', 'af_version_order_python',
        *names,
    )))
    if 'github_latest_tag' in names or 'af_github_latest_release_json' in names:
        names = tuple(dict.fromkeys((*names, 'af_github_latest_release_json')))
    if 'backup_configured_database' in names or 'restore_configured_database' in names:
        names = tuple(dict.fromkeys((*names, 'configured_database_connection', 'configured_postgresql_cleanup',
                                     'validate_config_paths', 'safe_config_python')))
    if 'safe_rm_rf' in names or 'wait_for_service_ready' in names:
        names = tuple(dict.fromkeys((*names, 'validate_config_paths', 'safe_config_python', 'application_readiness_url', 'af_emit_readiness_record')))
    if 'wait_for_apache_app_ready' in names or 'apache_app_enter_maintenance' in names:
        names = tuple(dict.fromkeys((*names, 'apache_app_readiness_target', 'apache_app_probe_body_is_healthy', 'apache_app_name_site',
                                     'apache_app_prepare_maintenance_vhost', 'apache_app_capture_worker_pids',
                                     'apache_app_drain_workers', 'apache_app_verify_quiesced',
                                     'apache_app_swap_site_symlink', 'apache_app_enter_maintenance',
                                     'apache_app_quiesce_for_rollback', 'apache_app_activate_vhost',
                                     'apache_app_resume_after_rollback',
                                     'validate_config_paths', 'safe_config_python')))
    if any(n in names for n in ('snapshot_app_state', 'safe_restore_path_from_backup', 'restore_app_state', 'snapshot_state_dirs', 'restore_state_snapshot')):
        names = tuple(dict.fromkeys((*names, 'af_state_snapshot_filter_for_path', 'af_filtered_state_snapshot_op')))
    if 'begin_state_transaction' in names or 'apt-get' in names or 'rollback_apt_packages' in names:
        names = tuple(dict.fromkeys((*names, 'installed_apt_package_version', 'apt_reinstall_marker_path',
                                     'record_apt_package_for_rollback', 'prepare_apt_package_transaction',
                                     '_af_apt_lock_timeout_value', '_af_apt_args_have_lock_timeout',
                                     'apt-get', 'rollback_apt_packages', 'clear_apt_reinstall_markers', 'write_config_file',
                                     'derive_app_password', 'check_disk_space')))
    if any(n in names for n in ('queue_app_version', 'stage_app_archive', 'begin_state_transaction')):
        names = tuple(dict.fromkeys((*names, 'copy_app_version_file')))
    if 'replace_app_tree' in names or 'finish_app_archive_update' in names:
        names = tuple(dict.fromkeys((*names, 'prune_app_archive_backups')))
    if 'stop_systemd_unit' in names:
        names = tuple(dict.fromkeys((*names, 'quiesce_services_for_rollback', 'retained_bind_address')))
    if 'download_file' in names or 'download_servarr_archive' in names:
        names = tuple(dict.fromkeys((*names, 'download_file_with_release_json',
                                     'af_prepare_logfile_path', 'af_validate_tar_archive')))
    if 'git_checkout_version' in names:
        names = tuple(dict.fromkeys((*names, 'git_stage_exact_revision')))
    if 'af_emit_readiness_record' in names or 'safe_config_python' in names:
        names = tuple(dict.fromkeys((*names, 'safe_config_python', 'af_local_readiness_python',
                                     'af_wait_local_web_services')))
    if 'write_lock' in names:
        names = tuple(dict.fromkeys((*names, 'launch_detached_helper')))
    if any(n in names for n in ('af_sync_wireguard_client_dns', 'af_adguard_ensure_bind_host', 'af_adguard_dns_ready_for_vpn', 'af_tailscale_ipv4', 'af_check_dns_port_53_hosts')):
        names = tuple(dict.fromkeys((*names, 'af_cmd_usable_in_env', 'af_wireguard_server_ipv4',
                                     'af_adguard_dns_ready_for_vpn', 'validate_config_paths', 'safe_config_python')))
    if any(n in names for n in ('af_firewall_open_port', 'af_firewall_close_port', 'af_firewall_sync_package_ports', 'af_firewall_close_package', 'af_firewall_tag')):
        names = tuple(dict.fromkeys((*names,
                                     '_af_fw_log_info', '_af_fw_log_warn', '_af_fw_log_error',
                                     '_af_fw_cmd_available', '_af_fw_valid_package', '_af_fw_valid_port_proto',
                                     'af_firewall_tag', '_af_fw_ufw_is_active', '_af_fw_iptables_catchall_line',
                                     '_af_fw_iptables_family_is_active', '_af_fw_persist_iptables',
                                     '_af_fw_ufw_plan', '_af_fw_iptables_plan', '_af_fw_iptables_insert_rule',
                                     'af_firewall_open_port', 'af_firewall_close_port',
                                     'af_firewall_sync_package_ports', 'af_firewall_close_package')))
    source = read_common_sh_source()
    functions = []
    for name in names:
        start = source.index(f"\n{name}() ") + 1
        opening = source[start:source.index("\n", start)]
        ending = "\n)\n" if opening.endswith("(") else "\n}\n"
        end = source.index(ending, start) + len(ending)
        functions.append(source[start:end])
    return "\n".join(functions)


HOST_SLASH_PREFIXES = (
    "/usr/local/",
    "/usr/libexec/",
    "/usr/share/",
    "/usr/lib/",
    "/usr/sbin/",
    "/usr/bin/",
    "/etc/",
    "/var/",
    "/opt/",
    "/home/",
    "/root/",
    "/run/",
    "/srv/",
    "/mnt/",
    "/install/",
    "/data/",
)

HOST_BARE_PREFIXES = (
    "/etc",
    "/var",
    "/opt",
    "/home",
    "/root",
    "/run",
    "/srv",
    "/mnt",
    "/install",
    "/data",
)

DEFAULT_PRESERVED_HOST_PATHS = (
    "/usr/bin/env",
    "/usr/bin/flock",
    "/usr/bin/python3",
    "/usr/sbin/nologin",
)


def replace_paths_once(source, replacements):
    """Rebase fixture paths once, even when TMPDIR itself contains /home/."""
    import re
    mapping = dict(replacements)
    pattern = re.compile("|".join(re.escape(path) for path in sorted(mapping, key=len, reverse=True)))
    return pattern.sub(lambda match: mapping[match.group(0)], source)


def rebase_host_paths(source, root, *, preserve_paths=DEFAULT_PRESERVED_HOST_PATHS):
    """Single-pass, idempotent host-path rebaser for synthetic shell test sandboxes.

    Rewrites every host filesystem prefix (including /var/cache, /var/log, /var/backups,
    /etc/Swizzin, /etc/os-release, /etc/apt/preferences.d, /usr/share, /usr/libexec,
    /run, /home, /root, /opt, /srv, /mnt, /install, /data, etc.) under *root* without
    double-rebasing paths already rooted at *root* (even when TMPDIR contains /home/),
    without corrupting URLs or glob/suffix patterns (like */install or %/install),
    and without breaking host runtime interpreters like /usr/bin/env or /usr/bin/python3.
    """
    import re

    root_str = str(Path(root)).rstrip("/")
    preserved_alts = [re.escape(root_str) + r"(?=/|[^A-Za-z0-9_.-]|$)"]
    for path in sorted(preserve_paths, key=len, reverse=True):
        if path == "/usr/bin/python3":
            preserved_alts.append(r"/usr/bin/python3(?:\.[0-9]+)*(?![A-Za-z0-9_.-])")
        else:
            preserved_alts.append(re.escape(path) + r"(?![A-Za-z0-9_.-])")

    slash_alt = "|".join(re.escape(prefix) for prefix in HOST_SLASH_PREFIXES)
    bare_alt = "|".join(re.escape(prefix) for prefix in HOST_BARE_PREFIXES)
    pattern = re.compile(
        r"(?P<keep>" + "|".join(preserved_alts) + r")"
        + r"|(?<![A-Za-z0-9_/.}*?%])(?P<rebase>(?:" + slash_alt + r")|(?:" + bare_alt + r")(?![A-Za-z0-9_./-]))"
    )

    def _sub(match):
        if match.group("keep") is not None:
            return match.group(0)
        return root_str + match.group("rebase")

    return pattern.sub(_sub, source)


def find_unrebased_host_paths(text, root, *, preserve_paths=DEFAULT_PRESERVED_HOST_PATHS):
    """Return [(line_no, path, line_snippet)] for any host paths left unrebased in *text*."""
    import re

    root_str = str(Path(root)).rstrip("/")
    cleaned = text.replace(root_str, "__SYNTH_ROOT__")
    cleaned = re.sub(r"https?://[^\s\"'<>]+", "", cleaned)

    slash_alt = "|".join(re.escape(prefix) for prefix in HOST_SLASH_PREFIXES)
    bare_alt = "|".join(re.escape(prefix) for prefix in HOST_BARE_PREFIXES)
    path_re = re.compile(
        r"(?<![A-Za-z0-9_/.}*?%])(?:(?:" + slash_alt + r")[A-Za-z0-9_.*{}$-]*(?:/[A-Za-z0-9_.*{}$-]+)*"
        + r"|(?:" + bare_alt + r")(?![A-Za-z0-9_./-]))"
    )
    allowed_exact = set(preserve_paths) | {"/usr/bin", "/usr/sbin", "/usr/local/bin", "/usr/local/sbin"}

    leaks = []
    for idx, line in enumerate(cleaned.splitlines(), 1):
        if line.lstrip().startswith("#"):
            continue
        for match in path_re.finditer(line):
            candidate = match.group(0)
            if candidate in allowed_exact or re.fullmatch(r"/usr/bin/python3(?:\.[0-9]+)*", candidate):
                continue
            leaks.append((idx, candidate, line.strip()))
    return leaks


def installer_common_functions(*names):
    helpers = (
        "queue_app_version", "commit_app_versions", "write_app_version", "resolve_installed_binary_version",
        "safe_restore_path_from_backup", "safe_rm_rf", "safe_config_python", "validate_config_paths",
        "snapshot_app_state", "restore_app_state", "retain_successful_app_backups", "snapshot_state_dirs", "restore_state_snapshot",
        "begin_state_transaction", "cleanup_state_transaction", "systemd_unit_inactive", "stop_systemd_unit", "quiesce_services_for_rollback",
        "verify_systemd_service_active", "wait_for_service_ready", "verify_sha256", "verify_download_sha256", "download_file",
        "af_firewall_open_port", "af_firewall_close_port", "af_firewall_sync_package_ports", "af_firewall_close_package",
    )
    return common_functions(*dict.fromkeys((*names, *helpers)))


# Functions for the fake host commands that installers start dozens of times per run. A Python mock
# spends about 20 ms starting up and a /bin/sh one under 1 ms, so commands that only log a call,
# keep a flag or return a fixed answer are written in sh and start with this library. It uses only
# builtins and absolute paths, because a mock may itself be the first match on PATH.
SHELL_MOCK_LIB = r"""
# log_call WORD...: append the words to $CALL_LOG as one line, exactly as json.dumps() writes them.
log_call() {
    _line=
    for _word; do
        case $_word in
            *[!\ -~]* | *[\\\"]*)
                # Quotes, backslashes, control characters and non-ASCII text need real JSON escaping.
                /usr/bin/python3 -IS -c 'import json, sys; print(json.dumps(sys.argv[1:]))' "$@" >> "$CALL_LOG"
                return
                ;;
        esac
        _line="$_line, \"$_word\""
    done
    printf '[%s]\n' "${_line#, }" >> "$CALL_LOG"
}

# print_dpkg_format FORMAT STATUS VERSION: what `dpkg-query -W -f=FORMAT` prints for one package.
print_dpkg_format() {
    _rest=$1 _text= _status='${db:Status-Status}' _version='${Version}'
    while [ -n "$_rest" ]; do
        case $_rest in
            "$_status"*) _text=$_text$2 _rest=${_rest#"$_status"} ;;
            "$_version"*) _text=$_text$3 _rest=${_rest#"$_version"} ;;
            '\n'*) _text="$_text
" _rest=${_rest#??} ;;
            *) _text=$_text${_rest%"${_rest#?}"} _rest=${_rest#?} ;;
        esac
    done
    printf '%s' "$_text"
}

# parse_curl_args ARG...: set $url to the last URL, $output to the -o path and $write_out to the
# -w format. Reads and discards a config given on standard input with `-K -`.
parse_curl_args() {
    url= output= write_out= _previous=
    for _word; do
        case $_previous in
            -o | --output) output=$_word ;;
            -w | --write-out) write_out=$_word ;;
            -K | --config) [ "$_word" != - ] || /usr/bin/cat > /dev/null ;;
        esac
        case $_word in http://* | https://*) url=$_word ;; esac
        _previous=$_word
    done
}

# send_body FILE: deliver a response body the way curl does, to $output or to standard output.
send_body() {
    if [ -z "$output" ]; then
        /usr/bin/cat -- "$1"
    elif [ "$output" != /dev/null ]; then
        /usr/bin/cat -- "$1" > "$output"
    fi
}

# compare_versions ARG...: real `dpkg --compare-versions`, or the Python port on other systems.
compare_versions() {
    [ ! -x /usr/bin/dpkg ] || exec /usr/bin/dpkg "$@"
    exec /usr/bin/python3 "__AF_TESTS_DIR__/installer_test_helpers.py" "$@"
}
""".replace("__AF_TESTS_DIR__", str(Path(__file__).resolve().parent))


def shell_mock(body):
    """Return the text of an executable /bin/sh mock command that can use SHELL_MOCK_LIB."""
    return "#!/bin/sh\n" + SHELL_MOCK_LIB + body


def dpkg_compare_versions_exit_code(arguments):
    """Evaluate `dpkg --compare-versions <v1> <op> <v2>` using `/usr/bin/dpkg` when available,
    falling back to Debian Policy §5.6.12 pure-Python ordering on non-Debian test hosts."""
    import os
    import subprocess

    if os.path.exists("/usr/bin/dpkg"):
        return subprocess.run(["/usr/bin/dpkg", *arguments]).returncode

    idx = list(arguments).index("--compare-versions")
    if idx + 3 >= len(arguments):
        return 2
    v1, op, v2 = arguments[idx + 1], arguments[idx + 2], arguments[idx + 3]

    def _deb_split(ver):
        epoch = 0
        if ":" in ver:
            ep, rest = ver.split(":", 1)
            if not ep.isdigit():
                return None
            epoch, ver = int(ep), rest
        upstream, rev = ver.rsplit("-", 1) if "-" in ver else (ver, "")
        return epoch, upstream, rev

    def _deb_order(ch):
        if ch == "~":
            return -1
        if ("A" <= ch <= "Z") or ("a" <= ch <= "z"):
            return ord(ch)
        return ord(ch) + 256

    def _deb_part_cmp(a, b):
        i = j = 0
        na, nb = len(a), len(b)
        while i < na or j < nb:
            while (i < na and not a[i].isdigit()) or (j < nb and not b[j].isdigit()):
                ca = _deb_order(a[i]) if i < na and not a[i].isdigit() else 0
                cb = _deb_order(b[j]) if j < nb and not b[j].isdigit() else 0
                if ca != cb:
                    return -1 if ca < cb else 1
                if i < na and not a[i].isdigit():
                    i += 1
                if j < nb and not b[j].isdigit():
                    j += 1
            ia, jb = i, j
            while i < na and a[i].isdigit():
                i += 1
            while j < nb and b[j].isdigit():
                j += 1
            da = int(a[ia:i] or "0")
            db = int(b[jb:j] or "0")
            if da != db:
                return -1 if da < db else 1
        return 0

    s1, s2 = _deb_split(v1), _deb_split(v2)
    if s1 is None or s2 is None:
        return 2
    e1, u1, r1 = s1
    e2, u2, r2 = s2
    c = (-1 if e1 < e2 else (1 if e1 > e2 else 0)) or _deb_part_cmp(u1, u2) or _deb_part_cmp(r1, r2)
    ops = {
        "lt": c < 0, "<<": c < 0,
        "le": c <= 0, "<=": c <= 0, "<": c <= 0,
        "eq": c == 0, "=": c == 0,
        "ne": c != 0,
        "ge": c >= 0, ">=": c >= 0, ">": c >= 0,
        "gt": c > 0, ">>": c > 0,
    }
    if op not in ops:
        return 2
    return 0 if ops[op] else 1


if __name__ == "__main__":
    import sys

    if "--compare-versions" in sys.argv[1:]:
        raise SystemExit(dpkg_compare_versions_exit_code(sys.argv[1:]))
    raise SystemExit(2)
