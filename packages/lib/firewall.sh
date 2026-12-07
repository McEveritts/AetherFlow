# AetherFlow shared helpers: Host firewall port management for Marketplace packages.
# Opens/closes tagged <port>/<proto> rules on active UFW or iptables/ip6tables fallback,
# preserving operator rules, never resetting/enabling UFW, and never changing default policies.
# Sourced by packages/common.sh; do not execute directly.

_af_fw_log_info() {
    if declare -F log_info >/dev/null 2>&1; then
        log_info "$*"
    else
        printf '[INFO] %s\n' "$*"
    fi
}

_af_fw_log_warn() {
    if declare -F log_warn >/dev/null 2>&1; then
        log_warn "$*"
    else
        printf '[WARN] %s\n' "$*" >&2
    fi
}

_af_fw_log_error() {
    if declare -F print_error >/dev/null 2>&1; then
        print_error "$*"
    elif declare -F log_error >/dev/null 2>&1; then
        log_error "$*"
    else
        printf '[ERROR] %s\n' "$*" >&2
    fi
}

_af_fw_cmd_available() {
    local cmd="$1"
    if declare -F af_cmd_usable_in_env >/dev/null 2>&1; then
        af_cmd_usable_in_env "$cmd"
        return $?
    fi
    local resolved=""
    resolved="$(command -v "$cmd" 2>/dev/null || true)"
    [[ -n "$resolved" ]] || return 1
    if [[ -n "${TEST_ROOT:-}" && "$resolved" != "${TEST_ROOT}"* ]] || [[ -n "${AF_FIXTURE_ROOT:-}" && "$resolved" != "${AF_FIXTURE_ROOT}"* ]]; then
        return 1
    fi
    return 0
}

_af_fw_valid_package() {
    local pkg="${1:-}"
    [[ "$pkg" =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$ ]]
}

_af_fw_valid_port_proto() {
    local spec="${1:-}"
    [[ "$spec" =~ ^([1-9][0-9]{0,4})/(tcp|udp)$ ]] || return 1
    local port="${BASH_REMATCH[1]}"
    (( 10#$port >= 1 && 10#$port <= 65535 ))
}

af_firewall_tag() {
    local pkg="${1:-}"
    if ! _af_fw_valid_package "$pkg"; then
        _af_fw_log_error "Invalid package name for firewall tag: ${pkg}"
        return 1
    fi
    printf 'AetherFlow: %s\n' "$pkg"
}

_af_fw_ufw_is_active() {
    _af_fw_cmd_available ufw || return 1
    local status_out=""
    status_out="$(ufw status 2>/dev/null || true)"
    [[ "$status_out" == *"Status: active"* ]]
}

_af_fw_iptables_catchall_line() {
    local tool="$1"
    local rules=""
    rules="$("$tool" -S INPUT 2>/dev/null || true)"
    [[ -n "$rules" ]] || return 0
    awk '
        /^-A[ \t]+INPUT[ \t]+/ {
            idx++
            if ($0 ~ /^-A[ \t]+INPUT[ \t]+-j[ \t]+(DROP|REJECT)([ \t]+--reject-with[ \t]+[^ \t]+)?[ \t]*$/) {
                print idx
                exit 0
            }
        }
    ' <<< "$rules"
}

_af_fw_iptables_family_is_active() {
    local tool="$1"
    local tag="${2:-}"
    _af_fw_cmd_available "$tool" || return 1
    local rules=""
    rules="$("$tool" -S INPUT 2>/dev/null || true)"
    [[ -n "$rules" ]] || return 1
    if awk '
        /^-P[ \t]+INPUT[ \t]+(DROP|REJECT)([ \t]|$)/ { found=1; exit 0 }
        /^-A[ \t]+INPUT[ \t]+-j[ \t]+(DROP|REJECT)([ \t]+--reject-with[ \t]+[^ \t]+)?[ \t]*$/ { found=1; exit 0 }
        END { exit(found ? 0 : 1) }
    ' <<< "$rules"; then
        return 0
    fi
    if [[ -n "$tag" ]]; then
        AF_IPTABLES_RULES="$rules" python3 -I - "$tag" <<'PYEOF'
import os, shlex, sys
tag = sys.argv[1]
for line in os.environ.get("AF_IPTABLES_RULES", "").splitlines():
    if not line.startswith("-A INPUT "):
        continue
    try:
        tokens = shlex.split(line)
    except ValueError:
        continue
    for idx in range(len(tokens) - 1):
        if tokens[idx] == "--comment" and tokens[idx + 1] == tag:
            raise SystemExit(0)
raise SystemExit(1)
PYEOF
        return $?
    fi
    return 1
}

_af_fw_persist_iptables() {
    local sys_root="${AF_SYS_ROOT:-}"
    local rules_dir="${AF_IPTABLES_RULES_DIR:-${sys_root}/etc/iptables}"
    local v4_file="${rules_dir}/rules.v4"
    local v6_file="${rules_dir}/rules.v6"

    if [[ -L "$rules_dir" || -L "$v4_file" || ( -e "$v4_file" && ! -f "$v4_file" ) || -L "$v6_file" || ( -e "$v6_file" && ! -f "$v6_file" ) ]]; then
        _af_fw_log_error "Refusing unsafe symlinked iptables persistence path under ${rules_dir}."
        return 1
    fi

    if _af_fw_cmd_available netfilter-persistent; then
        if netfilter-persistent save >/dev/null 2>&1; then
            return 0
        fi
        _af_fw_log_warn "netfilter-persistent save failed; falling back to atomic rules.v4/rules.v6 write."
    fi

    if ! _af_fw_cmd_available iptables-save; then
        _af_fw_log_error "Neither netfilter-persistent nor iptables-save is available to persist iptables rules."
        return 1
    fi

    install -d -m 0755 "$rules_dir" || return 1
    local tmp_v4=""
    tmp_v4="$(umask 0027 && mktemp "${rules_dir}/.rules.v4.af.XXXXXX")" || return 1
    if ! iptables-save > "$tmp_v4" 2>/dev/null || [[ ! -s "$tmp_v4" ]] || ! chmod 0640 "$tmp_v4" || ! mv -fT -- "$tmp_v4" "$v4_file"; then
        rm -f -- "$tmp_v4"
        return 1
    fi

    if _af_fw_cmd_available ip6tables-save; then
        local tmp_v6=""
        tmp_v6="$(umask 0027 && mktemp "${rules_dir}/.rules.v6.af.XXXXXX")" || return 1
        if ip6tables-save > "$tmp_v6" 2>/dev/null && [[ -s "$tmp_v6" ]]; then
            if ! chmod 0640 "$tmp_v6" || ! mv -fT -- "$tmp_v6" "$v6_file"; then
                rm -f -- "$tmp_v6"
                return 1
            fi
        else
            rm -f -- "$tmp_v6"
        fi
    fi
    return 0
}

_af_fw_ufw_plan() {
    local mode="$1"
    local tag="$2"
    shift 2
    local status_numbered=""
    status_numbered="$(ufw status numbered 2>/dev/null || true)"
    AF_UFW_STATUS_NUMBERED="$status_numbered" python3 -I - "$mode" "$tag" "$@" <<'PYEOF'
import os, re, sys

mode = sys.argv[1]
tag = sys.argv[2]
specs = []
seen_specs = set()
for raw_spec in sys.argv[3:]:
    if raw_spec not in seen_specs:
        seen_specs.add(raw_spec)
        specs.append(raw_spec)
desired_set = set(specs)

rules = []
for raw_line in os.environ.get("AF_UFW_STATUS_NUMBERED", "").splitlines():
    m = re.match(r"^\[\s*(\d+)\]\s+(.*)$", raw_line.strip())
    if not m:
        continue
    num = int(m.group(1))
    rest = m.group(2)
    comment = ""
    if " #" in rest:
        rule_part, comment = rest.split(" #", 1)
        comment = comment.strip()
    else:
        rule_part = rest
    is_v6 = "(v6)" in rule_part
    tokens = rule_part.split()
    to_spec = tokens[0] if tokens else ""
    act_m = re.search(r"\b(ALLOW|DENY|REJECT|LIMIT)(?:\s+(IN|OUT|FWD))?\b", rule_part)
    action = act_m.group(1) if act_m else ""
    direction = (act_m.group(2) or "IN") if act_m else ""
    rules.append((num, to_spec, is_v6, action, direction, comment))

has_any_v6 = any(r[2] for r in rules)

if mode == "missing":
    for spec in specs:
        has_v4 = any(
            r[5] == tag and r[1] == spec and not r[2] and r[3] == "ALLOW" and r[4] == "IN"
            for r in rules
        )
        has_v6 = any(
            r[5] == tag and r[1] == spec and r[2] and r[3] == "ALLOW" and r[4] == "IN"
            for r in rules
        )
        if not has_v4 or (has_any_v6 and not has_v6):
            print(spec)
elif mode == "delete_stale":
    to_delete = [
        r[0] for r in rules
        if r[5] == tag and r[1] not in desired_set
    ]
    for num in sorted(to_delete, reverse=True):
        print(num)
elif mode == "delete_matching":
    to_delete = [
        r[0] for r in rules
        if r[5] == tag and r[1] in desired_set
    ]
    for num in sorted(to_delete, reverse=True):
        print(num)
elif mode == "delete_all":
    to_delete = [r[0] for r in rules if r[5] == tag]
    for num in sorted(to_delete, reverse=True):
        print(num)
else:
    raise SystemExit(f"Unsupported UFW plan mode: {mode}")
PYEOF
}

_af_fw_iptables_plan() {
    local tool="$1"
    local mode="$2"
    local tag="$3"
    shift 3
    local rules=""
    rules="$("$tool" -S INPUT 2>/dev/null || true)"
    AF_IPTABLES_RULES="$rules" python3 -I - "$mode" "$tag" "$@" <<'PYEOF'
import os, shlex, sys

mode = sys.argv[1]
tag = sys.argv[2]
specs = []
seen_specs = set()
for raw_spec in sys.argv[3:]:
    if raw_spec not in seen_specs:
        seen_specs.add(raw_spec)
        specs.append(raw_spec)
desired_set = set(specs)

parsed = []
rule_idx = 0
for line in os.environ.get("AF_IPTABLES_RULES", "").splitlines():
    if not line.startswith("-A INPUT "):
        continue
    rule_idx += 1
    try:
        tokens = shlex.split(line)
    except ValueError:
        continue
    proto = ""
    dport = ""
    comment = ""
    target = ""
    i = 2
    while i < len(tokens):
        tok = tokens[i]
        if tok in ("-p", "--protocol") and i + 1 < len(tokens):
            proto = tokens[i + 1]
            i += 2
        elif tok == "--dport" and i + 1 < len(tokens):
            dport = tokens[i + 1]
            i += 2
        elif tok == "--comment" and i + 1 < len(tokens):
            comment = tokens[i + 1]
            i += 2
        elif tok in ("-j", "--jump") and i + 1 < len(tokens):
            target = tokens[i + 1]
            i += 2
        else:
            i += 1
    spec = f"{dport}/{proto}" if dport and proto else ""
    parsed.append((rule_idx, spec, target, comment))

if mode == "missing":
    for spec in specs:
        exists = any(
            r[3] == tag and r[1] == spec and r[2] == "ACCEPT"
            for r in parsed
        )
        if not exists:
            print(spec)
elif mode == "delete_stale":
    to_delete = [
        r[0] for r in parsed
        if r[3] == tag and r[1] not in desired_set
    ]
    for idx in sorted(to_delete, reverse=True):
        print(idx)
elif mode == "delete_matching":
    to_delete = [
        r[0] for r in parsed
        if r[3] == tag and r[1] in desired_set
    ]
    for idx in sorted(to_delete, reverse=True):
        print(idx)
elif mode == "delete_all":
    to_delete = [r[0] for r in parsed if r[3] == tag]
    for idx in sorted(to_delete, reverse=True):
        print(idx)
else:
    raise SystemExit(f"Unsupported iptables plan mode: {mode}")
PYEOF
}

_af_fw_iptables_insert_rule() {
    local tool="$1"
    local spec="$2"
    local tag="$3"
    local port="${spec%%/*}"
    local proto="${spec##*/}"
    local catchall_line=""
    catchall_line="$(_af_fw_iptables_catchall_line "$tool")"
    if [[ -n "$catchall_line" ]]; then
        "$tool" -I INPUT "$catchall_line" -p "$proto" --dport "$port" -m comment --comment "$tag" -j ACCEPT
    else
        "$tool" -A INPUT -p "$proto" --dport "$port" -m comment --comment "$tag" -j ACCEPT
    fi
}

af_firewall_open_port() {
    local pkg="${1:-}"
    shift || true
    local tag=""
    tag="$(af_firewall_tag "$pkg")" || return 1
    if [[ $# -eq 0 ]]; then
        _af_fw_log_error "af_firewall_open_port requires at least one <port>/<proto> argument."
        return 1
    fi
    local spec=""
    for spec in "$@"; do
        if ! _af_fw_valid_port_proto "$spec"; then
            _af_fw_log_error "Invalid firewall port/proto specification: ${spec}"
            return 1
        fi
    done

    if _af_fw_ufw_is_active; then
        local missing=""
        missing="$(_af_fw_ufw_plan missing "$tag" "$@")" || return 1
        while IFS= read -r spec; do
            [[ -n "$spec" ]] || continue
            ufw allow "$spec" comment "$tag" >/dev/null || {
                _af_fw_log_error "Failed to allow ${spec} in UFW for ${pkg}."
                return 1
            }
            _af_fw_log_info "Opened UFW port ${spec} (${tag})."
        done <<< "$missing"
        return 0
    fi

    local any_family=false changed=false tool=""
    for tool in iptables ip6tables; do
        if ! _af_fw_iptables_family_is_active "$tool"; then
            continue
        fi
        any_family=true
        local missing=""
        missing="$(_af_fw_iptables_plan "$tool" missing "$tag" "$@")" || return 1
        while IFS= read -r spec; do
            [[ -n "$spec" ]] || continue
            _af_fw_iptables_insert_rule "$tool" "$spec" "$tag" >/dev/null || {
                _af_fw_log_error "Failed to allow ${spec} in ${tool} for ${pkg}."
                return 1
            }
            changed=true
            _af_fw_log_info "Opened ${tool} port ${spec} (${tag})."
        done <<< "$missing"
    done

    if [[ "$any_family" != true ]]; then
        _af_fw_log_info "No active firewall detected; skipping firewall port open for ${pkg} ($*)."
        return 0
    fi
    if [[ "$changed" == true ]]; then
        _af_fw_persist_iptables || return 1
    fi
    return 0
}

af_firewall_close_port() {
    local pkg="${1:-}"
    shift || true
    local tag=""
    tag="$(af_firewall_tag "$pkg")" || return 1
    if [[ $# -eq 0 ]]; then
        _af_fw_log_error "af_firewall_close_port requires at least one <port>/<proto> argument."
        return 1
    fi
    local spec=""
    for spec in "$@"; do
        if ! _af_fw_valid_port_proto "$spec"; then
            _af_fw_log_error "Invalid firewall port/proto specification: ${spec}"
            return 1
        fi
    done

    if _af_fw_ufw_is_active; then
        local nums="" num=""
        nums="$(_af_fw_ufw_plan delete_matching "$tag" "$@")" || return 1
        while IFS= read -r num; do
            [[ -n "$num" ]] || continue
            ufw --force delete "$num" >/dev/null || {
                _af_fw_log_error "Failed to delete UFW rule #${num} for ${pkg}."
                return 1
            }
        done <<< "$nums"
        if [[ -n "$nums" ]]; then
            _af_fw_log_info "Closed UFW port(s) $* (${tag})."
        fi
        return 0
    fi

    local any_family=false changed=false tool=""
    for tool in iptables ip6tables; do
        if ! _af_fw_iptables_family_is_active "$tool"; then
            continue
        fi
        any_family=true
        local nums="" num=""
        nums="$(_af_fw_iptables_plan "$tool" delete_matching "$tag" "$@")" || return 1
        while IFS= read -r num; do
            [[ -n "$num" ]] || continue
            "$tool" -D INPUT "$num" >/dev/null || {
                _af_fw_log_error "Failed to delete ${tool} INPUT rule #${num} for ${pkg}."
                return 1
            }
            changed=true
        done <<< "$nums"
    done

    if [[ "$any_family" != true ]]; then
        _af_fw_log_info "No active firewall detected; skipping firewall port close for ${pkg} ($*)."
        return 0
    fi
    if [[ "$changed" == true ]]; then
        _af_fw_log_info "Closed iptables port(s) $* (${tag})."
        _af_fw_persist_iptables || return 1
    fi
    return 0
}

af_firewall_sync_package_ports() {
    local pkg="${1:-}"
    shift || true
    local tag=""
    tag="$(af_firewall_tag "$pkg")" || return 1
    local spec=""
    for spec in "$@"; do
        if ! _af_fw_valid_port_proto "$spec"; then
            _af_fw_log_error "Invalid firewall port/proto specification: ${spec}"
            return 1
        fi
    done

    if [[ $# -eq 0 ]]; then
        af_firewall_close_package "$pkg"
        return $?
    fi

    if _af_fw_ufw_is_active; then
        local missing=""
        missing="$(_af_fw_ufw_plan missing "$tag" "$@")" || return 1
        while IFS= read -r spec; do
            [[ -n "$spec" ]] || continue
            ufw allow "$spec" comment "$tag" >/dev/null || {
                _af_fw_log_error "Failed to allow ${spec} in UFW for ${pkg}."
                return 1
            }
            _af_fw_log_info "Opened UFW port ${spec} (${tag})."
        done <<< "$missing"

        local stale_nums="" num=""
        stale_nums="$(_af_fw_ufw_plan delete_stale "$tag" "$@")" || return 1
        while IFS= read -r num; do
            [[ -n "$num" ]] || continue
            ufw --force delete "$num" >/dev/null || {
                _af_fw_log_error "Failed to remove stale UFW rule #${num} for ${pkg}."
                return 1
            }
        done <<< "$stale_nums"
        if [[ -n "$stale_nums" ]]; then
            _af_fw_log_info "Removed stale UFW rule(s) for ${pkg} (${tag})."
        fi
        return 0
    fi

    local any_family=false changed=false tool=""
    for tool in iptables ip6tables; do
        if ! _af_fw_iptables_family_is_active "$tool"; then
            continue
        fi
        any_family=true
        local missing=""
        missing="$(_af_fw_iptables_plan "$tool" missing "$tag" "$@")" || return 1
        while IFS= read -r spec; do
            [[ -n "$spec" ]] || continue
            _af_fw_iptables_insert_rule "$tool" "$spec" "$tag" >/dev/null || {
                _af_fw_log_error "Failed to allow ${spec} in ${tool} for ${pkg}."
                return 1
            }
            changed=true
            _af_fw_log_info "Opened ${tool} port ${spec} (${tag})."
        done <<< "$missing"

        local stale_nums="" num=""
        stale_nums="$(_af_fw_iptables_plan "$tool" delete_stale "$tag" "$@")" || return 1
        while IFS= read -r num; do
            [[ -n "$num" ]] || continue
            "$tool" -D INPUT "$num" >/dev/null || {
                _af_fw_log_error "Failed to remove stale ${tool} INPUT rule #${num} for ${pkg}."
                return 1
            }
            changed=true
        done <<< "$stale_nums"
        if [[ -n "$stale_nums" ]]; then
            _af_fw_log_info "Removed stale ${tool} rule(s) for ${pkg} (${tag})."
        fi
    done

    if [[ "$any_family" != true ]]; then
        _af_fw_log_info "No active firewall detected; skipping firewall port sync for ${pkg} ($*)."
        return 0
    fi
    if [[ "$changed" == true ]]; then
        _af_fw_persist_iptables || return 1
    fi
    return 0
}

af_firewall_close_package() {
    local pkg="${1:-}"
    local tag=""
    tag="$(af_firewall_tag "$pkg")" || return 1

    if _af_fw_ufw_is_active; then
        local nums="" num=""
        nums="$(_af_fw_ufw_plan delete_all "$tag")" || return 1
        while IFS= read -r num; do
            [[ -n "$num" ]] || continue
            ufw --force delete "$num" >/dev/null || {
                _af_fw_log_error "Failed to delete UFW rule #${num} for ${pkg}."
                return 1
            }
        done <<< "$nums"
        if [[ -n "$nums" ]]; then
            _af_fw_log_info "Removed UFW firewall rule(s) for ${pkg} (${tag})."
        fi
        return 0
    fi

    local any_family=false changed=false tool=""
    for tool in iptables ip6tables; do
        if ! _af_fw_iptables_family_is_active "$tool"; then
            continue
        fi
        any_family=true
        local nums="" num=""
        nums="$(_af_fw_iptables_plan "$tool" delete_all "$tag")" || return 1
        while IFS= read -r num; do
            [[ -n "$num" ]] || continue
            "$tool" -D INPUT "$num" >/dev/null || {
                _af_fw_log_error "Failed to delete ${tool} INPUT rule #${num} for ${pkg}."
                return 1
            }
            changed=true
        done <<< "$nums"
    done

    if [[ "$any_family" != true ]]; then
        _af_fw_log_info "No active firewall detected; skipping firewall cleanup for ${pkg}."
        return 0
    fi
    if [[ "$changed" == true ]]; then
        _af_fw_log_info "Removed iptables firewall rule(s) for ${pkg} (${tag})."
        _af_fw_persist_iptables || return 1
    fi
    return 0
}
