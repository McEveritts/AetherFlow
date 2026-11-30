# Settings overhaul

*   **Author:** AetherFlow Maintainers
*   **Status:** In progress
*   **Date:** 2026-11-30
*   **Branch:** `feat/settings-overhaul`

## Problem

The Settings tab predates the one-surface design (`docs/design-system.md`,
`docs/designs/flat-design-system.md`) and has drifted:

1. **Layout is outdated.** Hand-rolled `flex gap-3` checkbox rows, raw `text-slate-*`
   utilities, mixed `sm:` / `@min-[40rem]/dashboard:` grids, several filled buttons per
   view, untitled sections with hand-written headers, and no page lede.
2. **General is overloaded.** It stacks server settings, device preferences, and System
   updates in one tab named "General & localization".
3. **FlowAI is broken and incomplete.** It shows "encrypted key configured" for keys that
   were typed but not saved. It ignores keys supplied through environment variables
   (`configuredAiProviders`). Its test-provider select is detached from the form. The
   model list is not filtered by provider. Three model-matching rules disagree. The
   Anthropic and Anthropic-compatible providers share `anthropicEndpoint` without a
   guard. Eleven fields sit in one flat grid. It has no subscription CLI providers.
4. **Backups shows four columns.** Retention, schedule details, storage location, app
   version, verification, and restore guidance are all missing.
5. **OIDC is not explained.** Nothing tells the operator that AetherFlow is the identity
   provider. The issuer and discovery URL are hidden, there are no app presets, and
   clients can't be edited or have their secret rotated.
6. **Settings are scattered and duplicated.**
    *   Notifications config is its own tab.
    *   `baseDomain` is edited in both Settings and Network → Tailscale ingress.
    *   The header has a second locale select.
    *   Server language and device language have confusingly similar labels.
    *   `DraftCheck` rows look different from the documented switch row.

## Information architecture

The subtab ids below are the deep-link contract (`navigate_to_subtab(TabId::Settings, id)`).
Keep `general`, `providers`, `profile`, `backups`, `oidc`, and `metadata` stable, and
add `appearance`, `notifications`, and `updates`.

| Order | Id | Label (en) | Audience | Owner |
|---|---|---|---|---|
| 1 | `general` | General | admin, read-only for members | Shell |
| 2 | `appearance` | Appearance & device | everyone | Shell |
| 3 | `providers` | FlowAI | admin, info card for members | FlowAI |
| 4 | `notifications` | Notifications | as today | Shell |
| 5 | `updates` | Updates | admin (`PeerArea::Updates`) | Shell |
| 6 | `backups` | Backups & restore | admin | Backups/OIDC |
| 7 | `oidc` | Single sign-on | admin | Backups/OIDC |
| 8 | `profile` | Security & 2FA | everyone | Shell (retouch only) |
| 9 | `metadata` | Metadata | admin | Shell (retouch only) |

*   Hide admin-only subtabs from members instead of showing an "Admin required" empty
    state. If a member deep-links to a hidden subtab, fall back to `appearance`.
*   Change the `providers/<id>` deep link to focus that provider's row in the FlowAI
    subtab. The `ai_chat.rs` "Configure in Settings" flow keeps working. The new
    provider ids are listed in [FlowAI](#flowai).
*   Move the old "General" deep-link callers that mean device display
    (`action:settings-display` and the account-menu display item) to `appearance`.

## Shared primitives (`settings/forms.rs`, exported `pub`)

These primitives follow the one-surface rules (`.af-row` soft-rule lists and the
documented `.af-btn[role="switch"][aria-checked]` switch at `input.css` ~770):

*   `SettingRow`: a title, an optional hint, and an optional `id` / `testid`. The
    control goes in the trailing `children` slot. It renders an `.af-row` with text on
    the left and the control on the right, and stacks on narrow containers.
*   `SettingSwitch`: an `.af-btn[role=switch]` with `aria-checked`, `aria-labelledby` /
    `aria-label`, `disabled`, and a `Callback<bool>`. Space and Enter toggle it, and the
    haptic tick is kept.
*   `SwitchRow`: `SettingRow` plus `SettingSwitch`, bound to a `Signal<bool>` and a
    callback (device prefs).
*   `DraftSwitch`: `SwitchRow` bound to a `FormDraft` boolean field. It replaces the
    look of `DraftCheck`, and `DraftCheck` delegates to it. The signature stays
    compatible because Network and Notifications use it.
*   `CopyField`: a read-only monospace value with a copy button (clipboard, then a toast
    "Copied"). It is used for issuer URLs, client IDs, checksums, and login commands.
*   `SummaryStrip` / `SummaryTile`: an `.af-hairline-grid` of `.af-tile` with a label,
    a value, and an optional hint, for page-top facts (Backups, Updates, OIDC).

Also replace the `text-slate-*` and `text-amber-*` utilities in `forms.rs` with the
token classes the design system already uses.

## FlowAI

### Provider ids

| Id | Label | Kind | Transport |
|---|---|---|---|
| `gemini` | Google Gemini | cloud | HTTPS API key |
| `openai` | OpenAI | cloud | HTTPS API key |
| `anthropic` | Anthropic Claude | cloud | HTTPS API key |
| `ollama` | Ollama | local | HTTP endpoint |
| `lm-studio` | LM Studio | local | HTTP endpoint |
| `anthropic-local` | Anthropic-compatible | local | HTTP endpoint |
| `claude-cli` | Claude Code CLI | cli | `claude -p` stream-json subprocess |
| `codex-cli` | Codex CLI | cli | `codex app-server` JSON-RPC subprocess |
| `gemini-acp` | Gemini (ACP) | cli | ACP JSON-RPC 2.0 subprocess (`gemini --acp`, or Antigravity `agy acp`) |

The CLI providers drive the vendor's official CLI with the operator's own signed-in
subscription. This is the same mechanism T3 Code uses. AetherFlow never handles those
credentials.

### Settings fields

New fields are `#[serde(default)]`, so older clients can still PUT, and each gets its
own DB column through a migration:

| Field | Type | Default | Notes |
|---|---|---|---|
| `aiProvider` | string | `""` | The explicit default provider. `""` keeps the current inference from `aiModel`. Valid values are any id above. |
| `claudeCliEnabled` | bool | `false` | Opt-in. When false, the CLI provider is rejected (`AI_PROVIDER_DISABLED`). |
| `codexCliEnabled` | bool | `false` | Same as above. |
| `geminiAcpEnabled` | bool | `false` | Same as above. |
| `geminiAcpAgent` | string | `"gemini"` | `gemini` runs `gemini --acp`. `antigravity` runs `agy acp`. |

`aiModel` validation stays as it is today: it must be non-empty, use the model-id
charset, and not be a provider alias. When `aiProvider` names a CLI, `aiModel` is passed
to that CLI.

Binary paths can't be set from the web UI. Letting an admin session point at an
arbitrary executable would be an RCE primitive. Resolution order:

1.  The env override: `AF_CLAUDE_CLI`, `AF_CODEX_CLI`, `AF_GEMINI_CLI`, `AF_ANTIGRAVITY_CLI`.
2.  `PATH`.
3.  Well-known locations: `/usr/local/bin`, `/usr/bin`, `/opt/*/bin`, and the
    `~/.local/bin` and `~/.npm-global/bin` directories of the service user.

While the sandbox is on, a program inside the writable CLI home, or a link into it, is
skipped. A provider with no other installation reports `installed: false` and
`AI_CLI_NOT_INSTALLED` with the reason.

### Runtime and safety contract for CLI providers

*   **Process model.** Spawn one process per chat request with `kill_on_drop(true)`.
    Run it in a fresh empty temp working directory under the API's writable state. Use
    a minimal env (`PATH`, `HOME`, `LANG`, `TERM=dumb`, plus the CLI's own config-home
    variable) and strip every `*_API_KEY`, so the subscription login is used. Each run
    has a timeout (default 180 s, `AF_AI_CLI_TIMEOUT_SECS`) and a 2 MiB output cap. A
    global semaphore limits concurrent CLI sessions to `AF_AI_CLI_MAX_CONCURRENCY`,
    default 2. stderr is captured and redacted for errors.
*   **CLI home.** The API runs as `aetherflow` with `ProtectHome=read-only`. The CLIs
    therefore use `HOME=/var/lib/aetherflow/ai-cli` (writable, created `0700`, override
    `AF_AI_CLI_HOME`). The UI shows the exact login command for that user and home.
*   **No tools.** FlowAI is a chat assistant, not a coding agent:
    *   Claude: `claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --tools "" --permission-mode dontAsk --strict-mcp-config --setting-sources "" --disable-slash-commands --no-session-persistence [--model M] [--system-prompt S]`.
    *   Codex: `codex app-server`, then `initialize` / `initialized` / `thread/start{sandbox:"read-only", approvalPolicy:"never", ephemeral:true, cwd, model?, baseInstructions?}` / `turn/start`. Decline every server→client approval or elicitation request.
    *   ACP: `initialize` with `fs.readTextFile=false`, `fs.writeTextFile=false`, and `terminal=false`, then `session/new{cwd, mcpServers:[]}`, an optional `session/set_config_option` for the model, then `session/prompt`. Answer every `session/request_permission` with a reject option, or `cancelled`.
*   **OS sandbox.** The tool flags are the first barrier. Each process also starts under
    a Landlock ruleset (files, TCP ports, signals) and a seccomp filter that denies new
    unix sockets and io_uring, so it cannot reach the privileged runner socket. The
    filter also refuses changes to other processes' limits and scheduling, and
    `setsid` and `setpgid`, so every descendant stays in the process group that is
    killed. The host is checked lazily, in a forked process, and the packaged unit
    allows the sandbox system calls. See [OS sandbox](../flowai.md#os-sandbox) for the
    rules and the remaining gaps.
*   **Conversation shape.** FlowAI sends the history on every request. Fold the history
    into a single turn: send the system prompt through the CLI's system or instructions
    channel, and the transcript plus the new message as one user turn. Return the
    concatenated assistant text from the turn's final message, or from the deltas if no
    final message arrives.
*   **Errors.** Map failures to stable codes:
    *   `AI_CLI_NOT_INSTALLED` (424)
    *   `AI_CLI_NOT_LOGGED_IN` (424)
    *   `AI_PROVIDER_DISABLED` (409)
    *   `AI_CLI_TIMEOUT` (504)
    *   `AI_CLI_BUSY` (429, when the semaphore is saturated for more than 10 s)
    *   `AI_CLI_FAILED` (502, redacted stderr tail)
*   **Members.** CLI providers count as cloud. Members can use them only when
    `AF_AI_ALLOW_USER_CLOUD_PROVIDERS` is set.
*   **Shared entry point.** `call_configured_ai` routes to CLI providers too, so
    metadata, bandwidth, and telemetry work on a CLI-only install.

### New endpoints

Unless noted, every new route needs the `settings:read` peer scope, and it is added to
`peers/scopes.rs` along with route-coverage tests.

**`GET /api/v1/auth/ai/catalog`** (any authenticated user; filtered for members)

```json
{
  "defaultProvider": "gemini",
  "defaultModel": "gemini-4-argon",
  "providers": [
    {
      "id": "gemini", "label": "Google Gemini", "kind": "cloud",
      "configured": true, "source": "key",
      "enabled": true, "selectable": true,
      "models": [
        { "id": "gemini-4-argon", "label": "Gemini 4 Argon", "default": true, "legacy": false, "discovered": false }
      ]
    }
  ]
}
```

*   `source` is one of `key`, `env`, `endpoint`, `cli`, or `none`.
*   Ollama and LM Studio are also probed at their default addresses
    (`http://localhost:11434`, `http://localhost:1234`) when nothing configures them. A
    runtime that answers there reports `source: "endpoint"`, so members can use a local
    runtime that was never set up. Anthropic-compatible runtimes have no default and must
    be configured.
*   Cloud models come from `af_models::ai_models` (the single source).
*   Local models are discovered live: Ollama `GET /api/tags`, and LM Studio and
    Anthropic-compatible `GET /v1/models`. Each probe has a 2 s timeout and its result
    is cached for 60 s. Concurrent requests share one probe per endpoint, and an
    expired result (up to 10 minutes old) is served while it refreshes. If a probe
    fails, the provider has an empty list and still returns no error.
*   CLI models come from the last status probe. Codex uses `model/list`, ACP uses
    `configOptions`, and Claude uses the static Claude list. The CLI default comes first.
*   `defaultProvider` and `defaultModel` are the effective resolved defaults.

**`GET /api/v1/admin/ai/providers/status[?refresh=1]`** (admin; result cached for 30 s
unless `refresh=1`)

```json
{
  "runAs": { "user": "aetherflow", "home": "/var/lib/aetherflow/ai-cli" },
  "providers": [
    { "id": "gemini", "kind": "cloud", "configured": true, "source": "env" },
    { "id": "ollama", "kind": "local", "configured": true, "source": "endpoint", "endpoint": "http://127.0.0.1:11434", "reachable": true },
    {
      "id": "claude-cli", "kind": "cli", "enabled": true,
      "installed": true, "binary": "/usr/local/bin/claude", "version": "2.1.332",
      "auth": { "state": "logged_in", "method": "subscription", "account": null },
      "loginCommand": "sudo -u aetherflow env HOME=/var/lib/aetherflow/ai-cli claude auth login",
      "models": ["claude-sonnet-5-5"],
      "error": null, "sandbox": "enforced", "checkedAt": "2026-11-30T12:00:00Z"
    }
  ]
}
```

*   `auth.state` is `logged_in`, `logged_out`, or `unknown`.
*   `auth.method` is `subscription`, `api_key` (billed to an API account), or `null`.
*   `sandbox` is `enforced`, `partial`, `unavailable`, or `off`. `enforced` needs
    both Landlock (ABI 6) and the seccomp filter that denies new unix sockets. See
    [OS sandbox](../flowai.md#os-sandbox).
*   `detail` is optional. It is present when the probe was skipped because every CLI
    slot was busy and no earlier result existed.
*   The auth probes are `claude auth status` (JSON), Codex `account/read`, and, for ACP,
    whether `session/new` returns "Authentication required".
*   Every probe has a 10 s timeout.

**Existing routes, extended**

*   `POST /api/v1/admin/settings/test-ai` accepts the new provider ids and runs one real
    turn. For a CLI provider it requires that provider to be enabled, either in the
    draft or in the stored settings.
    An omitted endpoint keeps the saved one; an empty string tests the default that
    saving it would use. The saved local model applies only to the saved local runtime.
*   `POST /api/v1/auth/ai/chat` accepts the new provider ids as `provider`.

### Model catalog refresh

These are the canonical presets in `af_models::ai_models`. The frontend must not keep
its own list.

| Group | Models |
|---|---|
| Gemini | `gemini-4-argon`, `gemini-4-carbon`, `gemini-4-neon`, `gemini-4-hydrogen`, `gemini-3.8-flash`, `gemini-3.6-flash`, `gemini-3.5-flash-lite` |
| OpenAI | `gpt-6.2-sol`, `gpt-6.2-astra`, `gpt-6.1-terra`, `gpt-6-luna`, `chat-latest` |
| Anthropic | `claude-fable-5-2`, `claude-opus-5-5`, `claude-sonnet-5-5`, `claude-haiku-5-5` |
| Codex CLI (defaults when `model/list` is unavailable) | `gpt-6.2-sol`, `gpt-6.2-astra`, `gpt-6.1-terra`, `gpt-6.1-sol`, `gpt-6-luna` |
| Claude CLI | the Anthropic list, plus the aliases `opus`, `sonnet`, `haiku`, `fable` |
| Gemini ACP | the Gemini 4 list and `gemini-3.8-flash` |

Every cloud preset gets a human label. There is one shared provider/model matcher in
`af-models`, used by both the backend and the frontend, which ends the three-way
disagreement. Move `gemini-2.5-*`, which is deprecated after December 1, 2026, to
legacy.

### UI

*   **Default assistant** section: a provider select listing enabled and configured
    providers with status, a model select filtered by provider (catalog plus free entry),
    and the system prompt in an `.af-disclosure`.
*   **Provider list** grouped into Subscription CLIs, Cloud APIs, and Local runtimes. Each
    provider is one `SettingRow` with a status `Badge`, one visible action (Test), and
    an `ActionMenu` (Edit, Copy login command, Clear key).
    *   Expanding a row shows its fields: key, endpoint, enable switch for CLIs, and agent
        choice for ACP.
    *   CLI rows show installed, version, signed-in state, and the copyable login
        command.
*   **Key status** is truthful: "Saved (••••1234)", "From environment", "New key, not
    saved yet", "Will be cleared on save", or "Not configured".
*   **Anthropic endpoint guard.** An inline notice explains that changing the
    Anthropic-compatible endpoint while a cloud key is stored requires re-entering the
    key.
*   **FlowAI chat tab** uses the catalog for its provider and model pickers, including
    the CLI providers.

## Backups

### Backend

*   **List:** `GET /admin/backup/list` keeps its bare-array shape and adds these fields to
    each item: `app_version` (string or null), `kind: "sqlite-snapshot"`,
    `verified: true`, `created_at`, and `imported_at` (both string or null).
*   **Eligibility:** list, overview, and delete share one rule (name, trusted owner,
    checksum and manifest verification). Upload rejects names the rule excludes.
*   **Imports:** an uploaded file shows "Imported <time>". Its source version and
    creation time stay unknown, and it never counts as the latest backup.
*   **Overview:** new route `GET /admin/backup/overview` returns
    `{directory, retention:{maxBackups, maxAgeDays}, schedule:{mode, optimalWindow, nextRunAt, lastRunAt, running}, totals:{count, bytes}, latest:{filename, timestamp, size}|null, skipped, restore:{steps:[...], command}}`.
    *   `skipped` counts files that failed verification.
    *   `restore` describes the real host recovery workflow. Find it in the `af` CLI and
        the docs. Don't invent one.
*   **Delete:** new route `DELETE /admin/backup/:filename`. It uses the same filename
    validation as download, writes an audit-log entry, and returns 404 when the file is
    missing. It never removes the newest remaining backup when only one is left. The UI
    asks for confirmation first. Delete and upload publication hold the same maintenance
    lock, and delete is bound to the verified file: `409 BACKUP_CHANGED` if it differs
    from that generation or from the checksum the UI sends.

### UI

*   A summary strip with Last backup, Backups kept (N of max), Total size, and Next run.
*   A schedule section with `.af-option` radios for Manual or Smart, plus an
    explanation and the optimal window.
*   A `DataGrid` with these columns: Created (relative plus absolute), Size, App
    version, Checksum (short, copyable), and Verified badge. Each row has one action
    (Download) and an `ActionMenu` (Copy checksum, Delete). An imported row shows
    "Imported <time>" with an unknown creation date and app version.
*   A restore section with stage-upload and the real recovery steps, the retention
    policy, and the storage directory.

## Single sign-on (OIDC)

AetherFlow is the identity provider. Other self-hosted apps sign users in with their
AetherFlow account.

### Backend

*   **Client list:** `GET /admin/oidc/clients` adds `public: bool` and
    `token_endpoint_auth_method` to each item.
*   **Provider info:** new route `GET /admin/oidc/provider` returns `{issuer,
    discoveryUrl, authorizationEndpoint, tokenEndpoint, userinfoEndpoint, jwksUri,
    revocationEndpoint, introspectionEndpoint, deviceAuthorizationEndpoint, scopes,
    grantTypes, pkce, signingAlg, googleLogin:{configured, redirectUri}}`. The values
    match `/.well-known/openid-configuration` for the current peer. Over a peer tunnel
    without `OIDC_ISSUER` or `PUBLIC_URL`, the issuer and endpoints are `null` with
    `issuerUnavailableReason`, and the page says which variable to set.
*   **Edit:** new route `PATCH /admin/oidc/clients/:id` takes `{name?, redirect_uris?}`
    and applies the same validation as create. Both reject surrounding whitespace.
*   **Rotate secret:** new route `POST /admin/oidc/clients/:id/rotate-secret` works on
    confidential clients only and returns `{client_id, client_secret}` once. It doesn't
    revoke issued tokens; the UI says so. Token issuance rechecks the secret inside its
    write transaction.

### UI

*   An intro that explains AetherFlow is the identity provider, followed by an
    "Identity provider" section with copyable issuer and discovery URL fields and a
    disclosure listing every endpoint, scope, and grant.
*   A "Connected apps" list. Each row shows the name, a Public or Confidential badge,
    the redirect-URI count, and the created date. Its `ActionMenu` has Edit, Rotate
    secret, Copy client ID, and Delete.
*   An "Add app" modal:
    1.  Pick a preset: Generic, Grafana, Nextcloud (user_oidc), Immich, Portainer,
        Forgejo/Gitea, Outline, Audiobookshelf, Paperless-ngx, Proxmox VE, or Jellyfin
        SSO plugin. Each preset prefills its documented redirect-URI template from
        `baseDomain`.
    2.  Set the name, redirect URIs (one per line, validated live), and the client type,
        with a plain-language explanation of each type.
    3.  Review the result. The secret is shown exactly once, with copy buttons and a
        ready-to-paste config block (issuer, client ID, secret, scopes `openid profile
        email`).
*   The Google sign-in relying-party state is shown read-only, with its env variable
    names.

## Consolidation and de-duplication

*   **Notifications.** Channels and rules render inside Settings → Notifications. Hide
    `TabId::Notifications` from the sidebar. Old links (`?tab=notifications`,
    `select_tab(TabId::Notifications)`) open Settings → Notifications.
*   **`baseDomain`.** It has one editor, in Settings → General. Network → Tailscale
    ingress shows it read-only with "Change in Settings".
*   **Header.** Remove the header locale select from the signed-in shell; the public
    toolbar keeps its select. The header theme toggle stays as a quick action.
*   **Language.** Server language becomes "Default language" with a hint ("Used on devices
    that haven't picked a language"). Device language lives in Appearance.
*   **Obsolete preferences.** Audit every device preference for a visible effect in the
    current UI. Remove dead ones, and leave their old `localStorage` keys in place.
    Group the survivors as Theme & language, Display, Motion & feedback, and
    Layout.

## Concurrent saves

Every Settings subtab edits one shared draft, and a save reads the settings, applies
only the fields changed on this device, and writes the whole object back. To stop two
administrators undoing each other between that read and write:

*   `settings.revision` increases whenever a value served by the settings API changes.
    A database trigger maintains it, so every writer is covered.
*   `GET /api/v1/auth/settings` and the PUT response return `revision`. A PUT that
    carries a stale one is rejected with `409 SETTINGS_CHANGED` inside the write
    transaction. Clients that omit it keep last-write-wins behaviour.
*   The web client sends the revision of its fresh read. On a conflict it reads again,
    reapplies its changed fields, and retries once; a second conflict shows a toast and
    keeps the draft.

## Verification

*   Backend: `cargo clippy --workspace --all-targets --locked -- -D warnings` and
    `cargo test -p af-api -p af-models -p af-db -- --test-threads=1` in `backend-rs/`.
*   Frontend: `cargo clippy --workspace --all-targets --target wasm32-unknown-unknown -- -D warnings`,
    and native `cargo test -p af-web-app -p af-web-core -p af-web-ui` (catalog parity,
    design contract) in `frontend-rs/`.
*   Update e2e specs and mocks (`e2e/tests/wasm.settings.spec.ts`,
    `wasm.display.spec.ts`, `wasm.overview.spec.ts`, `mockAetherFlow.ts`) for the changed
    labels and new endpoints. Update the docs capture scripts too.
*   All six locale catalogs (`en`, `de`, `dk`, `es`, `fr`, `zh`) get real translations.
    New keys go in workstream namespaces: `SettingsAppearance.*` and
    `SettingsUpdates.*` (Shell), `FlowAISettings.*` (FlowAI), and `SettingsBackups.*`
    and `SettingsOidc.*` (Backups/OIDC). Existing `Settings.*` keys belong to the
    Shell workstream.
