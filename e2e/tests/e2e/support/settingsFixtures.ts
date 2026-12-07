import type { Page, Route } from '@playwright/test';

export type SettingsUserRole = 'admin' | 'user';
export type SettingsUpdateState = 'available' | 'up-to-date' | 'in-progress' | 'check-failed';
export type SettingsBackupState = 'populated' | 'empty';

export interface SettingsFixtureOptions {
  role?: SettingsUserRole;
  updateState?: SettingsUpdateState;
  backupState?: SettingsBackupState;
  totpEnabled?: boolean;
  hasAvatar?: boolean;
  oidcWithApps?: boolean;
  notificationsPopulated?: boolean;
  metadataPopulated?: boolean;
  /** The last metadata scan failed; the status carries the server's message. */
  metadataError?: boolean;
  /** The update check itself fails at the HTTP level (not a reported release error). */
  updatesTransportError?: boolean;
  /** The updater status endpoint fails at the HTTP level. */
  updatesStatusTransportError?: boolean;
  /** Adds one eligible linked server, with this grant on its settings. Pick it in `server-switcher`. */
  remotePeer?: { settingsAccess: 'none' | 'read' | 'write' };
  nowMs?: number;
}

/** What the API returns in place of any stored notification secret (`af-db` `SECRET_MASK`). */
export const NOTIFICATION_SECRET_MASK = '••••••••';
export const SETTINGS_PEER_ID = 'peer-atlas-lab';
export const SETTINGS_PEER_NAME = 'Atlas Lab';

/**
 * Peer paths the server only answers with a settings grant (`af-api` `peers/scopes.rs`).
 * The notification inbox list (`/auth/notifications`) is open to any read grant.
 */
const PEER_SETTINGS_PATH =
  /^\/(?:auth\/(?:settings$|ai\/|notifications\/)|admin\/(?:settings(?:\/|$)|ai\/|audit-log|oidc\/|backup\/|notifications\/|streaming\/(?:servers|portability|imports|policies)))/;

const DEFAULT_NOW_MS = Date.parse('2026-12-03T11:00:00Z');

function isoAgo(nowMs: number, offsetMs: number): string {
  return new Date(nowMs - offsetMs).toISOString();
}

export function buildSettingsAvatarDataUri(): string {
  const svg = [
    '<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 128 128">',
    '<rect width="128" height="128" rx="64" fill="#4f46e5"/>',
    '<text x="64" y="74" text-anchor="middle" font-family="sans-serif" font-size="52" font-weight="600" fill="#ffffff">A</text>',
    '</svg>',
  ].join('');
  return `data:image/svg+xml;base64,${Buffer.from(svg, 'utf8').toString('base64')}`;
}

export function buildSettingsUser(options: {
  role?: SettingsUserRole;
  totpEnabled?: boolean;
  hasAvatar?: boolean;
  nowMs?: number;
} = {}) {
  const role = options.role ?? 'admin';
  const nowMs = options.nowMs ?? DEFAULT_NOW_MS;
  const isAdmin = role === 'admin';
  return {
    id: isAdmin ? 1 : 2,
    username: isAdmin ? 'alex' : 'maya',
    email: isAdmin ? 'alex@example.com' : 'maya@example.com',
    avatar_url: options.hasAvatar === false ? '' : buildSettingsAvatarDataUri(),
    role,
    is_oauth: false,
    totp_enabled: options.totpEnabled ?? true,
    created_at: isoAgo(nowMs, 180 * 86_400_000),
  };
}

export function buildSettingsPayload(options: { role?: SettingsUserRole } = {}) {
  const role = options.role ?? 'admin';
  if (role === 'user') {
    return {
      revision: 1,
      language: 'en',
      timezone: 'UTC',
      defaultDashboard: 'overview',
      baseDomain: 'atlas.example.com',
      updateChannel: 'stable',
      setupCompleted: true,
      aiModel: 'llama3.2:latest',
      localProvider: 'ollama',
      localModel: 'llama3.2:latest',
      permittedAiProviders: ['ollama'],
    };
  }
  return {
    revision: 1,
    language: 'en',
    timezone: 'UTC',
    defaultDashboard: 'overview',
    baseDomain: 'atlas.example.com',
    updateChannel: 'stable',
    setupCompleted: true,
    aiProvider: '',
    aiModel: 'claude-sonnet-5-5',
    localProvider: 'ollama',
    localModel: 'llama3.2:latest',
    systemPrompt:
      'You are FlowAI, the AetherFlow operations assistant. Prefer read-only diagnostics and propose changes through the Approval Inbox.',
    // Mixed key states: Gemini from environment, Anthropic saved with suffix, OpenAI unconfigured.
    geminiApiKey: '',
    openaiApiKey: '',
    anthropicApiKey: '****4f2a',
    anthropicEndpoint: '',
    ollamaEndpoint: 'http://127.0.0.1:11434',
    lmStudioEndpoint: '',
    configuredAiProviders: ['claude-cli', 'gemini', 'anthropic', 'ollama'],
    claudeCliEnabled: true,
    codexCliEnabled: false,
    geminiAcpEnabled: true,
    geminiAcpAgent: 'gemini',
  };
}

export function buildSettingsAiProviderStatus(nowMs = DEFAULT_NOW_MS) {
  const home = '/var/lib/aetherflow/ai-cli';
  const checkedAt = isoAgo(nowMs, 4 * 60_000);
  return {
    runAs: { user: 'aetherflow', home },
    providers: [
      {
        id: 'claude-cli',
        kind: 'cli',
        enabled: true,
        installed: true,
        binary: '/usr/local/bin/claude',
        version: '2.1.332',
        auth: { state: 'logged_in', method: 'subscription', account: 'alex@example.com' },
        loginCommand: `sudo -u aetherflow env HOME=${home} claude auth login`,
        models: [],
        error: null,
        sandbox: 'enforced',
        checkedAt,
      },
      {
        id: 'codex-cli',
        kind: 'cli',
        enabled: false,
        installed: true,
        binary: '/usr/local/bin/codex',
        version: '0.41.0',
        auth: { state: 'logged_in', method: 'subscription', account: null },
        loginCommand: `sudo -u aetherflow env HOME=${home} codex login`,
        models: [],
        error: null,
        sandbox: 'enforced',
        checkedAt,
      },
      {
        id: 'gemini-acp',
        kind: 'cli',
        enabled: true,
        installed: false,
        binary: null,
        version: null,
        auth: { state: 'unknown', method: null, account: null },
        loginCommand: `sudo -u aetherflow env HOME=${home} gemini`,
        models: [],
        error: null,
        sandbox: 'enforced',
        checkedAt,
      },
    ],
  };
}

export function buildSettingsAiCatalog(options: { includeAdmin?: boolean } = {}) {
  const includeAdmin = options.includeAdmin ?? true;
  const providers: Array<Record<string, unknown>> = [];
  if (includeAdmin) {
    providers.push(
      {
        id: 'claude-cli',
        kind: 'cli',
        configured: true,
        source: 'cli',
        enabled: true,
        selectable: true,
        models: [
          { id: 'claude-sonnet-5-5', label: 'claude-sonnet-5-5', default: true, legacy: false, discovered: false },
          { id: 'claude-fable-5-2', label: 'claude-fable-5-2', default: false, legacy: false, discovered: false },
        ],
      },
      {
        id: 'anthropic',
        kind: 'cloud',
        configured: true,
        source: 'key',
        enabled: true,
        selectable: true,
        models: [
          { id: 'claude-sonnet-5-5', label: 'Claude Sonnet 5.5', default: true, legacy: false, discovered: false },
          { id: 'claude-opus-5-5', label: 'Claude Opus 5.5', default: false, legacy: false, discovered: false },
        ],
      },
      {
        id: 'gemini',
        kind: 'cloud',
        configured: true,
        source: 'env',
        enabled: true,
        selectable: true,
        models: [
          { id: 'gemini-4-neon', label: 'Gemini 4 Neon', default: true, legacy: false, discovered: false },
          { id: 'gemini-4-carbon', label: 'Gemini 4 Carbon', default: false, legacy: false, discovered: false },
          { id: 'gemini-3.8-flash', label: 'Gemini 3.8 Flash', default: false, legacy: false, discovered: false },
        ],
      },
      {
        id: 'openai',
        kind: 'cloud',
        configured: false,
        source: 'none',
        enabled: false,
        selectable: false,
        models: [
          { id: 'gpt-6.2-sol', label: 'GPT-6.2 Sol', default: true, legacy: false, discovered: false },
        ],
      },
    );
  }
  providers.push(
    {
      id: 'ollama',
      kind: 'local',
      configured: true,
      source: 'endpoint',
      enabled: true,
      selectable: true,
      reachable: true,
      models: [
        { id: 'llama3.2:latest', label: 'llama3.2:latest', default: true, legacy: false, discovered: true },
        { id: 'qwen2.5-coder:7b', label: 'qwen2.5-coder:7b', default: false, legacy: false, discovered: true },
      ],
    },
    {
      id: 'lm-studio',
      kind: 'local',
      configured: false,
      source: 'none',
      enabled: false,
      selectable: false,
      reachable: false,
      models: [],
    },
  );
  return {
    defaultProvider: includeAdmin ? 'anthropic' : 'ollama',
    defaultModel: includeAdmin ? 'claude-sonnet-5-5' : 'llama3.2:latest',
    providers,
  };
}

export function buildUpdateCheckPayload(state: SettingsUpdateState = 'available', nowMs = DEFAULT_NOW_MS) {
  const checkedAt = isoAgo(nowMs, 15 * 60_000);
  if (state === 'check-failed') {
    // The API answers 200 with an `error` code when no release could be resolved.
    return {
      updateAvailable: false,
      currentVersion: 'v4.0.5',
      latestVersion: 'Unknown (API Error or Rate Limited)',
      message: 'GitHub rate limit reached while looking up releases.',
      error: 'github_rate_limited',
      retryAt: new Date(nowMs + 45 * 60_000).toISOString(),
    };
  }
  if (state === 'up-to-date') {
    return {
      updateAvailable: false,
      currentVersion: 'v4.1.0',
      latestVersion: 'v4.1.0',
      currentCommit: 'e91c40a',
      checkedAt,
      message: 'AetherFlow v4.1.0 is up to date (Sigstore provenance verified).',
      url: 'https://github.com/McEveritts/AetherFlow/releases/tag/v4.1.0',
    };
  }
  return {
    updateAvailable: true,
    currentVersion: 'v4.0.5',
    latestVersion: 'v4.1.0',
    currentCommit: 'a4bcffc',
    checkedAt,
    message:
      'Signed release v4.1.0 includes Settings UI v2, stricter OIDC PKCE validation, and faster backup integrity checks.',
    url: 'https://github.com/McEveritts/AetherFlow/releases/tag/v4.1.0',
  };
}

export function buildUpdateStatusPayload(state: SettingsUpdateState = 'available') {
  if (state === 'in-progress') {
    return {
      state: 'running',
      status: 'running',
      phase: 'deploying',
      operationId: 'aetherflow-self-update-deploy-stable-20261203-001.service',
      error: '',
    };
  }
  return {
    state: 'idle',
    status: 'idle',
    phase: '',
    operationId: '',
    error: '',
  };
}

export function buildBackupsFixtures(state: SettingsBackupState = 'populated', nowMs = DEFAULT_NOW_MS) {
  const restoreSteps = [
    {
      id: 'preflight',
      description: 'Preview the restore.',
      command: 'sudo af backup restore <backup-filename>',
    },
    {
      id: 'restore',
      description: 'Restore the database.',
      command: 'sudo af backup restore <backup-filename> --apply',
    },
  ];
  if (state === 'empty') {
    return {
      list: [],
      overview: {
        directory: '/var/lib/aetherflow/backups',
        retention: { maxBackups: 10, maxAgeDays: 7 },
        schedule: { mode: 'manual', optimalWindow: null, nextRunAt: null, lastRunAt: null, running: false },
        totals: { count: 0, bytes: 0 },
        latest: null,
        skipped: 0,
        restore: {
          command: 'sudo af backup restore <backup-filename> --apply',
          steps: restoreSteps,
        },
      },
      optimalWindow: { mode: 'manual', running: false },
    };
  }

  const list = [
    {
      id: 'bkp-20261203-0300',
      filename: 'aetherflow_backup_20261203_030000.sqlite',
      size: 48_234_496,
      checksum: 'c4e91f8b2a7d604e3f91b5c8a2d4e7f01a8b3c5d6e7f8a9b0c1d2e3f4a5b6c7d',
      timestamp: isoAgo(nowMs, 8 * 3600_000),
      created_at: isoAgo(nowMs, 8 * 3600_000),
      imported_at: null,
      app_version: '4.0.5',
      kind: 'sqlite-snapshot',
      verified: true,
    },
    {
      id: 'bkp-20261202-0300',
      filename: 'aetherflow_backup_20261202_030000.sqlite',
      size: 47_812_096,
      checksum: 'a1b2c3d4e5f60718293a4b5c6d7e8f90123456789abcdef0123456789abcdef0',
      timestamp: isoAgo(nowMs, 32 * 3600_000),
      created_at: isoAgo(nowMs, 32 * 3600_000),
      imported_at: null,
      app_version: '4.0.5',
      kind: 'sqlite-snapshot',
      verified: true,
    },
    {
      id: 'bkp-20261130-import',
      filename: 'aetherflow_backup_20261130_import.sqlite',
      size: 46_104_512,
      checksum: '7f8e9d0c1b2a39485766554433221100ffeeddccbbaa99887766554433221100',
      timestamp: isoAgo(nowMs, 74 * 3600_000),
      created_at: null,
      imported_at: isoAgo(nowMs, 74 * 3600_000),
      app_version: '4.0.3',
      kind: 'sqlite-snapshot',
      verified: true,
    },
  ];
  const nextRunAt = new Date(nowMs + 16 * 3600_000).toISOString();
  const optimalWindowDetail = {
    optimal_hour: 3,
    hour: 3,
    confidence: 0.95,
    sample_count: 720,
    source: 'metrics_history',
    reason: 'Lowest observed CPU (4.2%) + memory (31.0%) load at 03:00 UTC across 720 samples',
  };
  return {
    list,
    overview: {
      directory: '/var/lib/aetherflow/backups',
      retention: { maxBackups: 10, maxAgeDays: 7 },
      schedule: {
        mode: 'smart',
        optimalWindow: optimalWindowDetail,
        nextRunAt,
        lastRunAt: list[0].timestamp,
        running: true,
      },
      totals: {
        count: list.length,
        bytes: list.reduce((sum, item) => sum + item.size, 0),
      },
      latest: {
        filename: list[0].filename,
        timestamp: list[0].timestamp,
        size: list[0].size,
      },
      skipped: 1,
      restore: {
        command: 'sudo af backup restore <backup-filename> --apply',
        steps: restoreSteps,
      },
    },
    optimalWindow: {
      mode: 'smart',
      running: true,
      optimal_window: optimalWindowDetail,
      next_backup_at: nextRunAt,
    },
  };
}

export interface OidcGoogleLoginFixture {
  configured: boolean;
  source: 'none' | 'env' | 'database';
  redirectUri: string | null;
  clientId: string;
  hasClientSecret: boolean;
  allowedEmails: string;
  allowedDomains: string;
  envConfigured: boolean;
}

export function buildOidcProviderPayload() {
  return {
    issuer: 'https://atlas.example.com',
    issuerUnavailableReason: null,
    discoveryUrl: 'https://atlas.example.com/.well-known/openid-configuration',
    authorizationEndpoint: 'https://atlas.example.com/oauth/authorize',
    tokenEndpoint: 'https://atlas.example.com/oauth/token',
    userinfoEndpoint: 'https://atlas.example.com/oauth/userinfo',
    jwksUri: 'https://atlas.example.com/oauth/jwks',
    revocationEndpoint: 'https://atlas.example.com/oauth/revoke',
    introspectionEndpoint: 'https://atlas.example.com/oauth/introspect',
    deviceAuthorizationEndpoint: 'https://atlas.example.com/oauth/device/code',
    scopes: ['openid', 'profile', 'email'],
    grantTypes: ['authorization_code', 'refresh_token', 'urn:ietf:params:oauth:grant-type:device_code'],
    pkce: ['S256'],
    signingAlg: 'RS256',
    googleLogin: {
      configured: false,
      source: 'none',
      redirectUri: null,
      clientId: '',
      hasClientSecret: false,
      allowedEmails: '',
      allowedDomains: '',
      envConfigured: false,
    } as OidcGoogleLoginFixture,
  };
}

export function buildOidcClientsPayload(withApps = true) {
  if (!withApps) {
    return { clients: [] };
  }
  return {
    clients: [
      {
        id: 'grafana-7d2c1f',
        name: 'Grafana',
        redirect_uris: ['https://grafana.atlas.example.com/login/generic_oauth'],
        created_at: '2026-11-12 09:30:00',
        public: false,
        token_endpoint_auth_method: 'client_secret_basic',
      },
      {
        id: 'jellyfin-mobile-9a3b',
        name: 'Jellyfin Mobile',
        redirect_uris: [
          'https://jellyfin.atlas.example.com/sso/OID/redirect/aetherflow',
          'jellyfin://oauth/callback',
        ],
        created_at: '2026-11-24 14:15:00',
        public: true,
        token_endpoint_auth_method: 'none',
      },
    ],
  };
}

export function buildOidcRotateSecretPayload(clientId = 'grafana-7d2c1f') {
  return {
    client_id: clientId,
    client_secret: 'afs_9Qe2vMockOneTimeSecretk7Lw',
  };
}

export function buildTotpSetupPayload() {
  return {
    secret: 'JBSWY3DPEHPK3PXP',
    otpauth_uri: 'otpauth://totp/AetherFlow:alex%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=AetherFlow',
  };
}

export function buildSessionsPayload(nowMs = DEFAULT_NOW_MS) {
  return {
    sessions: [
      {
        jti: 'sess-fam-9a41f0c2',
        ip_address: '198.51.100.14',
        user_agent: 'Mozilla/5.0 (X11; Linux x86_64) Chrome/131.0',
        last_active: isoAgo(nowMs, 90_000),
        expires_at: new Date(nowMs + 7 * 86_400_000).toISOString(),
        is_current: true,
      },
      {
        jti: 'sess-fam-6c18e3b7',
        ip_address: '198.51.100.42',
        user_agent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_7) Firefox/133.0',
        last_active: isoAgo(nowMs, 3 * 3600_000),
        expires_at: new Date(nowMs + 6 * 86_400_000).toISOString(),
        is_current: false,
      },
      {
        jti: 'sess-fam-3d92a7e5',
        ip_address: '203.0.113.19',
        user_agent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) Mobile/15E148 Safari/604.1',
        last_active: isoAgo(nowMs, 14 * 3600_000),
        expires_at: new Date(nowMs + 5 * 86_400_000).toISOString(),
        is_current: false,
      },
    ],
  };
}

export function buildPersonalQuotaPayload(nowMs = DEFAULT_NOW_MS) {
  const gib = 1024 ** 3;
  return {
    user_id: 1,
    username: 'alex',
    configured: true,
    status: 'active',
    source: 'runner',
    used_bytes: Math.round(38.2 * gib),
    quota_bytes: 100 * gib,
    available_bytes: Math.round(61.8 * gib),
    usedGB: 38.2,
    totalGB: 100.0,
    percentage: 38.2,
    usage_pct: 38.2,
    updated_at: isoAgo(nowMs, 5 * 60_000),
  };
}

export function buildNotificationFixtures(populated = true, nowMs = DEFAULT_NOW_MS) {
  if (!populated) {
    return { channels: [], rules: [], recent: [] };
  }
  return {
    // The server's shape: everything lives in `config`, and secrets come back masked.
    channels: [
      {
        id: 1,
        name: 'On-Call Telegram Bot',
        type: 'telegram',
        config: { bot_token: NOTIFICATION_SECRET_MASK, chat_id: '-100555014821' },
        enabled: true,
        created_at: '2026-11-11 09:00:00',
        pending_deliveries: 0,
        last_delivery: null,
      },
      {
        id: 2,
        name: 'Ops Discord (#atlas-alerts)',
        type: 'discord',
        config: { webhook_url: NOTIFICATION_SECRET_MASK },
        enabled: true,
        created_at: '2026-11-12 09:00:00',
        pending_deliveries: 0,
        last_delivery: null,
      },
      {
        id: 3,
        name: 'Gotify Homelab Push',
        type: 'gotify',
        config: { webhook_url: NOTIFICATION_SECRET_MASK, token: NOTIFICATION_SECRET_MASK },
        enabled: false,
        created_at: '2026-11-13 09:00:00',
        pending_deliveries: 0,
        last_delivery: null,
      },
      {
        id: 4,
        name: 'Ops Email Relay',
        type: 'email',
        config: { webhook_url: NOTIFICATION_SECRET_MASK },
        enabled: true,
        created_at: '2026-11-14 09:00:00',
        pending_deliveries: 0,
        last_delivery: null,
      },
    ],
    rules: [
      {
        id: 11,
        name: 'Core service health guard',
        condition_type: 'service_down',
        condition_value: 'aetherflow-api',
        level: 'critical',
        enabled: true,
      },
      {
        id: 12,
        name: 'High CPU alert',
        condition_type: 'cpu_usage',
        condition_value: '85',
        level: 'warning',
        enabled: true,
      },
      {
        id: 13,
        name: 'Disk headroom watch',
        condition_type: 'disk_usage',
        condition_value: '90',
        level: 'info',
        enabled: false,
      },
    ],
    recent: [
      {
        id: 101,
        created_at: isoAgo(nowMs, 12 * 60_000),
        title: 'Backup verified',
        message: 'Scheduled snapshot aetherflow_backup_20261203_030000.sqlite passed SHA-256 verification.',
        level: 'info',
        read: true,
      },
      {
        id: 102,
        created_at: isoAgo(nowMs, 95 * 60_000),
        title: 'Release available',
        message: 'AetherFlow v4.1.0 is ready to install on the stable release channel.',
        level: 'warning',
        read: false,
      },
      {
        id: 103,
        created_at: isoAgo(nowMs, 5 * 3600_000),
        title: 'Transcode queue spike',
        message: 'NVENC queue depth exceeded 4 concurrent jobs on atlas.example.com.',
        level: 'critical',
        read: false,
      },
    ],
  };
}

export function buildMetadataFixtures(populated = true, nowMs = DEFAULT_NOW_MS) {
  const results = populated
    ? [
        {
          filename: 'Interstellar Horizon (2025).mkv',
          title: 'Interstellar Horizon',
          year: '2025',
          language: 'en',
          quality: '2160p HDR',
          enriched_at: isoAgo(nowMs, 42 * 60_000),
        },
        {
          filename: 'Harbor Lights (2023).mkv',
          title: 'Harbor Lights',
          year: '2023',
          language: 'en',
          quality: '1080p',
          enriched_at: isoAgo(nowMs, 3 * 3600_000),
        },
        {
          filename: 'Glass Archive (2024).mkv',
          title: 'Glass Archive',
          year: '2024',
          language: 'fr',
          quality: '1080p',
          enriched_at: isoAgo(nowMs, 18 * 3600_000),
        },
      ]
    : [];
  return {
    status: {
      scanning: false,
      done: results.length,
      total: results.length,
      progress: results.length > 0 ? 100 : 0,
    } as { scanning: boolean; done: number; total: number; progress: number; error?: string },
    results,
    fsDirectories: {
      '/': ['mnt', 'srv', 'var'],
      '/mnt': ['media', 'backups', 'nvme-cache'],
      '/mnt/media': ['movies', 'music', 'shows', 'photos'],
    } as Record<string, string[]>,
  };
}

function fulfillJson(route: Route, payload: unknown, status = 200) {
  return route.fulfill({
    status,
    contentType: 'application/json',
    body: JSON.stringify(payload),
  });
}

/**
 * Installs rich Settings API route overrides on top of `installAetherFlowMocks`
 * (or a standalone capture harness). Register AFTER `installAetherFlowMocks` so
 * LIFO precedence overrides `/session` without breaking `/auth/sessions`.
 *
 * `refusedPeerRequests` collects every linked-server request the settings grant
 * did not allow (`METHOD /path`); each was answered with 403.
 */
export async function installSettingsRichRoutes(
  page: Page,
  options: SettingsFixtureOptions = {},
) {
  const role = options.role ?? 'admin';
  const updateState = options.updateState ?? 'available';
  const backupState = options.backupState ?? 'populated';
  const nowMs = options.nowMs ?? DEFAULT_NOW_MS;

  const user = buildSettingsUser({
    role,
    totpEnabled: options.totpEnabled ?? true,
    hasAvatar: options.hasAvatar ?? true,
    nowMs,
  });
  let settings = buildSettingsPayload({ role });
  const providerStatus = buildSettingsAiProviderStatus(nowMs);
  const catalog = buildSettingsAiCatalog({ includeAdmin: role === 'admin' });
  const updateCheck = buildUpdateCheckPayload(updateState, nowMs);
  const updateStatus = buildUpdateStatusPayload(updateState);
  const backups = buildBackupsFixtures(backupState, nowMs);
  const oidcProvider = buildOidcProviderPayload();
  const oidcClients = buildOidcClientsPayload(options.oidcWithApps ?? true);
  const totpSetup = buildTotpSetupPayload();
  const sessions = buildSessionsPayload(nowMs);
  const quota = buildPersonalQuotaPayload(nowMs);
  const notifications = buildNotificationFixtures(options.notificationsPopulated ?? true, nowMs);
  const metadata = buildMetadataFixtures(options.metadataPopulated ?? true, nowMs);
  if (options.metadataError) {
    metadata.status = {
      scanning: false, done: 41, total: 128, progress: 32,
      error: 'Scan stopped: permission denied while reading /mnt/media/movies/Restricted Collection',
    };
  }

  // Session (exact end match so `/api/v1/auth/sessions` is not swallowed).
  await page.route(/\/api(\/v1)?(\/auth)?\/session(?:\?.*)?$/, (route) =>
    fulfillJson(route, user),
  );
  await page.route(/\/api(\/v1)?\/auth\/me(?:\?.*)?$/, (route) =>
    fulfillJson(route, user),
  );

  // Settings GET/PUT
  await page.route(/\/api(\/v1)?(\/(auth|admin))?\/settings(?:\?.*)?$/, (route) => {
    if (route.request().method() === 'PUT') {
      const body = (route.request().postDataJSON() ?? {}) as Record<string, unknown>;
      settings = { ...settings, ...body, revision: (settings.revision ?? 1) + 1 };
      return fulfillJson(route, {
        message: 'Settings saved successfully',
        revision: settings.revision,
        data: { revision: settings.revision },
      });
    }
    return fulfillJson(route, settings);
  });

  // FlowAI catalog, CLI status, and test endpoint
  await page.route(/\/api\/v1\/auth\/ai\/catalog(?:\?.*)?$/, (route) =>
    fulfillJson(route, catalog),
  );
  await page.route(/\/api\/v1\/admin\/ai\/providers\/status(?:\?.*)?$/, (route) =>
    fulfillJson(route, providerStatus),
  );
  await page.route(/\/api\/v1\/admin\/settings\/test-ai(?:\?.*)?$/, (route) => {
    const body = (route.request().postDataJSON() ?? {}) as Record<string, unknown>;
    const provider = typeof body.provider === 'string' ? body.provider : 'provider';
    return fulfillJson(route, { message: `${provider} connection successful` });
  });

  // Updates + runner availability
  await page.route(/\/api\/v1\/admin\/network\/status(?:\?.*)?$/, (route) =>
    fulfillJson(route, { platform: 'linux', runner_available: true }),
  );
  await page.route(/\/api(\/v1)?(\/(auth|admin))?\/system\/update\/check(?:\?.*)?$/, (route) =>
    options.updatesTransportError
      ? fulfillJson(route, { code: 'UPDATE_CHECK_FAILED', message: 'The release service did not answer.' }, 502)
      : fulfillJson(route, updateCheck),
  );
  await page.route(/\/api(\/v1)?(\/(auth|admin))?\/system\/update\/status(?:\?.*)?$/, (route) =>
    options.updatesStatusTransportError
      ? fulfillJson(
          route,
          { code: 'UPDATE_STATUS_FAILED', message: 'The updater status service did not answer.' },
          502,
        )
      : fulfillJson(route, updateStatus),
  );
  await page.route(/\/api(\/v1)?\/auth\/ready(?:\?.*)?$/, (route) =>
    fulfillJson(route, { service: 'aetherflow-api', status: 'ready', database: 'ok' }),
  );

  // Notifications
  await page.route(/\/api(\/v1)?(\/auth)?\/notifications(?:\?.*)?$/, (route) =>
    fulfillJson(route, notifications.recent),
  );
  await page.route(/\/api\/v1\/admin\/notifications\/channels(?:\?.*)?$/, (route) =>
    fulfillJson(route, { channels: notifications.channels }),
  );
  await page.route(/\/api\/v1\/admin\/notifications\/rules(?:\?.*)?$/, (route) =>
    fulfillJson(route, { rules: notifications.rules }),
  );
  // Like `update_notification_rule`, every field is optional: only the ones sent change.
  await page.route(/\/api\/v1\/admin\/notifications\/rules\/\d+(?:\?.*)?$/, (route) => {
    if (route.request().method() !== 'PUT') return route.fallback();
    const id = Number(new URL(route.request().url()).pathname.split('/').pop());
    const rule = notifications.rules.find((item) => item.id === id);
    if (!rule) return fulfillJson(route, { code: 'NOT_FOUND', message: 'Rule not found' }, 404);
    const body = (route.request().postDataJSON() ?? {}) as Partial<typeof rule>;
    if (Object.keys(body).length === 0) {
      return fulfillJson(route, { code: 'BAD_REQUEST', message: 'No fields to update' }, 400);
    }
    Object.assign(rule, body, { id });
    return fulfillJson(route, { message: 'Rule updated', rule });
  });

  // Backups
  await page.route(/\/api\/v1\/admin\/backup\/list(?:\?.*)?$/, (route) =>
    fulfillJson(route, backups.list),
  );
  await page.route(/\/api\/v1\/admin\/backup\/overview(?:\?.*)?$/, (route) =>
    fulfillJson(route, backups.overview),
  );
  await page.route(/\/api\/v1\/admin\/ai\/backup\/optimal-window(?:\?.*)?$/, (route) =>
    fulfillJson(route, backups.optimalWindow),
  );

  // OIDC
  await page.route(/\/api\/v1\/admin\/oidc\/provider(?:\?.*)?$/, (route) =>
    fulfillJson(route, oidcProvider),
  );
  await page.route(/\/api\/v1\/admin\/oidc\/google(?:\?.*)?$/, (route) => {
    const method = route.request().method();
    if (method === 'PUT') {
      const body = (route.request().postDataJSON() ?? {}) as {
        clientId?: string;
        clientSecret?: string;
        redirectUri?: string;
        allowedEmails?: string;
        allowedDomains?: string;
      };
      const hasReplacement = typeof body.clientSecret === 'string' && body.clientSecret.length > 0;
      const keepExisting =
        !hasReplacement &&
        oidcProvider.googleLogin.source === 'database' &&
        oidcProvider.googleLogin.hasClientSecret;
      if (!hasReplacement && !keepExisting) {
        return fulfillJson(
          route,
          {
            code: 'GOOGLE_SECRET_REQUIRED',
            message: 'Google client secret is required when none is saved',
          },
          400,
        );
      }
      const normalizeList = (raw?: string) =>
        (raw ?? '')
          .split(/[\s,]+/)
          .map((item) => item.trim().toLowerCase())
          .filter(Boolean)
          .join(', ');
      oidcProvider.googleLogin = {
        configured: true,
        source: 'database',
        redirectUri: typeof body.redirectUri === 'string' ? body.redirectUri : '',
        clientId: typeof body.clientId === 'string' ? body.clientId.trim() : '',
        hasClientSecret: true,
        allowedEmails: normalizeList(body.allowedEmails),
        allowedDomains: normalizeList(body.allowedDomains),
        envConfigured: oidcProvider.googleLogin.envConfigured,
      };
      return fulfillJson(route, { googleLogin: oidcProvider.googleLogin });
    }
    if (method === 'DELETE') {
      oidcProvider.googleLogin = {
        configured: false,
        source: 'none',
        redirectUri: null,
        clientId: '',
        hasClientSecret: false,
        allowedEmails: '',
        allowedDomains: '',
        envConfigured: false,
      };
      return fulfillJson(route, { googleLogin: oidcProvider.googleLogin });
    }
    return route.fallback();
  });
  await page.route(/\/api\/v1\/admin\/oidc\/clients\/[^/]+\/rotate-secret(?:\?.*)?$/, (route) => {
    const id = new URL(route.request().url()).pathname.split('/').slice(-2)[0] || 'grafana-7d2c1f';
    return fulfillJson(route, buildOidcRotateSecretPayload(id));
  });
  await page.route(/\/api\/v1\/admin\/oidc\/clients(?:\?.*)?$/, (route) => {
    if (route.request().method() === 'POST') {
      const body = (route.request().postDataJSON() ?? {}) as Record<string, unknown>;
      return fulfillJson(
        route,
        {
          client_id: 'grafana-7d2c1f',
          client_secret: 'afs_9Qe2vMockOneTimeSecretk7Lw',
          ...body,
        },
        201,
      );
    }
    return fulfillJson(route, oidcClients);
  });

  // Security & 2FA
  await page.route(/\/api\/v1\/auth\/sessions(?:\?.*)?$/, (route) =>
    fulfillJson(route, sessions),
  );
  await page.route(/\/api\/v1\/auth\/user\/quota(?:\?.*)?$/, (route) =>
    fulfillJson(route, quota),
  );
  await page.route(/\/api\/v1\/auth\/user\/2fa\/setup(?:\?.*)?$/, (route) =>
    fulfillJson(route, totpSetup),
  );

  // Metadata
  await page.route(/\/api\/v1\/admin\/ai\/metadata\/status(?:\?.*)?$/, (route) =>
    fulfillJson(route, metadata.status),
  );
  await page.route(/\/api\/v1\/admin\/ai\/metadata\/results(?:\?.*)?$/, (route) =>
    fulfillJson(route, metadata.results),
  );
  await page.route(/\/api\/v1\/auth\/fs(?:\?.*)?$/, (route) => {
    const reqPath = new URL(route.request().url()).searchParams.get('path') || '/';
    const dirs = metadata.fsDirectories[reqPath] ?? [];
    return fulfillJson(route, {
      path: reqPath,
      directories: dirs,
      entries: dirs.map((name) => ({ name, is_dir: true })),
    });
  });

  const refusedPeerRequests: string[] = [];
  if (options.remotePeer) {
    await installSettingsPeerRoutes(page, options.remotePeer.settingsAccess, nowMs, {
      settings: () => settings,
      saveSettings: (body) => {
        settings = { ...settings, ...body, revision: (settings.revision ?? 1) + 1 };
        return settings.revision;
      },
      updateCheck,
      updateStatus,
      refused: refusedPeerRequests,
    });
  }
  return { refusedPeerRequests };
}

/** One linked server that can be selected, and the few reads Settings makes through it. */
async function installSettingsPeerRoutes(
  page: Page,
  settingsAccess: 'none' | 'read' | 'write',
  nowMs: number,
  server: {
    /** Read on each request, so a save is visible to the next read. */
    settings: () => unknown;
    saveSettings: (body: Record<string, unknown>) => number;
    updateCheck: unknown;
    updateStatus: unknown;
    refused: string[];
  },
) {
  const at = isoAgo(nowMs, 60_000);
  const capabilities = ['links', 'grants', 'proxy.http.v1', 'proxy.ws.logs.v1', 'proxy.ws.telemetry.v1'];
  const peer = {
    id: SETTINGS_PEER_ID,
    name: SETTINGS_PEER_NAME,
    wg_pubkey: Buffer.alloc(32, 9).toString('base64'),
    tunnel_ip: '10.231.0.21',
    endpoint: '192.0.2.21',
    wg_port: 51821,
    state: 'active',
    peer_version: '4.0.5',
    peer_protocol: 1,
    capabilities,
    compatibility: 'compatible',
    missing_capabilities: [],
    rtt_ms: 9,
    high_latency: false,
    last_ok_at: at,
    last_error: null,
    consecutive_failures: 0,
    pending_attempt_id: null,
    pending_expires_at: null,
    created_at: at,
    updated_at: at,
    grants: {
      inbound: null,
      outbound: {
        id: 'grant-atlas-lab',
        run_as_user_id: 1,
        access: {
          services: 'read', marketplace: 'read', settings: settingsAccess, files: 'read',
          users: 'none', network: 'read', updates: 'read', transcoding: 'none',
        },
        created_by: 'admin',
        created_at: at,
      },
    },
    exports: [],
    mounts: [],
    transcode_worker: null,
  };
  await page.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, (route) =>
    fulfillJson(route, {
      identity: null,
      local_protocol_version: 1,
      peer_protocol: 1,
      local_capabilities: capabilities,
      capabilities,
      rtt_warn_ms: 120,
      peers: [peer],
      pairing_windows: [],
      pairing_attempts: [],
      detected_endpoints: [],
    }),
  );
  // The linked server's event stream, so the shell stays connected after switching.
  await page.routeWebSocket(new RegExp(`/api/v1/peers/${SETTINGS_PEER_ID}/auth/ws(?:\\?|$)`), (socket) => {
    socket.onMessage((message) => {
      if (/"type"\s*:\s*"ping"/i.test(String(message))) socket.send(JSON.stringify({ type: 'PONG' }));
    });
  });
  await page.route(new RegExp(`/api/v1/peers/${SETTINGS_PEER_ID}/`), (route) => {
    const path = new URL(route.request().url()).pathname;
    const method = route.request().method();
    const proxied = path.slice(path.indexOf(SETTINGS_PEER_ID) + SETTINGS_PEER_ID.length);
    const write = method !== 'GET' && method !== 'HEAD';
    if (
      PEER_SETTINGS_PATH.test(proxied) &&
      (settingsAccess === 'none' || (write && settingsAccess === 'read'))
    ) {
      server.refused.push(`${method} ${proxied}`);
      return fulfillJson(route, { code: 'PEER_SCOPE_DENIED', message: 'No settings grant for this server' }, 403);
    }
    if (path.endsWith('/auth/ws/ticket')) return fulfillJson(route, { ticket: 'mock-ws-ticket-peer' });
    if (path.endsWith('/admin/settings') && method === 'PUT') {
      const revision = server.saveSettings((route.request().postDataJSON() ?? {}) as Record<string, unknown>);
      return fulfillJson(route, { message: 'Settings saved successfully', revision, data: { revision } });
    }
    if (path.endsWith('/auth/settings') || path.endsWith('/admin/settings')) {
      return fulfillJson(route, server.settings());
    }
    if (path.endsWith('/auth/system/update/check')) return fulfillJson(route, server.updateCheck);
    if (path.endsWith('/auth/system/update/status')) return fulfillJson(route, server.updateStatus);
    if (path.endsWith('/admin/network/status')) {
      return fulfillJson(route, { platform: 'linux', runner_available: true });
    }
    if (path.endsWith('/auth/notifications')) return fulfillJson(route, []);
    if (path.endsWith('/admin/notifications/channels')) return fulfillJson(route, { channels: [] });
    if (path.endsWith('/admin/notifications/rules')) return fulfillJson(route, { rules: [] });
    if (proxied === '/admin/oidc/google') {
      return fulfillJson(
        route,
        {
          code: 'PEER_FORBIDDEN',
          message: 'Google sign-in configuration is local-only and cannot be changed through a peer link',
        },
        403,
      );
    }
    if (proxied === '/admin/oidc/provider') return fulfillJson(route, buildOidcProviderPayload());
    if (proxied === '/admin/oidc/clients') return fulfillJson(route, { clients: [] });
    return fulfillJson(route, {});
  });
}
