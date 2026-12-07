# AetherFlow shared helpers: VPN-aware DNS. Port-53 conflict checks per address, local
# resolver probing, WireGuard/Tailscale/LAN address discovery, and AdGuard Home VPN binding.
# Sourced by packages/common.sh; do not execute directly.

af_cmd_usable_in_env() {
    local cmd="$1" resolved=""
    resolved="$(command -v "$cmd" 2>/dev/null || true)"
    [[ -n "$resolved" ]] || return 1
    if [[ -n "${TEST_ROOT:-}" && "$resolved" != "${TEST_ROOT}"* ]] || [[ -n "${AF_FIXTURE_ROOT:-}" && "$resolved" != "${AF_FIXTURE_ROOT}"* ]]; then
        return 1
    fi
    return 0
}

af_check_dns_port_53_hosts() {
    local package_name="$1" competing_package="$2" self_proc_regex="$3"
    local dns_port="${4:-${AF_DNS_PORT:-53}}"
    local mode="${5:-verbose}"
    shift 5 || true
    if [[ ! "$dns_port" =~ ^[0-9]{1,5}$ ]] || (( 10#$dns_port < 1 || 10#$dns_port > 65535 )); then
        print_error "DNS port must be between 1 and 65535 (got: ${dns_port})."
        return 1
    fi
    if [[ "$dns_port" != "53" ]]; then
        return 0
    fi
    local competing_lock=""
    if declare -F lock_path >/dev/null 2>&1; then
        competing_lock="$(lock_path "$competing_package")"
    else
        competing_lock="${LOCK_DIR:-/install}/.${competing_package}.lock"
    fi
    if [[ -e "$competing_lock" ]]; then
        if [[ "$mode" != "quiet" ]]; then
            print_error "Cannot install ${package_name} on DNS port 53 while ${competing_package} is installed (${competing_lock} exists). Remove ${competing_package} first or set AF_DNS_PORT to a non-53 port."
        fi
        return 1
    fi
    if ! af_cmd_usable_in_env ss; then
        return 0
    fi
    local listeners="" conflict=""
    listeners="$(ss -H -lntup 'sport = :53' 2>/dev/null || true)"
    if [[ -z "$listeners" ]]; then
        return 0
    fi
    conflict="$(AF_SS_LISTENERS="$listeners" python3 -I - "$self_proc_regex" "$@" <<'PYEOF'
import os, re, sys

self_re = re.compile(r'users:\(\("(' + sys.argv[1] + r'|systemd-resolved|systemd-resolve)"')
targets = set(sys.argv[2:])
wildcard_target = (not targets) or bool(targets & {'0.0.0.0', '*', '::'})

for raw_line in os.environ.get('AF_SS_LISTENERS', '').splitlines():
    line = raw_line.strip()
    if not line:
        continue
    if self_re.search(line):
        continue
    parts = line.split()
    if len(parts) < 5:
        continue
    local_ep = parts[4]
    host_part, sep, port_part = local_ep.rpartition(':')
    if not sep or port_part != '53':
        continue
    host = host_part.strip('[]').split('%', 1)[0]
    if host in ('127.0.0.53', '127.0.0.54'):
        continue
    if wildcard_target or host in ('0.0.0.0', '*', '::') or host in targets:
        print(line)
        raise SystemExit(1)
raise SystemExit(0)
PYEOF
)" && return 0
    if [[ "$mode" != "quiet" ]]; then
        print_error "DNS port 53 is already in use by another process; cannot safely configure ${package_name}: ${conflict%%$'\n'*}"
    fi
    return 1
}

af_probe_local_dns_resolver() {
    local target_host="${1:-127.0.0.1}"
    local target_port="${2:-${AF_LOCAL_RESOLVER_PROBE_PORT:-53}}"
    local timeout_sec="${3:-2.0}"
    if [[ -n "${AF_LOCAL_RESOLVER_PROBE_RESULT:-}" ]]; then
        [[ "$AF_LOCAL_RESOLVER_PROBE_RESULT" == "1" || "$AF_LOCAL_RESOLVER_PROBE_RESULT" == "true" ]]
        return $?
    fi
    if [[ ( -n "${TEST_ROOT:-}" || -n "${AF_FIXTURE_ROOT:-}" ) && -z "${AF_LOCAL_RESOLVER_PROBE_PORT:-}" ]]; then
        return 1
    fi
    python3 -I - "$target_host" "$target_port" "$timeout_sec" <<'PYEOF'
import os, socket, struct, sys

host = sys.argv[1]
port = int(sys.argv[2])
timeout_sec = max(0.1, float(sys.argv[3]))
question = b"\x09localhost\x00" + struct.pack(">HH", 1, 1)
txid = struct.unpack(">H", os.urandom(2))[0]
header = struct.pack(">HHHHHH", txid, 0x0100, 1, 0, 0, 0)
packet = header + question

sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.settimeout(timeout_sec)
try:
    sock.connect((host, port))
    sock.send(packet)
    resp = sock.recv(512)
    if len(resp) >= 12:
        resp_id, flags, questions, _answers, _, _ = struct.unpack(">HHHHHH", resp[:12])
        rcode = flags & 0x000F
        if (resp_id == txid and (flags & 0x8000) and rcode in (0, 3)
                and questions == 1 and resp[12:12 + len(question)] == question):
            raise SystemExit(0)
except OSError:
    pass
finally:
    sock.close()
raise SystemExit(1)
PYEOF
}

af_wireguard_server_ipv4() {
    local wg0_conf="${1:-/etc/wireguard/wg0.conf}"
    if [[ ! -f "$wg0_conf" || -L "$wg0_conf" ]]; then
        return 0
    fi
    safe_config_python "$wg0_conf" <<'PYEOF' 2>/dev/null || true
import ipaddress, re, sys

allowed_nets = (
    ipaddress.IPv4Network("10.0.0.0/8"),
    ipaddress.IPv4Network("172.16.0.0/12"),
    ipaddress.IPv4Network("192.168.0.0/16"),
    ipaddress.IPv4Network("100.64.0.0/10"),
)
with ManagedConfig(sys.argv[1], create_parents=False) as config:
    text = config.read_text(max_bytes=262144)

in_interface = False
for raw_line in text.splitlines():
    line = raw_line.split("#", 1)[0].strip()
    if not line:
        continue
    if line.startswith("[") and line.endswith("]"):
        in_interface = line[1:-1].strip().lower() == "interface"
        continue
    if not in_interface:
        continue
    m = re.match(r"(?i)^address\s*=\s*(.+)$", line)
    if not m:
        continue
    for item in m.group(1).split(","):
        candidate = item.strip().split("/", 1)[0].strip()
        try:
            addr = ipaddress.IPv4Address(candidate)
        except ValueError:
            continue
        if any(addr in net for net in allowed_nets):
            print(str(addr))
            raise SystemExit(0)
PYEOF
}

af_tailscale_ipv4() {
    local raw=""
    if af_cmd_usable_in_env tailscale; then
        raw="$(tailscale ip -4 2>/dev/null || true)"
    fi
    if [[ -z "$raw" ]] && af_cmd_usable_in_env ip; then
        raw="$(ip -4 -o addr show dev tailscale0 2>/dev/null | awk '{for(i=1;i<=NF;i++) if($i=="inet") {sub(/\/.*/, "", $(i+1)); print $(i+1); exit}}' || true)"
    fi
    [[ -n "$raw" ]] || return 0
    AF_TS_RAW="$raw" python3 -I - <<'PYEOF' 2>/dev/null || true
import ipaddress, os

cgnat = ipaddress.IPv4Network("100.64.0.0/10")
for line in os.environ.get("AF_TS_RAW", "").splitlines():
    candidate = line.strip().split("/", 1)[0]
    try:
        addr = ipaddress.IPv4Address(candidate)
    except ValueError:
        continue
    if addr in cgnat:
        print(str(addr))
        raise SystemExit(0)
PYEOF
}

af_rfc1918_lan_ipv4s() {
    if ! af_cmd_usable_in_env ip; then
        return 0
    fi
    local addr_output=""
    addr_output="$(ip -4 -o addr show scope global 2>/dev/null || true)"
    [[ -n "$addr_output" ]] || return 0
    AF_IP_ADDR_OUTPUT="$addr_output" python3 -I - <<'PYEOF' 2>/dev/null || true
import ipaddress, os

rfc1918 = (
    ipaddress.IPv4Network("10.0.0.0/8"),
    ipaddress.IPv4Network("172.16.0.0/12"),
    ipaddress.IPv4Network("192.168.0.0/16"),
)
skip_prefixes = (
    "lo", "wg", "afpeer", "tailscale", "utun", "tun", "tap",
    "docker", "br-", "veth", "virbr", "cni", "flannel", "podman",
    "kube", "calico", "cilium", "zt", "nebula",
)
seen = set()
for line in os.environ.get("AF_IP_ADDR_OUTPUT", "").splitlines():
    parts = line.split()
    if len(parts) < 4:
        continue
    iface = parts[1].rstrip(":").split("@", 1)[0]
    if iface == "lo" or any(iface.startswith(prefix) for prefix in skip_prefixes):
        continue
    try:
        inet_idx = parts.index("inet")
    except ValueError:
        continue
    if inet_idx + 1 >= len(parts):
        continue
    candidate = parts[inet_idx + 1].split("/", 1)[0]
    try:
        addr = ipaddress.IPv4Address(candidate)
    except ValueError:
        continue
    if any(addr in net for net in rfc1918):
        text = str(addr)
        if text not in seen:
            seen.add(text)
            print(text)
PYEOF
}

af_adguard_dns_ready_for_vpn() {
    local config_path="${1:-/opt/AdGuardHome/AdGuardHome.yaml}"
    local require_lock="${2:-true}"
    if [[ "$require_lock" == "true" ]]; then
        local lock_file=""
        if declare -F lock_path >/dev/null 2>&1; then
            lock_file="$(lock_path adguardhome)"
        else
            lock_file="${LOCK_DIR:-/install}/.adguardhome.lock"
        fi
        [[ -f "$lock_file" && ! -L "$lock_file" ]] || return 1
    fi
    [[ -f "$config_path" && ! -L "$config_path" ]] || return 1
    safe_config_python "$config_path" <<'PYEOF' >/dev/null 2>&1
import yaml

with ManagedConfig(sys.argv[1], create_parents=False) as config:
    data = yaml.safe_load(config.read_text(max_bytes=4 * 1024 * 1024)) or {}
dns = data.get("dns") or {}
port = dns.get("port", 53)
plain_dns = type(port) is int and port == 53 and dns.get("serve_plain_dns", True) is not False
raise SystemExit(0 if plain_dns else 1)
PYEOF
}

af_sync_wireguard_client_dns() {
    local mode="$1"
    local client_conf="${2:-/etc/wireguard/client.conf}"
    local wg0_conf="${3:-/etc/wireguard/wg0.conf}"
    [[ -f "$client_conf" && ! -L "$client_conf" ]] || return 0
    local wg_ip=""
    wg_ip="$(af_wireguard_server_ipv4 "$wg0_conf")"
    if [[ -z "$wg_ip" ]]; then
        wg_ip="10.66.66.1"
    fi
    validate_config_paths "$client_conf"
    local result=""
    result="$(safe_config_python "$client_conf" "$mode" "$wg_ip" <<'PYEOF'
import re, sys

path, mode, wg_ip = sys.argv[1:4]
public_dns = "1.1.1.1, 9.9.9.9"

with ManagedConfig(path, create_parents=False) as config:
    original = config.read_text(max_bytes=262144)
    lines = original.splitlines(keepends=True)
    in_interface = False
    iface_seen = False
    dns_index = None
    last_iface_line = None

    for idx, raw_line in enumerate(lines):
        stripped = raw_line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            if in_interface:
                break
            in_interface = stripped[1:-1].strip().lower() == "interface"
            if in_interface:
                iface_seen = True
                last_iface_line = idx
            continue
        if in_interface:
            if stripped and not stripped.startswith("#"):
                last_iface_line = idx
                if re.match(r"(?i)^dns\s*=", stripped):
                    dns_index = idx

    if not iface_seen:
        print("unchanged")
        raise SystemExit(0)

    def split_line(raw):
        eol = "\r\n" if raw.endswith("\r\n") else ("\n" if raw.endswith("\n") else "")
        body = raw[:-len(eol)] if eol else raw
        m = re.match(r'^([ \t]*[Dd][Nn][Ss][ \t]*=[ \t]*)([^#\r\n]*?)([ \t]*(?:#.*)?)$', body)
        return m, eol

    if mode == "adguard":
        if dns_index is not None:
            m, eol = split_line(lines[dns_index])
            if m and m.group(2).strip() == wg_ip:
                print("unchanged")
                raise SystemExit(0)
            if m:
                lines[dns_index] = m.group(1) + wg_ip + m.group(3) + (eol or "\n")
            else:
                lines[dns_index] = f"DNS = {wg_ip}\n"
        else:
            insert_at = (last_iface_line + 1) if last_iface_line is not None else len(lines)
            if insert_at > 0 and not lines[insert_at - 1].endswith("\n"):
                lines[insert_at - 1] += "\n"
            lines.insert(insert_at, f"DNS = {wg_ip}\n")
        config.write_text("".join(lines), 0o600)
        print("updated")
    elif mode == "public":
        if dns_index is None:
            print("unchanged")
            raise SystemExit(0)
        m, eol = split_line(lines[dns_index])
        current = m.group(2).strip() if m else ""
        if current not in (wg_ip, "10.66.66.1"):
            print("unchanged")
            raise SystemExit(0)
        lines[dns_index] = m.group(1) + public_dns + m.group(3) + (eol or "\n")
        config.write_text("".join(lines), 0o600)
        print("restored")
    else:
        raise ValueError(f"Unsupported WireGuard DNS sync mode: {mode}")
PYEOF
)"
    if [[ "$result" == "updated" ]]; then
        log_info "Updated ${client_conf} DNS to ${wg_ip} (AdGuard Home). Devices that already imported the old WireGuard profile must re-import ${client_conf} or edit their DNS line to ${wg_ip}."
    elif [[ "$result" == "restored" ]]; then
        log_info "Restored ${client_conf} DNS to 1.1.1.1, 9.9.9.9 after AdGuard Home removal. Devices using the AdGuard WireGuard profile must re-import ${client_conf} or edit their DNS line to 1.1.1.1, 9.9.9.9."
    fi
}

af_adguard_ensure_bind_host() {
    local target_ip="$1"
    local config_path="${2:-/opt/AdGuardHome/AdGuardHome.yaml}"
    [[ -n "$target_ip" ]] || return 0
    af_adguard_dns_ready_for_vpn "$config_path" true || return 0
    local changed=""
    changed="$(safe_config_python "$config_path" "$target_ip" <<'PYEOF'
import ipaddress, sys, yaml

path, target_ip = sys.argv[1:3]
allowed_nets = (
    ipaddress.IPv4Network("10.0.0.0/8"),
    ipaddress.IPv4Network("172.16.0.0/12"),
    ipaddress.IPv4Network("192.168.0.0/16"),
    ipaddress.IPv4Network("100.64.0.0/10"),
)
addr = ipaddress.IPv4Address(target_ip)
if str(addr) != "127.0.0.2" and not any(addr in net for net in allowed_nets):
    raise ValueError(f"Refusing to add non-private IP to AdGuard bind_hosts: {target_ip}")

with ManagedConfig(path, create_parents=False) as config:
    data = yaml.safe_load(config.read_text(max_bytes=4 * 1024 * 1024)) or {}
    dns = data.get("dns")
    if not isinstance(dns, dict):
        print("unchanged")
        raise SystemExit(0)
    hosts = dns.get("bind_hosts")
    if not isinstance(hosts, list) or any(h in ("0.0.0.0", "::") for h in hosts) or target_ip in hosts:
        print("unchanged")
        raise SystemExit(0)
    hosts.append(target_ip)
    dns["bind_hosts"] = hosts
    config.write_text(yaml.safe_dump(data, sort_keys=False), 0o600)
    print("updated")
PYEOF
)"
    if [[ "$changed" == "updated" ]]; then
        log_info "Added ${target_ip} to AdGuard Home dns.bind_hosts in ${config_path}."
        af_logged systemctl try-restart adguardhome || true
    fi
}

af_adguard_log_tailscale_dns_note() {
    local ts_ip="$1"
    [[ -n "$ts_ip" ]] || return 0
    log_info "Tailscale DNS setup: Admin console → DNS → Add nameserver → Custom → ${ts_ip}, enable Override local DNS."
    log_info "Tailscale DNS caveat: with Override local DNS enabled, this host itself (as a tailnet node using MagicDNS) will also resolve through AdGuard Home. That is safe when AdGuard Home upstreams straight to 127.0.0.1:53 with no loop, but host lookups will depend on AdGuard Home; to keep the host independent of tailnet DNS overrides, you can run 'tailscale set --accept-dns=false' on the server."
}
