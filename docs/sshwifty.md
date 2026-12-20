# Sshwifty (Web SSH & Telnet Client)

AetherFlow installs [Sshwifty](https://github.com/nirui/sshwifty) as a hardened native systemd service (`af-sshwifty.service`) bound exclusively to `127.0.0.1:8530` (or the allocated `AF_APP_PORT`) behind the AetherFlow Apache subdomain gateway (`sshwifty.<domain>`).

## Security Posture

Because Sshwifty allows a web browser to initiate outbound SSH and Telnet connections from your server, AetherFlow ships it locked down by default and enforces the policy on **every service start**:

1. **Loopback-only HTTP listener**: `Servers` must contain exactly one entry bound to `127.0.0.1:<port>` matching the allocated `AF_APP_PORT` with local TLS disabled (`TLSCertificateFile` and `TLSCertificateKeyFile` empty; TLS and gateway HTTP basic auth are terminated by AetherFlow's Apache subdomain gateway).
2. **Mandatory `SharedKey` with minimum-strength rules**: On fresh install, a 256-bit random `SharedKey` is generated (or set from `AF_CONFIG_PASS` if provided) and written to `/etc/sshwifty/sshwifty.conf.json` (`0640`, `root:sshwifty`) and a root-only receipt at `/etc/sshwifty/shared_key.txt` (`0600`, `root:root`). Key strength rules enforced at install, update, and service start:
   - Minimum **16 characters** and at least **8 distinct characters**. These are minimum rules, not a strength guarantee: sequences such as `abcdefghabcdefgh` and blank-looking characters such as U+3164 or U+2800 still pass. Keep the generated 256-bit key unless you have a reason to change it.
   - Must **not** contain whitespace, control, or invisible Unicode format characters (Unicode categories `Cc`, `Cf`, `Cs`, `Zl`, `Zp`, `Zs` are rejected).
   - Must **not** be the published upstream placeholder (`WEB_ACCESS_PASSWORD`, case-insensitive).
   - `/etc/sshwifty/sshwifty.conf.json` must be root-owned, not world-readable or world-accessible (`mode & 0o007 == 0`), not group- or world-writable (`mode & 0o022 == 0`), and when group-readable must belong to `root` or `sshwifty` (`0640 root:sshwifty`).
3. **Default-deny dial targets (`OnlyAllowPresetRemotes: true`, `Presets: []`) with explicit persisted overrides**: Out of the box, Sshwifty refuses **all** outbound SSH/Telnet connections. Enabling either non-empty `Presets` or arbitrary dialing (`OnlyAllowPresetRemotes: false`) requires an explicit persisted acknowledgement in the root-owned `/etc/sshwifty/policy.env` file (`0640`, `root:sshwifty`, not group/world-writable).
4. **Canonical JSON keys & validated runtime snapshot (`ExecStartPre=+`)**: Because upstream Sshwifty decodes JSON case-insensitively with Go's `encoding/json` (last duplicate wins, including Unicode simple-fold variants such as `ſ` U+017F and Kelvin `K` U+212A) and reloads `SSHWIFTY_CONFIG` in-process on `SIGHUP`, AetherFlow installs a single-source-of-truth validator at `/opt/sshwifty/af-sshwifty-validate` (`0755`, `root:root`) invoked as `root` via `ExecStartPre=+/usr/bin/python3 -I -B /opt/sshwifty/af-sshwifty-validate --mode runtime --config /etc/sshwifty/sshwifty.conf.json --policy-env /etc/sshwifty/policy.env --expected-port <AF_APP_PORT> --snapshot-out /run/af-sshwifty/sshwifty.conf.json --service-user sshwifty --service-group sshwifty`:
   - On every start, the validator checks permissions, canonical/unique JSON keys, lower-case `HostName`, loopback listener + `--expected-port`, `SharedKey` strength, and `policy.env` acknowledgements, verifies `SSHWIFTY_CONFIG` points exclusively to `/run/af-sshwifty/sshwifty.conf.json` (rejecting drop-in overrides and `SSHWIFTY_ENV_RENAMED:` indirection), and atomically writes the exact validated bytes read from the same file descriptor to `/run/af-sshwifty/sshwifty.conf.json` (`0640 root:sshwifty` inside root-owned `0750 root:sshwifty` `/run/af-sshwifty`, never writable by the `sshwifty` service user).
   - `af-sshwifty.service` sets `Environment=SSHWIFTY_CONFIG=/run/af-sshwifty/sshwifty.conf.json`, so the Sshwifty binary only ever loads validated bytes. Sending `SIGHUP` reloads only that last validated snapshot and cannot pick up unvalidated edits to `/etc/sshwifty/sshwifty.conf.json`.
   - The unit sets `Restart=on-failure`, `RestartSec=5`, `StartLimitIntervalSec=120`, and `StartLimitBurst=5`. A validation failure in `ExecStartPre` is retried up to 5 times (about 25 seconds; `RestartPreventExitStatus=3` only applies to the main process, not to `ExecStartPre`) and then the unit stays `failed` instead of looping indefinitely. After that, `systemctl restart af-sshwifty` (and the panel restart) is refused for up to 120 seconds; fix the config, then run `systemctl reset-failed af-sshwifty` and restart. The installer clears the start limit itself before a rollback restart. Drop-ins that set `SSHWIFTY_CONFIG`, `EnvironmentFile=`, `UnsetEnvironment=` or `PassEnvironment=` for `af-sshwifty` are refused before an update stops the running service.
   - During an update or reinstall, if `/etc/sshwifty/sshwifty.conf.json` or `/etc/sshwifty/policy.env` fails pre-install validation, the installer refuses the update cleanly **without touching or stopping** an already-running `af-sshwifty.service` (the running instance continues serving from its last validated `/run/af-sshwifty/sshwifty.conf.json` snapshot until you fix the on-disk config and restart/retry).
5. **Systemd sandboxing**: `ExecStart` runs as dedicated system user `sshwifty` with `KillSignal=SIGINT` (for graceful shutdown), `ProtectSystem=strict`, `ProtectHome=true`, `ReadWritePaths=/var/lib/sshwifty`, `NoNewPrivileges=yes`, zero capabilities, `MemoryDenyWriteExecute=yes`, and base `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX` (note: AetherFlow's `go` runner sandbox drop-in merges `AF_NETLINK` into `RestrictAddressFamilies` at runtime for Go's network-interface probing).

## Retrieving the Access Key

As `root`, read the access key receipt:

```bash
cat /etc/sshwifty/shared_key.txt
```

`/etc/sshwifty/sshwifty.conf.json` is the authoritative operator configuration file; `/run/af-sshwifty/sshwifty.conf.json` is the root-owned validated runtime snapshot refreshed on every `systemctl restart af-sshwifty`; `/etc/sshwifty/shared_key.txt` is a receipt regenerated automatically on every install, update, and reinstall from the effective `SharedKey` and effective dialing policy. If you manually edit `SharedKey` or dialing settings directly in `/etc/sshwifty/sshwifty.conf.json`, `shared_key.txt` becomes stale until you rerun an update/reinstall (or update the receipt yourself).

## Adding Allowed SSH/Telnet Presets Safely

Because presets open outbound dial targets, adding any entry to `"Presets"` requires two root-owned changes:

1. Acknowledge presets in `/etc/sshwifty/policy.env` (keep `0640 root:sshwifty`, owned by `root`, not group/world-writable):

```ini
AF_SSHWIFTY_ALLOW_PRESETS=1
AF_SSHWIFTY_ALLOW_ANY_REMOTE=0
```

2. Edit `/etc/sshwifty/sshwifty.conf.json` as `root` (keep `0640 root:sshwifty`, never `0644` world-readable) and add entries to `"Presets"` while keeping `"OnlyAllowPresetRemotes": true`:

```json
{
  "Presets": [
    {
      "Title": "Local Host (SSH)",
      "Type": "SSH",
      "Host": "127.0.0.1:22",
      "Meta": {
        "Encoding": "utf-8",
        "Authentication": "Private Key,Keyboard Interactive"
      }
    }
  ],
  "OnlyAllowPresetRemotes": true
}
```

- **Exact `host:port` required**: Each preset's `"Host"` **must** be the exact `host:port` string that clients dial (for example `127.0.0.1:22`, `10.0.0.5:2222`, or `[::1]:22` for IPv6). Sshwifty's `OnlyAllowPresetRemotes` allowlist compares `Host` verbatim against `net.JoinHostPort(host, port)` and the web UI always appends the default port (`22` for SSH, `23` for Telnet), so bare hostnames without a port (such as `"localhost"`) will be denied.
- **Warning — plain-text preset metadata**: Sshwifty sends `Presets` metadata (including any `Password` or `Private Key` fields you put inside `Meta`) to authenticated web clients in plain text. **Do not store passwords or private keys in `Presets`** — prompt users for credentials in the browser instead, and consider pinning host keys in `PinnedSSHFingerprints`.

Dry-run validate your configuration as the `sshwifty` service user (replace `8530` with your configured `AF_APP_PORT` if customized) so directory traversal, permissions, and port pinning are verified, then apply changes by **restarting** the service (never send `SIGHUP`, which only reloads the previous `/run/af-sshwifty/sshwifty.conf.json` snapshot):

```bash
runuser -u sshwifty -- /usr/bin/python3 -I -B /opt/sshwifty/af-sshwifty-validate \
  --mode runtime \
  --config /etc/sshwifty/sshwifty.conf.json \
  --policy-env /etc/sshwifty/policy.env \
  --expected-port 8530
systemctl restart af-sshwifty
```

### Configuring `HostName`

By default AetherFlow sets `"HostName": ""`, which is recommended behind the AetherFlow Apache subdomain gateway (Apache already enforces the vhost `ServerName` and forwards `Host`). If you explicitly set `"HostName"` in `/etc/sshwifty/sshwifty.conf.json`:

- It **must be lower-case** (for example `"sshwifty.example.com"`, or `"sshwifty.example.com:8443"` only if served on a non-default port). Upstream Sshwifty compares `HostName` case-sensitively against the browser's lower-case `Host` header, so upper-case characters are rejected by AetherFlow's validator with the lower-case suggestion.
- Do **not** include default ports `:443` or `:80`. Browsers omit default HTTP/HTTPS ports from the `Host` header, and AetherFlow's Apache gateway forwards `Host` verbatim (`ProxyPreserveHost On`), so setting `"sshwifty.example.com:443"` causes Sshwifty to reject every browser request with HTTP 403.

During updates and reinstalls, AetherFlow validates `HostName` and sends the local readiness probe with `Host: <HostName>`.

### Allowing Arbitrary Dial Targets (Not Recommended)

If you intentionally want authenticated users to dial arbitrary SSH/Telnet hosts:

1. Persist `AF_SSHWIFTY_ALLOW_ANY_REMOTE=1` in root-owned `/etc/sshwifty/policy.env` (`0640 root:sshwifty`).
2. Set `"OnlyAllowPresetRemotes": false` in `/etc/sshwifty/sshwifty.conf.json`.
3. Restart `af-sshwifty` (`systemctl restart af-sshwifty`).

Future updates preserve both your `policy.env` acknowledgement and your `OnlyAllowPresetRemotes: false` setting while logging a warning and noting arbitrary dialing in `shared_key.txt` and progress output. If `AF_SSHWIFTY_ALLOW_ANY_REMOTE=1` is absent, both `ExecStartPre=+` and the installer fail closed.

## Updates, Reinstalls, and Removal

- **What AetherFlow manages / normalizes on updates and reinstalls**:
  - `Servers` is normalized to a single loopback listener (`Servers[0]` with `ListenInterface: "127.0.0.1"`, `ListenPort: <AF_APP_PORT>`, `TLSCertificateFile: ""`, and `TLSCertificateKeyFile: ""`). Any extra `Servers[]` entries are trimmed with a warning.
  - `SharedKey` is verified against the strength rules (≥16 chars, ≥8 distinct chars, no whitespace/control/format characters, not `WEB_ACCESS_PASSWORD`; rotated only when `AF_KEEP_EXISTING_SECRETS=0` with a valid `AF_CONFIG_PASS`/`AF_PASS`), and `/etc/sshwifty/shared_key.txt` is regenerated from the effective `SharedKey` and dialing policy.
  - `/opt/sshwifty/sshwifty`, `/opt/sshwifty/af-sshwifty-validate`, `/opt/sshwifty/.af-version`, `/run/af-sshwifty/sshwifty.conf.json`, and `/etc/systemd/system/af-sshwifty.service` are updated atomically with rollback on readiness failure.
  - If an existing `/etc/sshwifty/sshwifty.conf.json` or `/etc/sshwifty/policy.env` fails pre-install validation, the update fails closed without modifying host state or stopping an already-running `af-sshwifty.service`.
- **What AetherFlow preserves on updates and reinstalls**:
  - Your existing `SharedKey` (by default), `/etc/sshwifty/policy.env`, `Presets`, `OnlyAllowPresetRemotes`, `HostName`, `DialTimeout`, `Socks5`/`Socks5User`/`Socks5Password`, `Hooks`, `HookTimeout`, `PinnedSSHFingerprints`, and `Servers[0]` timeouts, delays, `AllowedOrigins`, and `ServerMessage` (plus any unknown non-variant keys).
- **Uninstall (`DELETE_DATA=false`)**: Stops and removes `af-sshwifty.service`, `/opt/sshwifty` (including `af-sshwifty-validate`), and `/run/af-sshwifty` while retaining `/etc/sshwifty`, `/var/lib/sshwifty`, and the `sshwifty` user.
- **Purge (`DELETE_DATA=true`)**: Removes the service, `/opt/sshwifty`, `/run/af-sshwifty`, `/etc/sshwifty`, `/var/lib/sshwifty`, archive backups, and the `sshwifty` system user.
