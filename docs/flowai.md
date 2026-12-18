# FlowAI Assistant

FlowAI is AetherFlow's integrated AI operations layer, routing chat and diagnostic requests across cloud and local LLM providers while gating AI-proposed service mutations behind manual administrator approval.

## Key Features

- **Live Telemetry Context**: Injects instantaneous host hardware telemetry for administrator requests and attaches a compact installed-services grounding snapshot (canonical ID, status, and control scope) plus UI-supplied `metrics_snapshot.service_health` on the admin support endpoint (`metrics`/`full` modes).
- **Action Approval Gate**: Parses strict structured ```` ```af-proposal ```` backtick JSON blocks for AI-proposed service restarts and stops, validates targets against the authoritative service control policy, and queues approved candidates into `pending_actions` (**Approval Inbox**) with per-source pending caps and deduplication.
- **Multi-Provider Support**: Routes requests to Gemini, OpenAI, Anthropic, local runtimes (LM Studio, Ollama, Anthropic-Local), or a signed-in [subscription CLI](#subscription-cli-providers) (Claude Code, Codex, Gemini or Antigravity over ACP) through a single Rust abstraction layer.

## Step-by-Step Workflow

1. **Configure an AI provider**: Open **Settings → FlowAI** (under **Server**), toggle a subscription CLI inline or open **Edit settings** from a cloud API (Gemini, OpenAI, Anthropic) or local runtime (LM Studio, Ollama, Anthropic-compatible) row menu, enter its API key, endpoint or sign-in, click its **Test** button, and save using **Save configuration** in the **Default assistant** panel footer at the top of the page. See also [Configuration Reference](./configuration.md#flowai-multi-provider-engine) and [API Reference](./API.md#7-flowai-action-approval-gate--audit-log-apiv1authai-apiv1adminactions).

   ![Step 1 — Configure an AI provider, API key or local endpoint, and test connectivity in Settings → FlowAI](assets/guides/flowai/01-providers.png)

2. **Ask FlowAI**: Open the **FlowAI** tab (`/?tab=ai`). Use the **conversations list** on the left—or click **Conversations** in the chat header on narrower screens to open the conversations drawer—to start a **New conversation**, search past threads, or delete entries. Click the **model chip** in the chat header to open the **Provider and model** picker and switch between configured providers and pick one of the provider's models, or choose **Custom model ID…** to type any other model ID. On the welcome screen, type a question in the **Message FlowAI** composer (administrators can toggle **Live telemetry** and choose a telemetry context mode) or click one of the four **welcome suggestion cards**, then press **Enter** or click **Send**. If a request fails, a **FlowAI couldn't reply** callout explains why, and your message goes back to the composer so you can retry.

   Standard users can chat only through the providers they are permitted to use: until one is chosen the model chip reads **Choose a provider**, and when none is available it reads **No provider** and an administrator has to connect one. On a peer server where you have read-only Settings access, the welcome lede switches to read-only copy, the status line omits the approval clause, and the welcome composer reads **Read-only on {server} — sending is off**, where `{server}` is the peer's name; unreachable, revoked, incompatible, or no-grant peers display the peer's access block reason in that same slot.

   ![Step 2 — Type a question in the FlowAI composer or choose a welcome suggestion card](assets/guides/flowai/02-ask.png)

3. **Review proposed service actions**: When FlowAI detects a supported `restart` or `stop` proposal for an administrator, a **Human approval required** callout appears below the reply showing the action, target, risk level, and pending action ID—expand **Inspect proposal** to view the raw payload or click **Review in Approval Inbox**.

   ![Step 3 — Review the Human approval required callout and click Review in Approval Inbox](assets/guides/flowai/03-proposal.png)

4. **Approve or reject in the Approval Inbox**: Open **Approval Inbox** (`/?tab=inbox`), verify the target service and impact, and click **Approve & execute** (or **Approve & queue restart** for core control-plane units) or **Reject**.

   ![Step 4 — Review the queued action in the Approval Inbox and click Approve or Reject](assets/guides/flowai/04-approve.png)

---

## Architecture Overview

FlowAI uses a provider-agnostic routing layer in the Rust control plane (`backend-rs/crates/af-api/src/intelligence.rs`, delegating to `intelligence/ai_providers.rs`, `intelligence/flowai.rs`, and `intelligence/proposals.rs`) without vendor SDK lock-in.

```text
┌────────────────────────────────────────────────────────────────────┐
│  WASM Frontend (Leptos / frontend-rs)                              │
│  tabs/ai_chat.rs -> sends { message, model, provider, history }    │
│  tabs/settings/providers/ -> provider rows & per-provider Test     │
└───────────────────────────────┬────────────────────────────────────┘
                                │ POST /api/v1/auth/ai/{chat,support}
                                ▼
┌────────────────────────────────────────────────────────────────────┐
│  Rust API Layer (af-api::intelligence::{ai_providers,flowai})      │
│    1. Decrypt AES-256-GCM keys from SQLite (af-db)                 │
│    2. Validate model ID / provider & reject forbidden aliases      │
│    3. Inject instantaneous metrics (admin) / support context       │
│    4. Dispatch HTTPS/local request & parse proposed actions        │
└───────────────────────────────┬────────────────────────────────────┘
                                │
         ┌──────────────────────┼──────────────────────┐
         ▼                      ▼                      ▼
   ┌──────────┐           ┌──────────┐          ┌──────────────┐
   │ Gemini   │           │ OpenAI   │          │ Anthropic    │
   │ (HTTPS)  │           │ (HTTPS)  │          │ (HTTPS)      │
   └──────────┘           └──────────┘          └──────────────┘
                                │
                 ┌──────────────┴──────────────┐
                 │ Local Runtimes              │
                 │ (LM Studio / Ollama /       │
                 │  Anthropic-Local)           │
                 └─────────────────────────────┘
```

### Provider Routing & Model Validation

Provider selection follows this order:

1. **Explicit `provider` field** in the request body (highest priority: `gemini`, `openai`, `anthropic`, `localai` [AetherFlow's internal generic local-runtime router, defined in Provider Setup below], `lm-studio`, `ollama`, `anthropic-local`, `claude-cli`, `codex-cli`, or `gemini-acp`).
2. **Runtime-prefixed local model ID**: `<runtime>:<model>` where `<runtime>` is `lm-studio`, `ollama`, or `anthropic-local` (e.g., `ollama:llama3.2`).
3. **Saved default provider** (`aiProvider`), when the request names no model or one that provider offers.

When `aiProvider` is empty (the value after an upgrade), routing infers the provider as before:

4. **Model ID prefix auto-detection**: `gemini*` -> Gemini, `gpt*` / `chat-latest` / exact `o3` / `o3-*` / `o4-*` -> OpenAI, `claude*` -> Anthropic (`resolve_provider()` matches `gemini`, `gpt`, and `claude` without requiring a trailing hyphen, so unhyphenated custom local IDs such as `gpt4all` should pass an explicit `provider`).
5. **Non-allowlisted valid local model IDs**: Any model ID not in the cloud allowlist that passes `is_valid_local_model_id` routes through AetherFlow's `localai` runtime selector (`infer_local_runtime`).
6. **Default fallback**: Gemini (default model `gemini-4-neon`; if Gemini returns HTTP `404` on `gemini-4-neon`, FlowAI performs a single retry against `gemini-3.8-flash`).

> [!IMPORTANT]
> **Forbidden Model Aliases**: Bare provider or locality aliases (`lm-studio`, `ollama`, `anthropic-local`, `localai`, `local-test`, `local`, `gemini`, `openai`, `anthropic`) are rejected as `model` IDs with HTTP `400` (`BAD_REQUEST` on `/api/v1/auth/ai/chat`, `/api/v1/auth/ai/support`, and `/api/v1/admin/settings/test-ai`; `INVALID_AI_SETTINGS` on `PUT /api/v1/admin/settings`). Specify the runtime in `provider` + concrete ID in `model` on `/chat` and `/test-ai` (or optional `local_provider` on `/test-ai`), use `localProvider` + `localModel` on `PUT /admin/settings`, or pass `<runtime>:<model>`.

---

## Endpoints & Operational Behavior

FlowAI exposes two conversation endpoints rather than separate autonomous execution modes. Both endpoints extract proposed service actions for administrators:

### 1. Chat (`POST /api/v1/auth/ai/chat`)

- **Access**: Authenticated users (`admin` or standard user). Non-admin requests receive neither host telemetry nor queued `pending_actions` proposals; paid cloud providers (`gemini`, `openai`, cloud `anthropic`) default to **admin-only** (`403 AI_PROVIDER_ADMIN_ONLY`; local runtimes stay open, or set `AF_AI_ALLOW_USER_CLOUD_PROVIDERS=1` / `true`).

  > **`v4.0.3` boundary caveat:** `GET /api/v1/auth/mcbrowser/search?ai=true` with `>= 3` whitespace-separated words invokes `call_configured_ai` outside `AI_PROVIDER_ADMIN_ONLY` and `ai_rate_limit_middleware` (`20 req/min/IP`) when an AI provider key is stored (see [Native McBrowser](./mcbrowser.md)). Additionally, admin-only diagnostics (`POST /api/v1/admin/settings/test-ai` and legacy/admin `/api/v1/admin/ai/*` handlers) sit outside `ai_rate_limit_middleware`.
- **Grounding**: For administrators, `af-api` injects instantaneous host hardware telemetry (CPU, memory, disks, uptime, load average) from `get_system_metrics_context()` (not historical time-series, `journald` streams, or live service status — compact installed-services grounding and UI-supplied `metrics_snapshot.service_health` are attached on `/api/v1/auth/ai/support`).

### 2. Diagnostic Support (`POST /api/v1/auth/ai/support`)

- **Access**: **Administrator-only** (non-admin callers receive HTTP `403 FORBIDDEN`).
- **Context Modes**: `full` (metrics + logs), `logs` (logs only), or `metrics` (metrics only).
- **Grounding**: On `metrics` and `full` modes (toggled by the UI's **Live telemetry** switch), `build_support_prompt` prepends instantaneous host metrics from `get_system_metrics_context()`, attaches an admin-only compact installed-services grounding snapshot (`{canonical_id}: status={status}, control={scope}`, capped at 4 KiB with logs, IPs, URLs, and secrets omitted) sent to the configured AI provider, and appends any caller-supplied `metrics_snapshot`. For logs (`logs` / `full`), it wraps diagnostic lines with an explicit untrusted-data framing header, uses caller-supplied `system_logs` when non-empty, and falls back to the latest 25 non-`ai_action_proposed` `admin_audit_log` rows when omitted or empty (the current WASM UI sends an empty `system_logs` array).

---

## The Action Approval Gate

LLM output is treated as untrusted. FlowAI queues validated service mutations in SQLite for human approval across cloud APIs, local runtimes, and tool-less sandboxed subscription CLIs without modifying CLI sandboxes:

1. **Structured Proposal Parsing & Validation**: `extract_structured_proposal_detailed()` (`backend-rs/crates/af-api/src/intelligence/proposals.rs`) scans eligible administrator replies on `chat` and `support` for a single backtick-fenced code block (` ```af-proposal `) containing strict JSON (`{"action":"restart"|"stop","service":"<service-id>","reason":"<brief rationale <=280 chars>"}`, rejecting unknown fields, multiple blocks, tilde/quoted fences, and plain prose scraping). The block is stripped from the visible reply text, and when a block is rejected, deduplicated, or capped, a server-written notice is appended so the reply never misleads the administrator.
   - Every candidate is canonicalized and checked against the shared non-lifecycle service control target validator (`validate_service_control_target` / `authorize_service_control_target`): only active core units (`aetherflow-api`, `aetherflow-runner`, `apache2`) and controllable `config/packages.json` catalog IDs (including apps such as `vaultwarden` and resolving aliases like `apache` -> `apache2` or `plexmediaserver` -> `plex`) are accepted. Unmanaged host daemons (`nginx`, `postgresql`, `valkey`, `traefik`), shared-vhost apps (`nextcloud`, `rutorrent`, `organizr`), and the legacy embedded `aetherflow-frontend` unit are rejected before queueing.
   - **Core-Service Safety**: `stop` proposals targeting any core service (`aetherflow-api`, `aetherflow-runner`, `apache2`) are unconditionally refused. Core-service `restart` proposals are classified `"critical"` (never `"warn"`), while managed catalog `restart`/`stop` proposals are classified `"warn"`. Titles and impact descriptions are always server-owned; untrusted model rationale is secret-redacted, stripped of control and invisible bidi/format characters, and truncated at `<= 280` UTF-8 characters.
2. **Queue, Deduplication & Per-Source Pending Cap**: Validated proposals are inserted into `pending_actions` using canonical command strings (`restart_service:<canonical>:systemd` or `stop_service:<canonical>:systemd`) via `queue_action_with_source_cap(..., deduplicate_pending=true, source_cap=Some(10))`.
   - Duplicate pending `(source, action)` pairs are deduplicated (`AlreadyPending`).
   - `FlowAI` is capped at **10** concurrent pending actions (`FLOWAI_MAX_PENDING_ACTIONS = 10`) within the global **50**-action ceiling (`MAX_PENDING_ACTIONS = 50`), ensuring FlowAI proposals can never starve automated `af-heal` recovery actions.
   - Audit rows for `ai_action_proposed` are omitted from support-prompt audit fallbacks and client-supplied `system_logs`, and untrusted diagnostic text neutralizes markdown code fences and prompt section delimiters so prior AI proposals cannot echo back into future prompts.
3. **Human Review & Execution**: Only when an administrator clicks **Approve & execute** (or **Approve & queue restart** for core control-plane restarts; `POST /api/v1/admin/actions/:id/approve`) does `af-api` re-validate the action with `validate_service_control_request` (including active package lifecycle lock checks), dispatch the allowlisted service action over `/run/aetherflow/runner.sock`, and record the decision in `admin_audit_log`.
4. **Deferred Core Restarts**: Approving `aetherflow-api` or `aetherflow-runner` restarts queues a deferred transient unit via `af-runner`, records `job_unit` on `pending_actions`, and returns `202 Accepted` (`status: "queued"`; retries return `409 Conflict` permanently).
   - Polling `GET /api/v1/admin/services/restart/status` (by a local admin or `services: write` peer; read-only `services: read` peer grants skip mutation) reconciles `pending_actions` to `executed`, `failed`, or `unavailable` and returns `state`/`status` JSON (or `404`/`503` `UPDATE_STATUS_ERROR`).

> [!WARNING]
> Treat model-supplied rationales in the Approval Inbox as untrusted diagnostic context, confirm the proposed target and impact before approving, and expect a brief dashboard disconnect before polling `restart/status` when approving a deferred `aetherflow-api` or `aetherflow-runner` restart.

---

## Subscription CLI Providers

FlowAI can answer through an agent CLI that is installed on the server and signed in with its owner's subscription, so no API key is stored.

| Provider id | Program | Protocol | Models |
| :--- | :--- | :--- | :--- |
| `claude-cli` | Claude Code (`claude`) | print mode, `stream-json` | Claude presets and the `opus`, `sonnet`, `haiku`, `fable` aliases |
| `codex-cli` | Codex (`codex app-server`) | JSON-RPC over stdio | Reported by the CLI (`model/list`) |
| `gemini-acp` | Gemini CLI (`gemini --acp`) or Antigravity (`agy acp`), chosen by `geminiAcpAgent` | Agent Client Protocol | Reported by the agent, otherwise Gemini presets |

### Enabling a CLI provider

1. **Install the CLI where the service user can run it.** A system-wide install (for example under `/usr/local/bin` or `/opt/<name>/bin`) works best, and it must be outside the CLI home: the sandbox [does not run programs from there](#programs-inside-the-cli-home). `aetherflow-api` runs as `aetherflow` and usually cannot read another user's home directory, and the [sandbox](#os-sandbox) opens only system directories, the CLI's own installation and the CLI home. If the program is not on the service `PATH`, set its override variable (see [Configuration Reference](./configuration.md#subscription-cli-providers)).
2. **Sign in as the service user with the CLI home.** `GET /api/v1/admin/ai/providers/status` returns the exact command as `loginCommand`, built from the real service user, CLI home and binary path. With the defaults:

   ```bash
   sudo -u aetherflow env HOME=/var/lib/aetherflow/ai-cli claude auth login
   sudo -u aetherflow env HOME=/var/lib/aetherflow/ai-cli codex login --device-auth
   sudo -u aetherflow env HOME=/var/lib/aetherflow/ai-cli gemini              # choose sign-in in the interactive prompt
   sudo -u aetherflow env HOME=/var/lib/aetherflow/ai-cli agy acp --login
   ```

   The API creates the CLI home on first use. To sign in before that, create it with `sudo install -d -m 0700 -o aetherflow -g aetherflow /var/lib/aetherflow/ai-cli`.
3. **Enable the provider** (`claudeCliEnabled`, `codexCliEnabled`, `geminiAcpEnabled`; all off by default), then optionally make it the default with `aiProvider` and a matching `aiModel`. **Test** runs one real turn, which counts against the subscription.

Usage is subject to each vendor's subscription terms and rate limits. Everyone who is allowed to use the provider shares the one signed-in account. Like cloud providers, CLI providers are administrator-only unless `AF_AI_ALLOW_USER_CLOUD_PROVIDERS` is set.

Server-side features that need a model (metadata matching, bandwidth analysis and predictions) also use a CLI provider when it is the default. The optional McBrowser AI search planner does not start a CLI.

### Safety model

FlowAI uses these programs as chat models, not as coding agents.

- **One process per request**, in a new empty working directory under the CLI home that is removed afterwards. The process group is killed on completion, timeout, error or client disconnect, and the sandbox [keeps every process of the CLI in that group](#other-processes-seccomp). Without the seccomp filter, a process that starts its own group or session survives.
- **[OS sandbox](#os-sandbox)**: every CLI process, status probes included, is confined by Landlock and a seccomp filter before it starts.
- **Minimal environment**: `PATH`, `HOME`, `LANG`, `TERM=dumb`, a `TMPDIR` inside the per-run directory and the CLI's own configuration variables. No `*_API_KEY` or `*_TOKEN` variable is passed, so the CLI uses its subscription sign-in.
- **No tools.**
  - Claude Code starts with an empty tool list, no MCP servers, no settings files, no slash commands and no session persistence. `@path` mentions and attachments are disabled, because the empty tool list alone does not stop Claude Code reading mentioned files.
  - Codex starts with a read-only sandbox, approvals set to `never`, no execution environment, and shell, web, plugin and sub-agent features off. It can still list MCP resources, which returns names only.
  - ACP agents are offered no file system or terminal access. Gemini CLI also gets per-run settings that exclude its built-in tools and subagents and set `experimental.enableAgents` to `false`.
  - Every permission or approval request is declined. A Claude Code or Codex turn that reports a tool use is discarded with `AI_CLI_FAILED`. An ACP turn stops at the first tool call of any kind or status; plain reasoning (`agent_thought_chunk`) is ignored.
- **Verification limits**: the Claude Code and Codex restrictions were checked against real CLIs (2.1.332 and 0.172.0). The ACP restrictions rely on the protocol: an agent that runs a tool without asking is only detected after the fact, and the sandbox is what limits that tool. Keep `geminiAcpEnabled` off unless you trust the installed agent.
- **No kept conversations**:
  - Claude Code runs with `--no-session-persistence` and Codex with ephemeral threads. In live turns with the versions above, no file in the CLI home held the conversation. Both still update their own bookkeeping files.
  - Gemini CLI has no setting that turns chat recording off. AetherFlow deletes the run's directories below `.gemini/tmp` and `.gemini/history` after every turn and probe, including after errors, timeouts and cancelled requests, and removes those left by runs that no longer exist. It reaches them only through directories opened without following links, so a CLI cannot redirect the deletion. When `.gemini`, `.gemini/tmp` or `.gemini/history` is a symbolic link, nothing below it is removed and the API logs a warning. Gemini's project list keeps the removed paths.
  - Where Antigravity stores conversations is **unverified**, so assume it keeps them in the CLI home.
- **Keep the CLI home dedicated.** Instructions, configuration and MCP servers found there apply to FlowAI turns. Do not point `AF_AI_CLI_HOME` at a personal home directory.
- **Limits**: a time limit per turn, 2 MiB of reply text, and a global concurrency limit that status probes share.
- **Fixed binaries**: paths come only from the environment and the host search order, never from the web UI.
- Prompts (including the administrator telemetry context) are sent to the CLI vendor.
- **Error details** go only to administrators; other users get a fixed message for the error code. Details are cut to 600 characters, email addresses are removed, and every run of 24 or more token-like characters is replaced with `[redacted]` unless it is a vendor documentation URL, a model id, a name made of plain words or an existing file path.

### OS sandbox

On Linux the API applies a Landlock ruleset and a seccomp filter in each CLI process between `fork` and `exec`, so both also cover everything that process starts. They hold even if a CLI runs a tool despite its flags.

Landlock limits files, TCP ports and signals:

| Access | Paths |
| :--- | :--- |
| Read and execute | `/usr`, `/bin`, `/sbin`, `/lib`, `/lib32`, `/lib64`, `/etc`, `/opt`, and `/nix/store` and `/snap` when present |
| Read and execute | The CLI's resolved installation: its directory (only the file itself when that directory is `/`, a home directory or a shared one such as `/tmp`), its outermost `node_modules` tree, and the interpreter named by its `#!` line |
| Read | `/proc`, `/sys`, and the file `/etc/resolv.conf` resolves to (systemd-resolved keeps it below `/run`, and DNS fails without it) |
| Read and write | `/dev/null`, `/dev/zero`, `/dev/random`, `/dev/urandom` |
| Read and write, no execution | The CLI home, which holds the per-run working and temporary directories |

Everything else is denied, including the rest of `/var/lib/aetherflow`, `/run`, `/home`, `/root` and `/tmp`. `/etc/aetherflow`, `/opt/AetherFlow`, the `AETHERFLOW_ENV_FILE` file, the working directory's `.env`, and the API's data directories, database and backups stay closed even below a readable directory. Other processes' environment and memory cannot be read.

- A CLI does not start (`AI_CLI_FAILED`) when the CLI home equals or contains a data directory, the database or the backup directory, overlaps the configuration paths above, or when its `.aetherflow-runs` directory links outside it.
- **Network** (Landlock ABI 4 and newer): outgoing TCP only to port 443, plus the ports in `AF_AI_CLI_ALLOWED_PORTS`; listening is denied. List the port of a proxy or custom endpoint, and `53` if your resolver needs DNS over TCP.
- **Processes** (ABI 6 and newer): no signals to, and no abstract unix sockets of, processes outside the sandbox.

#### Programs inside the CLI home

A CLI can write its home, so the sandbox gives that tree no execute right. A program inside the CLI home, or a link that is inside it or leads into it, is therefore not used while the sandbox is on:

- The search skips it and takes the next installation outside the home.
- When there is no other, or when `AF_*_CLI` names it, status shows `installed: false` and a request or **Test** returns `424 AI_CLI_NOT_INSTALLED`. Both explain why.

Install the CLI outside the home, or set `AF_*_CLI` to the real path of an installation elsewhere. With `AF_AI_CLI_SANDBOX=off` such a program runs.

#### Unix sockets (seccomp)

Landlock cannot restrict connecting to a unix socket that has a path, such as `/run/aetherflow/runner.sock`, which accepts the API's user. A seccomp-BPF filter (x86_64 and aarch64) therefore stops a CLI from creating unix sockets:

| System call | Result |
| :--- | :--- |
| `socket(AF_UNIX, …)` | `EACCES` |
| `socketpair(AF_UNIX, …)` of type `SOCK_DGRAM` or `SOCK_RAW` | `EACCES`: such a pair can still send to the path of any datagram socket |
| `socketpair(AF_UNIX, …)` of type `SOCK_STREAM` or `SOCK_SEQPACKET` | Allowed: runtimes use them for child processes, and a connected pair cannot be pointed elsewhere |
| `socket(AF_INET or AF_INET6, …)` with protocol `IPPROTO_MPTCP` or `IPPROTO_SCTP` | `EACCES`: the Landlock port list covers only plain TCP, and Multipath TCP falls back to TCP on any port |
| `io_uring_setup`, `io_uring_enter`, `io_uring_register` | `ENOSYS`: io_uring could open sockets without the calls above, and runtimes fall back without it |
| Any x32 system call (x86_64) | `EPERM` |
| Any system call of another architecture, such as a 32-bit program | The process is killed |

The filter applies to every local service reached through a unix socket, so inside the sandbox:

- Host names are resolved over the network. `nss-resolve` and `nscd` are unreachable, and glibc falls through to the `dns` module. Keep `dns` in the `hosts:` line of `/etc/nsswitch.conf`; a host that resolves names only through a unix socket cannot reach the vendor.
- D-Bus (and so a desktop keyring), syslog, the journal and container engine sockets are unavailable.
- A proxy or agent reachable only through a unix socket does not work.

#### Other processes (seccomp)

A CLI runs as the API's user, and Landlock does not control resource limits or scheduling. The same filter keeps a CLI from changing other processes, such as the API, and from leaving the process group that is killed to stop it:

| System call | Result |
| :--- | :--- |
| `setsid`, `setpgid` | `EPERM`: every descendant stays in the CLI's process group |
| `prlimit64` with a process id other than 0 and a new limit | `EPERM`: reading limits stays possible |
| `setpriority`, `ioprio_set` for an id other than 0 | `EPERM` |
| `setpriority`, `ioprio_set` in the user form (`PRIO_USER`, `IOPRIO_WHO_USER`) | `EPERM`: even with id 0 it reaches every process of the user |
| `sched_setaffinity`, `sched_setscheduler`, `sched_setparam`, `sched_setattr` with a process id other than 0 | `EPERM` |

A process can still change itself through id 0, but not by giving its own process or thread id. A tool or runtime that needs its own session or process group (for example `setsid`, Python's `start_new_session`, or Rust's `process_group`) fails inside the sandbox.

Claude Code 2.1.332 and Codex 0.172.0 completed a turn with the whole filter active and the packaged unit's system call restrictions. The ACP agents were not tested with it.

#### systemd unit

`aetherflow-api.service` restricts the API and every CLI to `SystemCallFilter=@system-service`. Before systemd 257 that set does not include the calls that build the sandbox, and a filtered call kills the process. The packaged unit therefore allows them on a second line, after the first:

```ini
SystemCallFilter=@system-service
SystemCallFilter=landlock_create_ruleset landlock_add_rule landlock_restrict_self seccomp
```

Upgrades preserve installed units. If yours has `SystemCallFilter=@system-service` without the second line, run `sudo systemctl edit aetherflow-api`, add the following, and restart the service:

```ini
[Service]
SystemCallFilter=landlock_create_ruleset landlock_add_rule landlock_restrict_self seccomp
```

Add it only to a unit that has the first line: on its own, the second line would allow nothing but these calls and the few systemd always permits.

The API checks what the host supports only when a CLI starts or an administrator opens the provider status, never with `AF_AI_CLI_SANDBOX=off`, and does so in a short-lived forked process. A filter that kills the calls therefore leaves the API running: the status shows `sandbox: unavailable`, and CLIs are refused with `AI_CLI_FAILED` and a message that names the missing line.

#### Not covered

The sandbox is a second barrier behind the disabled tools. It does not stop these:

- **UDP**: the port list covers TCP only, and the filter blocks Multipath TCP and SCTP. UDP stays open to any host and port, including local services.
- **File names**: a process can see that a path exists.
- **Older hosts**: in the `partial` state one of the two layers is missing or incomplete. Without the filter, a CLI can connect to the runner socket, change the API's resource limits and scheduling, and leave processes behind.
- **Other processes**: their limits and scheduling can still be read.

#### Modes

`AF_AI_CLI_SANDBOX` selects the behaviour. The status response reports the result as `sandbox` on each CLI, and the API logs one warning when it is not `enforced`. A layer the host supports but cannot install in a CLI process stops that process in every mode except `off`, and so does a [system call filter that kills the sandbox calls](#systemd-unit).

| Mode | Behaviour |
| :--- | :--- |
| `auto` (default) | Enforce what the host supports: `enforced` (Landlock ABI 6, Linux 6.12 and newer, and the seccomp filter), `partial` (an older Landlock ABI, or only one of the two layers) or `unavailable` (neither; the CLI runs without a sandbox) |
| `required` | Refuse to run (`AI_CLI_FAILED`) unless the state is `enforced` and both layers install. Unknown values count as `required` |
| `off` | No sandbox and no check of the host (`off`) |

### Models, status and background jobs

- A model named for `gemini-acp` must be in the agent's current list, otherwise the turn fails with `AI_CLI_FAILED`. Without a model the agent uses its own default; the saved `aiModel` applies only while `gemini-acp` is the default provider.
- Each CLI in the status response carries `auth.method`: `subscription`, `api_key` (usage is billed to an API account) or `null` when signed out or not reported. It comes from `claude auth status` and Codex `account/read`; ACP agents report `null`.
- A status probe waits up to 2 s for a free CLI slot. When none frees up, the previous result is returned, or an entry with unknown sign-in and a `detail` explaining that the check was skipped.
- AI metadata enrichment reads the settings again before each batch. It stops, with the reason in the scan status `error`, when the default provider changes, the provider is disabled, the ACP agent changes or the Gemini key is removed, and after 3 consecutive provider failures.

### CLI error codes

| Status and code | Meaning | Fix |
| :--- | :--- | :--- |
| `409 AI_PROVIDER_DISABLED` | The provider is not enabled | Enable it in FlowAI settings |
| `424 AI_CLI_NOT_INSTALLED` | No executable found, the override is not executable, or the only program is [inside the CLI home](#programs-inside-the-cli-home) | Install the CLI outside the CLI home or set its `AF_*_CLI` variable |
| `424 AI_CLI_NOT_LOGGED_IN` | The CLI has no usable sign-in in the CLI home | Run the `loginCommand` |
| `429 AI_CLI_BUSY` | All CLI slots stayed busy for 10 s | Retry, or raise `AF_AI_CLI_MAX_CONCURRENCY` |
| `504 AI_CLI_TIMEOUT` | The turn exceeded `AF_AI_CLI_TIMEOUT_SECS` | Retry or raise the limit |
| `502 AI_CLI_FAILED` | Any other CLI failure, including a sandbox refusal, an unoffered ACP model or a tool call, with a redacted message for administrators | Check the message, the CLI version and the `aetherflow-api` logs |

`PUT /api/v1/admin/settings` also returns `400 INVALID_AI_PROVIDER` for an unknown `aiProvider` and `400 AI_MODEL_PROVIDER_MISMATCH` when the selected provider does not offer `aiModel`. The five provider fields (`aiProvider`, `claudeCliEnabled`, `codexCliEnabled`, `geminiAcpEnabled`, `geminiAcpAgent`) are optional on `PUT`: omitted fields keep their stored values. If an older client changes only `aiModel` to one the stored provider does not offer, `aiProvider` returns to empty (automatic).

---

## Configuration & Credentials

### Provider Setup

Configure providers in **Settings → FlowAI**:

| Provider | Stored Key / Env Var | Endpoint Setting / Env Var | Default Endpoint & Notes |
| :--- | :--- | :--- | :--- |
| **Gemini** | `gemini_api_key` / `GEMINI_API_KEY` | N/A | Default provider (`gemini-4-neon`; single 404 retry to `gemini-3.8-flash`). |
| **OpenAI** | `openai_api_key` / `OPENAI_API_KEY` | N/A | Defaults to `gpt-6.2-sol`. |
| **Anthropic** | `anthropic_api_key` / `ANTHROPIC_API_KEY` | `anthropic_endpoint` | Defaults to `claude-sonnet-5-5` at `https://api.anthropic.com`. |
| **LM Studio** | N/A | `lm_studio_endpoint` / `LM_STUDIO_ENDPOINT` | Defaults to `http://localhost:1234`; an LM Studio answering there is offered without any setting. OpenAI-compatible API. Select via `provider`/`local_provider="lm-studio"` (or `PUT /admin/settings` `localProvider="lm-studio"`, `localModel`) and concrete `model`. |
| **Ollama** | N/A | `ollama_endpoint` / `OLLAMA_ENDPOINT` | Defaults to `http://localhost:11434`; an Ollama answering there is offered without any setting. OpenAI-compatible API. Select via `provider`/`local_provider="ollama"` (or `PUT /admin/settings` `localProvider="ollama"`, `localModel`) and concrete `model`. |
| **Anthropic-Local** | None (never attaches stored cloud `anthropic_api_key`) | `anthropic_endpoint` | Defaults to `http://127.0.0.1:8081` (`DEFAULT_ANTHROPIC_LOCAL_ENDPOINT`). Select via `provider`/`local_provider="anthropic-local"` (or `PUT /admin/settings` `localProvider="anthropic-local"`, `localModel`) and concrete `model`. |
| **LocalAI (`localai`)** | Inherits resolved runtime | Inherits resolved runtime | Generic local-runtime router (`infer_local_runtime`): uses explicit `local_provider`/`localProvider`, else custom `anthropic_endpoint` (`anthropic-local`), else custom `ollama_endpoint` (`ollama`), else `lm-studio`. |

**Settings API JSON Field Naming**: `GET /api/v1/auth/settings` and `GET`/`PUT /api/v1/admin/settings` serialize all provider settings in camelCase (`aiModel`, `localProvider`, `localModel`, `geminiApiKey`, `openaiApiKey`, `anthropicApiKey`, `anthropicEndpoint`, `lmStudioEndpoint`, `ollamaEndpoint`), backed by the snake_case SQLite `settings` columns listed in the table above. By contrast, `POST /api/v1/admin/settings/test-ai` accepts snake_case request fields (`provider`, `model`, `local_provider`, `gemini_api_key`, `openai_api_key`, `anthropic_api_key`, `endpoint`, etc.; it does not read `"api_key"` or `"local_model"`; when `model` is omitted, the saved SQLite `local_model` applies only to the saved local runtime).

> [!IMPORTANT]
> **Local Runtime Default Port & Key Isolation**: When `anthropic_endpoint` is unset, `anthropic-local` defaults to `http://127.0.0.1:8081` (`DEFAULT_ANTHROPIC_LOCAL_ENDPOINT`) to avoid colliding with `aetherflow-api`'s port `8080`. Local runtimes (`ollama`, `lm-studio`, `anthropic-local` / `localai`) never attach stored cloud API keys (`anthropic_api_key`) and never fall back to `https://api.anthropic.com`.

### Credential & Endpoint Security

- API keys are **AES-256-GCM encrypted** (`enc:v1:<base64(nonce || ciphertext)>`) at rest in SQLite `settings` (`af-db`) and decrypted in memory only on dispatch.
- `Settings` API responses (`mask_secret()`) return `****<last4>` for keys longer than 4 chars (`****` otherwise; UI normalizes to `****`) and strip keys and local endpoints for non-admin users (`redact_settings_for_role`).
- **Endpoint Rebinding Guard (`400 ENDPOINT_KEY_REBIND_DENIED`)**: Because cloud **Anthropic** and **Anthropic-Local** share `anthropic_endpoint`, changing `anthropicEndpoint`/`anthropic_endpoint` in `PUT /api/v1/admin/settings` or `POST /api/v1/admin/settings/test-ai` while a cloud `anthropic_api_key` is stored requires a new key (or clearing it via `""` in `PUT /settings`). In `test-ai` an empty key is ignored, while an empty endpoint counts as a change to the default address.
- **Self-Target Guard (`400 AI_SELF_TARGET_REJECTED`)**: Saves, probes, and dispatches reject literal `"localhost"`, loopback (`127.0.0.0/8`, `::1`, `::ffff:127.0.0.0/104`), unspecified (`0.0.0.0`, `[::]`), or exact bare `BIND_ADDR` matching configured `PORT` (including implicit `80`/`443`). Note `v4.0.3` checks neither DNS hostname aliases, nor host NIC/LAN/WireGuard/Tailscale IPs when `BIND_ADDR=0.0.0.0`/`[::]` (`af provision` / non-isolated default), nor `BIND_ADDR` written in `host:port` syntax.
- **Transport Guard (`400 INSECURE_AI_ENDPOINT`)**: Non-loopback endpoints with an API key must use `https://`. Validated URLs allow loopback and private LAN hosts while blocking unspecified, link-local, cloud metadata, multicast, and redirects (`af_services::validate_server_url`).

### Model Allowlist

Chat and Settings list the same text models, defined in the shared `af-models` crate, and both take any other ID through **Custom model ID…**. The API also accepts previously allowlisted IDs for saved configurations. Availability depends on the provider account.

- **Gemini** offers Gemini 4 Neon, Carbon, Hydrogen, Gemini 3.8 Flash, and Gemini 3.5 Flash Lite. [Google model catalog](https://aistudio.google.com/docs/models)
- **OpenAI** offers GPT-6.2 Sol, GPT-6.2 Astra, GPT-6.1 Terra, GPT-6 Luna and the `chat-latest` alias for ChatGPT Instant. [OpenAI models](https://developers.openai.com/api/docs/models) · [Chat Latest](https://developers.openai.com/api/docs/models/chat-latest)
- **Claude** offers Sonnet 5.5, Opus 5.5, Fable 5.2 and Haiku 5.5. [Claude model catalog](https://platform.claude.com/docs/en/models/overview)
- **Local models**: Validated by `is_valid_local_model_id` (1–128 ASCII chars `[A-Za-z0-9-_.:/@]`, excluding `FORBIDDEN_MODEL_ALIASES`).

---

## Troubleshooting FlowAI

| Symptom | Cause | Fix |
| :--- | :--- | :--- |
| `500` `"Generation error: ... API key not configured"` / `502 AI_CONNECTION_FAILED` | Missing or invalid API key | Verify key in **Settings → FlowAI** or environment variables. |
| `400` "Invalid AI model" | Model not in the cloud allowlist or uses a forbidden alias (`ollama`, `lm-studio`, etc.) | Select an allowlisted cloud model or pass a concrete `local_model` / `<runtime>:<model>`. |
| `400 ENDPOINT_KEY_REBIND_DENIED` | `anthropicEndpoint` (`anthropic_endpoint`) changed while reusing a stored API key | Supply a fresh `anthropicApiKey` or clear it (`""`) alongside the new `anthropicEndpoint`. |
| `400 INSECURE_AI_ENDPOINT` | Non-loopback `http://` endpoint paired with an API key | Switch the remote endpoint to `https://`. |
| `400 AI_SELF_TARGET_REJECTED` | AI endpoint points at `aetherflow-api`'s own host and `PORT` (default `8080`) | Point the local runtime at a distinct port (e.g., `http://127.0.0.1:8081` for `anthropic-local`, `11434` for Ollama, `1234` for LM Studio). |
| `403 AI_PROVIDER_ADMIN_ONLY` | Non-admin user attempted to dispatch a paid cloud provider (`openai`, `gemini`, or cloud `anthropic`) | Use a local runtime (`ollama`, `lm-studio`, `anthropic-local`) or opt into non-admin cloud access via `AF_AI_ALLOW_USER_CLOUD_PROVIDERS=1`. |
| Action not queued in Approval Inbox | Non-admin user, unsupported verb (`start`), core-service `stop`, unmanaged/shared-vhost target, malformed/missing `af-proposal` block, duplicate pending action, or `FlowAI` 10-item cap reached | Sign in as admin, resolve pending items if at cap, and propose `restart`/`stop` (restarts only for core services) on a controllable AetherFlow-managed service. |

---

## API Contract

### `POST /api/v1/auth/ai/chat`

```json
{
  "message": "string (required)",
  "model": "string (optional, defaults from settings)",
  "provider": "gemini | openai | anthropic | localai | lm-studio | ollama | anthropic-local | claude-cli | codex-cli | gemini-acp (optional)",
  "history": [{ "role": "user | assistant", "text": "..." }]
}
```

### `POST /api/v1/auth/ai/support` (Admin Only)

Extends the chat request with optional diagnostic fields:

```json
{
  "message": "string (required)",
  "context_mode": "full | logs | metrics (optional; defaults to 'full')",
  "metrics_snapshot": { "service_health": "optional object/array supplied by WASM UI alongside host telemetry" },
  "system_logs": ["optional log lines; omitted/empty falls back to latest 25 non-ai_action_proposed admin_audit_log rows"]
}
```

### Chat & Support Response

Both `POST /api/v1/auth/ai/chat` and `POST /api/v1/auth/ai/support` return:

```json
{
  "reply": "string",
  "proposed_action": {
    "type": "system_action",
    "action_id": 123,
    "title": "Restart jellyfin",
    "description": "AI-proposed: Restart jellyfin",
    "danger_level": "warn",
    "impact": "Service will be temporarily unavailable during restart (5-30 seconds)."
  }
}
```

`proposed_action` is omitted or `null` when no valid structured `af-proposal` block is emitted, when the target/verb is rejected, when an identical FlowAI action is already pending, or when the FlowAI/global inbox cap is reached (`danger_level` is `"critical"` for core-service restarts and `"warn"` for catalog service restarts/stops; `stop` proposals emit `"impact": "Service will become unavailable until manually started."`).

### `POST /api/v1/admin/settings/test-ai` (Admin Only)

Tests connectivity for the selected provider and accepts unsaved credentials or endpoints for pre-save validation:

```json
{
  "provider": "gemini | openai | anthropic | localai | lm-studio | ollama | anthropic-local | claude-cli | codex-cli | gemini-acp (optional)",
  "model": "string (optional)",
  "local_provider": "lm-studio | ollama | anthropic-local (optional)",
  "gemini_api_key": "string (optional)",
  "openai_api_key": "string (optional)",
  "anthropic_api_key": "string (optional)",
  "endpoint": "string (optional generic endpoint override)",
  "anthropic_endpoint": "string (optional)",
  "lm_studio_endpoint": "string (optional)",
  "ollama_endpoint": "string (optional)",
  "claudeCliEnabled": "boolean (optional unsaved draft; also claude_cli_enabled)",
  "codexCliEnabled": "boolean (optional unsaved draft; also codex_cli_enabled)",
  "geminiAcpEnabled": "boolean (optional unsaved draft; also gemini_acp_enabled)",
  "geminiAcpAgent": "gemini | antigravity (optional; also gemini_acp_agent)"
}
```

An omitted endpoint field keeps the saved address. An empty string means the field was cleared, so the test uses what saving it would use: `OLLAMA_ENDPOINT` or `LM_STUDIO_ENDPOINT` when set, otherwise the provider's default address. An empty generic `endpoint` resets only the runtime being tested.

For a CLI provider the test requires it to be enabled in the saved settings or the draft fields, and runs one real turn.

Model selection precedence for `test-ai`:

1. Explicit `model` in the request body (validated against the chosen provider and `FORBIDDEN_MODEL_ALIASES`).
2. Saved matching provider model: `settings.ai_model` for cloud providers. For local runtimes, `settings.local_model`, then non-allowlisted non-alias `settings.ai_model`, and only when the tested runtime is the saved local runtime.
3. Provider fallback defaults: `gemini` -> `gemini-4-neon`, `openai` -> `gpt-6.2-sol`, `anthropic` -> `claude-sonnet-5-5`, and local runtimes (`localai`, `lm-studio`, `ollama`, `anthropic-local`) -> `qwen2.5-coder:7b` when neither the request nor an applicable saved model names one.

In **Settings → FlowAI**, click **Test** on a provider row to validate unsaved keys, endpoints or CLI switches before saving.
