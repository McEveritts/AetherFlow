# Security Policy

This document outlines the security policy, supported release channels, architecture boundaries, and vulnerability disclosure process for **AetherFlow** ([`McEveritts/AetherFlow`](https://github.com/McEveritts/AetherFlow)).

---

## Supported Versions & Release Channels

AetherFlow release tracks are managed by the built-in Rust Release Engine (`af-release`, launched via dynamic transient systemd units `aetherflow-self-update-<command>-<channel>-<8hex>.service`) and [`deploy/release-manager.sh`](./deploy/release-manager.sh):

| Version / Track | Branch / Source | Supported | Notes |
| :--- | :--- | :---: | :--- |
| **`4.1.x` (`stable`)** | `master` / GitHub Releases | ✅ | Production Rust control plane track (`v4.1.0`) with SHA-256 + Sigstore/SLSA v1 verified artifacts, WAL-safe snapshots, atomic helper sync, and automatic rollback |
| **`4.1.x` (`nightly`)** | `nightly` / Pre-Releases | ✅ | Rolling pre-release channel (`v4.1.0-nightly.<run>.<attempt>`) for early validation (retired `experimental` aliases to `nightly`) |
| **`3.2.x`** | Historical Go Tags | ⚠️ | Security fixes land in `4.1.x`; see [`docs/upgrading.md`](./docs/upgrading.md) for the v3.2.x to v4.0.x upgrade procedure |
| **`< 3.2.0`** | Legacy | ❌ | Unsupported legacy architecture; upgrade required |

---

## Security Architecture & In-Scope Components

When evaluating or reporting a security issue, the following components and trust boundaries are in scope (see [`docs/security.md`](./docs/security.md) and [`docs/threat_model.md`](./docs/threat_model.md) for full details):

1. **Unprivileged Control Plane (`aetherflow-api.service` / `af-api`)**:
   - Serves the HTTP/WS API and external WASM dashboard (`web/dist`) as unprivileged `aetherflow` under strict systemd hardening (`ProtectSystem=strict`, `NoNewPrivileges=yes`, `UMask=0027`, `DevicePolicy=closed`).
   - `AetherFlow-Setup` binds `BIND_ADDR=127.0.0.1` (`PORT=8080`) behind Apache2 TLS (bare execution defaults to `0.0.0.0:8080`).
2. **Privileged Runner Boundary (`aetherflow-runner.service` / `af-runner`)**:
   - Root helper daemon on `/run/aetherflow/runner.sock` (`0660 root:aetherflow`) validating caller `SO_PEERCRED` and `/proc/<pid>/exe`, plus descriptor-confined `confined_fs` reads.
   - Supervises subprocesses in tracked process groups (`af-release::process_group`, `20 s` drain before `30 s TimeoutStopSec`) and enforces strict allowlists and `lstat` symlink checks for `systemctl`, packages (9 opt-in declarative Rust recipes or Bash default), VPN/Peer Clustering, quotas, and isolated self-updates. See [Security Guide — Privilege Separation](./docs/security.md#privilege-separation--systemd-sandboxing).
3. **Managed Plugin OS Isolation (`af-runner` + Transient `DynamicUser=yes` Units)**:
   - Managed plugin backends and `on_stop` hooks launch inside transient `aetherflow-plugin-<id>.service` units (`DynamicUser=yes`, `ProtectSystem=strict`, read-only `/run/aetherflow-plugin-{app,token}` mounts, `InaccessiblePaths=` masking control-plane and transcode sockets), failing closed with HTTP `503` without cgroup v2 and `systemd >= 249`.
   - **Loopback Network Boundary**: `SocketBindDeny=any` + `IPAddressDeny=any` / `IPAddressAllow=localhost` block LAN/WAN egress and unauthorized binds (`/metrics` requires auth; loopback `rutorrent` requires a shared proxy token), though without `PrivateNetwork=yes` plugins can still connect to sibling `127.0.0.1:<port>` apps — install only trusted plugins.
4. **Peer Clustering & Distributed Transcoding (`af-api::peers`, `af-runner`, `af-transcode`)**:
   - Public pairing enforces 10-minute single-use windows, 6-digit confirmation codes, OS CA TLS, and DNS-pinned SSRF filtering (`AF_PEER_ALLOW_PRIVATE_PAIRING_URLS=false` by default).
   - Inter-server API traffic runs strictly over `afpeer0` (`SO_BINDTODEVICE`, `<tunnel_ip>:9443`) using mode `0640` link/grant tokens under `/etc/aetherflow/peers/tokens/`, zero-access-by-default 8-area grants, non-grantable local routes (`PEER_SCOPE_DENIED`), and `< 1 s` revocation teardown. NFSv4.2 binds exclusively to `afpeer0`, and `af-transcode-worker.service` runs under `User=jellyfin` (`PrivateNetwork=yes`) reading secret-free `/etc/aetherflow-transcode/transcode.env` (`0640 root:jellyfin`, automatically migrated from `/etc/aetherflow/transcode.env` on self-update). See [Peer Clustering](./docs/peer-clustering.md).
5. **Scoped Tenant File Manager (`af-files` & `af-api::mcbrowser`)**:
   - Per-user roots (`/var/lib/aetherflow/mcbrowser/user-<id>`, `0700`) reject `..`, NULs, backslashes, and symlinked mutation parents, enforce `openat2` / `RESOLVE_NO_XDEV` mount-boundary guards on recursive deletion, cap walks at depth `64`, and isolate the admin-only host path picker (`/api/v1/auth/fs`).
6. **Authentication, Sessions & Perimeter SSO**:
   - **JWT & Sessions**: Enforces `>= 32`-byte trimmed `JWT_SECRET`, optional TOTP with `bcrypt` recovery codes, 15-minute HS256 tokens checked via `verify_active_session_on_conn`, and fail-closed `/refresh` validation with a 10-second concurrent-refresh grace window keyed on live `leaf_jti` (the per-session active token ID in SQLite `active_sessions`).
   - **CSRF, Rate Limits & Host Headers**: Cookie writes enforce double-submit CSRF (and `X-Requested-With` on `/refresh`), refresh endpoints sit behind outer `auth_rate_limit_middleware` (production bypass env flags ignored), and outer `host_validation_middleware` rejects unlisted IP/Host headers (`400 INVALID_HOST`) before OIDC or SPA CSP executes.
   - **Subdomain Gateway & `.aether.local`**: Protected apps enforce live SQLite admin sessions or admin Basic Auth (`totp_enabled == 0`, with legacy `.master.creds` provisioning secrets never accepted); local `rutorrent` pairs `Require local` with `/etc/aetherflow/rutorrent-proxy-token.conf`, and `AF_ALLOW_UNAUTH_LOCAL_LAN=1` strictly excludes Tailscale (`100.64.0.0/10`) and loopback. See [Security Guide — Authentication](./docs/security.md#authentication--perimeter-sso).
7. **Data & Secret Isolation (`af-db`, `af-models` & `af-host`)**:
   - Stores SQLite WAL data at `/var/lib/aetherflow/aetherflow.sqlite` (`0700` dir, `0600`/`0640` file) and runtime secrets in `/etc/aetherflow/aetherflow.env` (`0640 root:aetherflow` via Setup/`af-release`, tightened to `0600` by `af provision`).
   - Encrypts stored API/Google OAuth/TOTP/webhook/provisioning secrets with AES-256-GCM (`enc:v1:` via `AES_MASTER_KEY`), volatile-zeroizes heap secrets (`SecretString`/`SecretBytes`), hashes OIDC client secrets (`SHA-256`), and protects `oidc_rsa.pem` (`0600`).
8. **Human-Gated FlowAI**:
   - AI output is treated as untrusted; proposed service actions queue in `pending_actions` (Approval Inbox) for explicit administrator approval.

---

## Reporting a Vulnerability

**Do not open public GitHub issues or pull requests for suspected security vulnerabilities.**

Please report vulnerabilities privately through **[GitHub Security Advisories (Private Vulnerability Reporting)](https://github.com/McEveritts/AetherFlow/security/advisories/new)** on this repository.

### What to Include in Your Report

To help us triage and reproduce the issue quickly, please include:

- **Affected Component**: Rust control plane crate (`backend-rs/crates/af-*`), privileged runner (`af-runner`), McBrowser (`af-files` / `af-api::mcbrowser`), WASM frontend (`frontend-rs/crates/af-web-*`), Apache2 Subdomain Gateway, or a specific Marketplace installer (`packages/`).
- **Version & Environment**: AetherFlow version/commit (e.g., `v4.1.0`), release channel (`stable` or `nightly`), and host OS (for example `Debian 13` or `Ubuntu 24.04`).
- **Reproduction Steps**: Clear, step-by-step instructions or a minimal proof-of-concept request/payload demonstrating the vulnerability.
- **Security Impact**: What security boundary is crossed (e.g., authentication bypass, IDOR, privilege escalation across `runner.sock`, path/symlink traversal, command/SQL injection, SSRF, or secret exposure) and the relevant CWE if known.

### Disclosure & Remediation Process

1. **Acknowledgment**: Reports submitted via GitHub Security Advisories are triaged privately by repository maintainers.
2. **Validation & Patching**: Confirmed vulnerabilities are patched on `master` / `nightly`, verified against CI security gates (`gitleaks`, `cargo test --workspace`, `cargo clippy`, `cargo audit`/`cargo deny`, and regression suites), and published in the next release with `SHA256SUMS` and Sigstore/SLSA v1 build provenance attestations.
3. **Coordinated Disclosure**: Once a fix is released, the advisory is published with credit to the reporter (unless anonymity is requested).

---

## Preferred Languages

We prefer all security communications to be in English.
