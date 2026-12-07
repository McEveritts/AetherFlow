import { Page, Route } from '@playwright/test';

type UserRole = 'admin' | 'user';

interface MockOptions {
  authenticated?: boolean;
  setupRequired?: boolean;
  userRole?: UserRole;
  enableWS?: boolean;
  preserveStorage?: boolean;
}

interface MockApp {
  id: string;
  name: string;
  desc: string;
  hits: number;
  category: string;
  status: string;
  progress: number;
  installed_version?: string;
  latest_version?: string;
  update_available: boolean;
  inventory_known: boolean;
  inventory_authenticated: boolean;
  update_url?: string;
  log_line?: string;
  started_at?: string;
}

function buildUser(role: UserRole) {
  return {
    id: 1,
    username: 'admin',
    email: 'admin@example.com',
    avatar_url: '',
    role,
    is_oauth: false,
  };
}

function buildMarketplaceApps(): MockApp[] {
  return [
    {
      id: 'sonarr',
      name: 'Sonarr',
      desc: 'TV automation for the AetherFlow control plane.',
      hits: 12400,
      category: 'Media',
      status: 'installed',
      progress: 0,
      installed_version: '4.0.0',
      latest_version: '4.0.1',
      update_available: true,
      inventory_known: true,
      inventory_authenticated: true,
      update_url: 'https://github.com/Sonarr/Sonarr/releases',
    },
    {
      id: 'bazarr',
      name: 'Bazarr',
      desc: 'Subtitle sync and discovery for Plex and Jellyfin libraries.',
      hits: 8400,
      category: 'Media',
      status: 'available',
      progress: 0,
      update_available: false,
      inventory_known: true,
      inventory_authenticated: true,
    },
    {
      id: 'grafana',
      name: 'Grafana',
      desc: 'Operational dashboards for the AetherFlow substrate.',
      hits: 9200,
      category: 'Observability',
      status: 'installed',
      progress: 0,
      installed_version: '11.0.0',
      latest_version: '11.0.0',
      update_available: false,
      inventory_known: true,
      inventory_authenticated: true,
    },
  ];
}

const CLI_LOGIN: Record<string, string> = {
  'claude-cli': 'claude auth login',
  'codex-cli': 'codex login',
  'gemini-acp': 'gemini',
};

/** `GET /api/v1/admin/ai/providers/status` on a host with only Claude Code installed. */
export function aiProviderStatus() {
  const home = '/var/lib/aetherflow/ai-cli';
  return {
    runAs: { user: 'aetherflow', home },
    providers: Object.entries(CLI_LOGIN).map(([id, command]) => {
      const installed = id === 'claude-cli';
      return {
        id,
        kind: 'cli',
        enabled: false,
        installed,
        binary: installed ? '/usr/local/bin/claude' : null,
        version: installed ? '2.1.332' : null,
        auth: { state: installed ? 'logged_in' : 'unknown', method: installed ? 'subscription' : null, account: null },
        loginCommand: `sudo -u aetherflow env HOME=${home} ${command}`,
        models: [],
        error: null,
        sandbox: 'enforced',
        checkedAt: '2026-11-30T12:00:00Z',
      };
    }),
  };
}

interface MockCatalogProvider {
  id: string;
  kind: 'cloud' | 'local' | 'cli';
  models: string[];
  selectable?: boolean;
}

/** `GET /api/v1/auth/ai/catalog`. The first model of each provider is its default. */
export function aiCatalog(providers: MockCatalogProvider[], defaultProvider = providers[0]?.id ?? '') {
  return {
    defaultProvider,
    defaultModel: providers.find((provider) => provider.id === defaultProvider)?.models[0] ?? '',
    providers: providers.map(({ id, kind, models, selectable = true }) => ({
      id,
      kind,
      configured: selectable,
      source: selectable ? (kind === 'cloud' ? 'key' : kind === 'local' ? 'endpoint' : 'cli') : 'none',
      enabled: selectable,
      selectable,
      models: models.map((model, index) => ({
        id: model,
        label: model,
        default: index === 0,
        legacy: false,
        discovered: kind === 'local',
      })),
    })),
  };
}

function json(route: Route, payload: unknown, status = 200) {
  return route.fulfill({
    status,
    contentType: 'application/json',
    body: JSON.stringify(payload),
  });
}

export async function installAetherFlowMocks(page: Page, options: MockOptions = {}) {
  const state = {
    authenticated: options.authenticated ?? true,
    setupRequired: options.setupRequired ?? false,
    userRole: options.userRole ?? 'admin',
    apps: buildMarketplaceApps(),
    installPolls: 0,
  };

  await page.addInitScript((options) => {
    if (!options.enableWS) {
      (window as Window & { __AF_DISABLE_WS__?: boolean }).__AF_DISABLE_WS__ = true;
    }
    if (!options.preserveStorage) {
      window.localStorage.clear();
      window.sessionStorage.clear();
    }
  }, { enableWS: options.enableWS, preserveStorage: options.preserveStorage });

  await page.route(/\/api(\/v1)?(\/public)?\/csrf-token/, async (route: Route) => {
    await json(route, { csrf_token: 'mock-csrf-token' });
  });

  await page.route(/\/api(\/v1)?(\/public)?\/auth\/setup\/check/, async (route: Route) => {
    await json(route, { setupRequired: state.setupRequired, googleLoginAvailable: false });
  });

  await page.route(/\/api(\/v1)?(\/auth)?\/session/, async (route: Route) => {
    if (!state.authenticated) {
      await json(route, { error: 'Unauthorized' }, 401);
      return;
    }
    await json(route, buildUser(state.userRole));
  });

  await page.route(/\/api(\/v1)?(\/public)?\/auth\/login/, async (route: Route) => {
    state.authenticated = true;
    await json(route, { message: 'Login successful', user: buildUser(state.userRole) });
  });

  await page.route(/\/api(\/v1)?(\/public)?\/auth\/setup$/, async (route: Route) => {
    state.authenticated = true;
    state.setupRequired = false;
    await json(route, { message: 'Admin account created', username: 'admin' });
  });

  await page.route(/\/api(\/v1)?(\/auth)?\/logout/, async (route: Route) => {
    state.authenticated = false;
    await json(route, { message: 'Logged out' });
  });

  // Like the API, a save that names an older revision is refused.
  let settingsRevision = 1;
  await page.route(/\/api(\/v1)?(\/(auth|admin))?\/settings/, async (route: Route) => {
    const method = route.request().method();
    if (method === 'PUT') {
      const { revision } = (route.request().postDataJSON() ?? {}) as { revision?: number };
      if (revision !== undefined && revision !== settingsRevision) {
        await json(route, { code: 'SETTINGS_CHANGED', message: 'Settings changed after they were loaded' }, 409);
        return;
      }
      settingsRevision += 1;
      await json(route, { message: 'Settings saved successfully', revision: settingsRevision, data: { revision: settingsRevision } });
      return;
    }
    await json(route, {
      revision: settingsRevision,
      aiModel: 'gemini-4-neon',
      systemPrompt: 'You are FlowAI.',
      language: 'en',
      timezone: 'UTC',
      updateChannel: 'stable',
      defaultDashboard: 'overview',
      setupCompleted: true,
      geminiApiKey: '',
      aiProvider: '',
      claudeCliEnabled: false,
      codexCliEnabled: false,
      geminiAcpEnabled: false,
      geminiAcpAgent: 'gemini',
    });
  });

  // Specs that need a live catalog register their own (see `aiCatalog`). The
  // default is a server without the route, so the UI builds one from settings.
  await page.route(/\/api\/v1\/auth\/ai\/catalog(?:\?.*)?$/, async (route: Route) => {
    await json(route, { message: 'Not found' }, 404);
  });

  await page.route(/\/api\/v1\/admin\/ai\/providers\/status(?:\?.*)?$/, async (route: Route) => {
    await json(route, aiProviderStatus());
  });

  // Registered after the settings route, whose pattern also matches this path.
  await page.route(/\/api\/v1\/admin\/settings\/test-ai$/, async (route: Route) => {
    const body = route.request().postDataJSON() as Record<string, unknown>;
    const provider = typeof body.provider === 'string' ? body.provider : '';
    if (provider in CLI_LOGIN) {
      // Mirrors the API: the draft switch arrives as `<provider>_enabled` in snake_case.
      if (body[`${provider.replace('-', '_')}_enabled`] !== true) {
        await json(route, { code: 'AI_PROVIDER_DISABLED', message: 'The provider is disabled' }, 409);
        return;
      }
      if (provider !== 'claude-cli') {
        await json(route, { code: 'AI_CLI_NOT_INSTALLED', message: 'The CLI is not installed' }, 424);
        return;
      }
    }
    await json(route, { message: `${provider} connection successful` });
  });

  await page.route(/\/api(\/v1)?(\/auth)?\/system\/metrics(\/history)?/, async (route: Route) => {
    const parsedUrl = new URL(route.request().url());
    if (parsedUrl.pathname.endsWith('/history')) {
      if (parsedUrl.searchParams.get('aggregate') === 'daily_transfer') {
        await json(route, {
          days: [],
          counter_resets: 0,
          invalid_samples: 0,
          conflicting_samples: 0,
          duplicate_samples: 0,
        });
        return;
      }
      await json(route, { points: [] });
      return;
    }
    await json(route, {
      cpu_usage: 18.2,
      memory: { used: 12, total: 64 },
      network: { down: '12.3MB/s', up: '1.4MB/s' },
      disk_io: { read_bytes_sec: 1048576, write_bytes_sec: 524288 },
      disks: [{ mount_point: '/', used_pct: 51.4 }],
    });
  });

  await page.route(/\/api(\/v1)?(\/auth)?\/system\/hardware/, async (route: Route) => {
    await json(route, {
      cpu: { model: 'AMD EPYC 7543' },
      memory: { total_gb: 64 },
      storage: [{ model: 'NVMe Array' }],
    });
  });

  // Overview reads this as soon as its admin widgets mount. Keep the contract
  // inside the authenticated mock session instead of falling through to the
  // isolated live server, whose unrelated cookies correctly return 401.
  await page.route(/\/api\/v1\/admin\/ai\/predictions(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, {});
  });

  await page.route(/\/api\/v1\/admin\/ai\/predictions\/history(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, []);
  });

  // StreamingTab mounts a live dashboard resource and 5s poll immediately, and
  // CanonicalHistory mounts HistoryAnalytics (patterns + drilldown) as soon as
  // a snapshot loads. Keep them inside the mocked session instead of falling
  // through to the isolated live server, whose unrelated cookies return 401 and
  // trigger session-expiry logout once >10s have elapsed since auth.
  await page.route(/\/api\/v1\/auth\/streaming\/dashboard(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, { servers: [], activeSessions: [], liveSummary: {}, analytics: {} });
  });

  await page.route(/\/api\/v1\/auth\/streaming\/patterns(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, { activity: { timeseries: [] }, concurrency: { buckets: [] } });
  });

  await page.route(/\/api\/v1\/auth\/streaming\/drilldown(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, { cohortDistinctPlays: 0, cohortDistinctUsers: 0, cohortDistinctItems: 0 });
  });

  // SettingsTab mounts SystemUpdates immediately on the default General subtab,
  // and NetworkTab mounts ExternalAccessSettings (polling ingress configs and
  // admin services every 15s). Keep them inside the mocked session so they
  // cannot fall through to the isolated live server, get HTTP 401, and trigger
  // session-expiry revalidation or logout.
  await page.route(/\/api\/v1\/admin\/network\/status(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, { platform: 'linux', runner_available: false });
  });

  await page.route(/\/api\/v1\/admin\/network\/outline\/status(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, {
      installed: false,
      service_state: 'not_installed',
      configured: false,
      server: null,
      key_count: null,
      transfer_30d_bytes: null,
    });
  });

  await page.route(/\/api\/v1\/admin\/network\/outline\/keys(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, { keys: [] });
  });

  await page.route(/\/api\/v1\/admin\/ingress\/configs(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, { configs: [] });
  });

  await page.route(/\/api\/v1\/admin\/services(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, []);
  });

  await page.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, {
      identity: null,
      peer_protocol: 1,
      capabilities: ['links'],
      rtt_warn_ms: 120,
      peers: [],
      pairing_windows: [],
      pairing_attempts: [],
      detected_endpoints: [],
    });
  });

  await page.route(/\/api\/v1\/admin\/peers\/transcode(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, {
      enabled: false,
      worker_service_enabled: false,
      worker_service_active: false,
      dispatcher_active: false,
      dispatcher_socket: '/run/aetherflow/transcode.sock',
      shim_installed: false,
      shim_path: '/usr/local/lib/aetherflow/bin/af-transcode',
      jellyfin_dropin_enabled: false,
      jellyfin_reported_ffmpeg: null,
      local: {
        server_name: 'aetherflow',
        ffmpeg_version: null,
        package_name: null,
        package_version: null,
        encoders: [],
        render_nodes: [],
        primary_render_node: null,
        transcoding_temp_path: null,
        tmp_dir: null,
      },
      workers: [],
      recent_jobs: [],
    });
  });

  await page.route(/\/api(\/v1)?(\/(auth|admin))?\/system\/update\/(check|status)/, async (route: Route) => {
    if (new URL(route.request().url()).pathname.endsWith('/status')) {
      await json(route, { state: 'idle', phase: '', operationId: '', error: '' });
      return;
    }
    await json(route, {
      updateAvailable: true,
      currentVersion: 'v3.1.0',
      latestVersion: 'v3.1.1',
      message: 'Patch release available',
      url: 'https://github.com/McEveritts/AetherFlow/releases/tag/v3.1.1',
    });
  });

  await page.route(/\/api(\/v1)?(\/admin)?\/system\/update\/run/, async (route: Route) => {
    await json(route, { message: 'Update sequence initiated.' });
  });

  await page.route(/\/api(\/v1)?(\/auth)?\/services/, async (route: Route) => {
    await json(route, {
      'aetherflow-api': { status: 'running', version: '3.1.0', uptime: '4d', managed_by: 'pm2', process: 'aetherflow-api' },
      'aetherflow-frontend': { status: 'running', version: '3.1.0', uptime: '4d', managed_by: 'pm2', process: 'aetherflow-frontend' },
      sonarr: { status: 'running', version: '4.0.0', uptime: '10h', managed_by: 'systemd', process: 'sonarr' },
    });
  });

  await page.route(/\/api(\/v1)?(\/auth)?\/system\/topology/, async (route: Route) => {
    await json(route, { nodes: [], edges: [] });
  });

  await page.route(/\/api(\/v1)?(\/auth)?\/notifications/, async (route: Route) => {
    await json(route, []);
  });

  await page.route(/\/api(\/v1)?\/admin\/notifications\/(channels|rules)$/, async (route: Route) => {
    if (route.request().method() !== 'GET') return route.continue();
    const collection = new URL(route.request().url()).pathname.split('/').at(-1)!;
    await json(route, { [collection]: [] });
  });

  await page.route(/\/api(\/v1)?(\/admin)?\/actions\/pending/, async (route: Route) => {
    await json(route, { count: 0, actions: [] });
  });

  await page.route(/\/api(\/v1)?(\/auth)?\/plugins/, async (route: Route) => {
    await json(route, []);
  });

  await page.route(/\/api(\/v1)?(\/(public|auth|admin))?\/marketplace/, async (route: Route) => {
    const installing = state.apps.find((app) => app.status === 'installing');
    if (installing) {
      state.installPolls += 1;
      if (state.installPolls >= 3) {
        installing.status = 'installed';
        installing.progress = 100;
        installing.installed_version = '1.1.0';
        installing.latest_version = '1.1.0';
        installing.update_available = false;
        delete installing.log_line;
      } else {
        installing.progress = state.installPolls === 1 ? 34 : 78;
        installing.log_line = state.installPolls === 1 ? 'Pulling package archive' : 'Applying runtime hooks';
        installing.started_at = '2026-03-15T12:00:00Z';
      }
    }
    await json(route, state.apps);
  });

  await page.route(/\/api(\/v1)?(\/(auth|admin))?\/packages\/[^/]+\/install/, async (route: Route) => {
    const packageID = new URL(route.request().url()).pathname.split('/').slice(-2)[0];
    const app = state.apps.find((candidate) => candidate.id === packageID);
    if (app) {
      app.status = 'installing';
      app.progress = 12;
      app.log_line = 'Preparing install plan';
      app.started_at = '2026-03-15T12:00:00Z';
      state.installPolls = 0;
    }
    await json(route, { message: 'Installation started successfully', package: packageID, status: 'installing' });
  });

  await page.route(/\/api(\/v1)?(\/(auth|admin))?\/packages\/[^/]+\/uninstall/, async (route: Route) => {
    const packageID = new URL(route.request().url()).pathname.split('/').slice(-2)[0];
    const app = state.apps.find((candidate) => candidate.id === packageID);
    if (app) {
      app.status = 'available';
      app.progress = 0;
      delete app.installed_version;
    }
    await json(route, { message: 'Uninstallation started successfully', package: packageID, status: 'uninstalling' });
  });

  await page.route(/\/api(\/v1)?(\/(auth|admin))?\/packages\/[^/]+\/progress/, async (route: Route) => {
    await json(route, { status: 'idle', progress: 0 });
  });

  // Settings → Backups & restore, Single sign-on, Security & 2FA, and Metadata read these as they mount.
  // Writes fall through so a spec has to say what each one returns.
  const settingsReads: Array<[RegExp, unknown]> = [
    [/\/api\/v1\/auth\/sessions(?:\?.*)?$/, { sessions: [] }],
    [/\/api\/v1\/auth\/user\/quota(?:\?.*)?$/, { configured: false, used_bytes: 0, quota_bytes: 0 }],
    [/\/api\/v1\/admin\/ai\/metadata\/results(?:\?.*)?$/, []],
    [/\/api\/v1\/admin\/ai\/metadata\/status(?:\?.*)?$/, { scanning: false, done: 0, total: 0, progress: 0 }],
    [/\/api\/v1\/admin\/backup\/list(?:\?.*)?$/, []],
    [/\/api\/v1\/admin\/backup\/overview(?:\?.*)?$/, {
      directory: '/var/lib/aetherflow/backups',
      retention: { maxBackups: 10, maxAgeDays: 7 },
      schedule: { mode: 'manual', optimalWindow: null, nextRunAt: null, lastRunAt: null, running: false },
      totals: { count: 0, bytes: 0 },
      latest: null,
      skipped: 0,
      restore: { steps: [], command: '' },
    }],
    [/\/api\/v1\/admin\/ai\/backup\/optimal-window(?:\?.*)?$/, { mode: 'manual', running: false }],
    [/\/api\/v1\/admin\/oidc\/clients(?:\?.*)?$/, { clients: [] }],
    [/\/api\/v1\/admin\/oidc\/provider(?:\?.*)?$/, {
      issuer: 'https://aetherflow.example.com',
      issuerUnavailableReason: null,
      discoveryUrl: 'https://aetherflow.example.com/.well-known/openid-configuration',
      authorizationEndpoint: 'https://aetherflow.example.com/oauth/authorize',
      tokenEndpoint: 'https://aetherflow.example.com/oauth/token',
      userinfoEndpoint: 'https://aetherflow.example.com/oauth/userinfo',
      jwksUri: 'https://aetherflow.example.com/oauth/jwks',
      revocationEndpoint: 'https://aetherflow.example.com/oauth/revoke',
      introspectionEndpoint: 'https://aetherflow.example.com/oauth/introspect',
      deviceAuthorizationEndpoint: 'https://aetherflow.example.com/oauth/device/code',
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
      },
    }],
  ];
  for (const [pattern, payload] of settingsReads) {
    await page.route(pattern, async (route: Route) => {
      if (route.request().method() !== 'GET') {
        await route.fallback();
        return;
      }
      await json(route, payload);
    });
  }

  let mcbrowserPrefs = {
    view: 'list',
    sort: 'name',
    direction: 'asc',
    show_hidden: false,
    single_click: false,
    natural_sort: true,
    redirect_after_copy_move: false,
    date_format: false,
    editor_theme: 'chrome',
    locale: 'en',
  };
  await page.route(/\/api\/v1\/auth\/mcbrowser\/preferences(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() === 'PUT') {
      const next = route.request().postDataJSON();
      if (next && typeof next === 'object') {
        mcbrowserPrefs = { ...mcbrowserPrefs, ...(next as Record<string, unknown>) };
      }
      await json(route, mcbrowserPrefs);
      return;
    }
    await json(route, mcbrowserPrefs);
  });
}

export interface MockOutlineKey {
  id: string;
  name: string;
  port: number;
  method: string;
  data_limit_bytes: number | null;
  transfer_30d_bytes: number | null;
}

export interface MockOutlineStatus {
  installed: boolean;
  service_state: string;
  configured: boolean;
  server: {
    name: string;
    server_id: string;
    version: string;
    created_at: string;
    hostname_for_access_keys: string;
    port_for_new_access_keys: number;
    metrics_enabled: boolean;
    access_key_data_limit_bytes: number | null;
  } | null;
  key_count: number | null;
  transfer_30d_bytes: number | null;
  error?: string;
}

export type OutlineFixtureState =
  | 'running'
  | 'single_key'
  | 'not_installed'
  | 'inactive'
  | 'unconfigured'
  | 'error';

export function makeSyntheticOutlineAccessUrl(id: string, name = ''): string {
  const fragment = encodeURIComponent(name.trim() || `Key ${id}`);
  return `ss://Y2hhY2hhMjAtaWV0Zi1wb2x5MTMwNTpleGFtcGxlLWRlbW8ta2V5-${encodeURIComponent(id)}@vpn.atlas.example.com:28442/?outline=1#${fragment}`;
}

export function buildOutlineFixtures(
  variant: OutlineFixtureState = 'running',
): { status: MockOutlineStatus; keys: MockOutlineKey[] } {
  const baseServer = {
    name: 'Atlas Outline',
    server_id: 'srv-outline-atlas-01',
    version: '1.12.3',
    created_at: '2026-01-15T10:30:00Z',
    hostname_for_access_keys: 'vpn.atlas.example.com',
    port_for_new_access_keys: 28442,
    metrics_enabled: false,
    access_key_data_limit_bytes: 50_000_000_000,
  };

  if (variant === 'not_installed') {
    return {
      status: {
        installed: false,
        service_state: 'not_installed',
        configured: false,
        server: null,
        key_count: null,
        transfer_30d_bytes: null,
      },
      keys: [],
    };
  }
  if (variant === 'inactive') {
    return {
      status: {
        installed: true,
        service_state: 'inactive',
        configured: true,
        server: null,
        key_count: null,
        transfer_30d_bytes: null,
      },
      keys: [],
    };
  }
  if (variant === 'unconfigured') {
    return {
      status: {
        installed: true,
        service_state: 'inactive',
        configured: false,
        server: null,
        key_count: null,
        transfer_30d_bytes: null,
      },
      keys: [],
    };
  }
  if (variant === 'error') {
    return {
      status: {
        installed: true,
        service_state: 'active',
        configured: true,
        server: null,
        key_count: null,
        transfer_30d_bytes: null,
        error: 'Outline management API is unreachable at 198.51.100.10:28441',
      },
      keys: [],
    };
  }
  if (variant === 'single_key') {
    const keys: MockOutlineKey[] = [
      {
        id: '0',
        name: 'alex-laptop',
        port: 28442,
        method: 'chacha20-ietf-poly1305',
        data_limit_bytes: 50_000_000_000,
        transfer_30d_bytes: 1_200_000_000,
      },
    ];
    return {
      status: {
        installed: true,
        service_state: 'active',
        configured: true,
        server: baseServer,
        key_count: 1,
        transfer_30d_bytes: 1_200_000_000,
      },
      keys,
    };
  }

  const keys: MockOutlineKey[] = [
    {
      id: '0',
      name: 'alex-laptop',
      port: 28442,
      method: 'chacha20-ietf-poly1305',
      data_limit_bytes: 50_000_000_000,
      transfer_30d_bytes: 46_200_000_000,
    },
    {
      id: '1',
      name: 'maya-phone',
      port: 28442,
      method: 'chacha20-ietf-poly1305',
      data_limit_bytes: 25_000_000_000,
      transfer_30d_bytes: 8_420_000_000,
    },
    {
      id: '2',
      name: 'studio-tablet',
      port: 28442,
      method: 'chacha20-ietf-poly1305',
      data_limit_bytes: null,
      transfer_30d_bytes: 3_150_000_000,
    },
    {
      id: '3',
      name: '',
      port: 28442,
      method: 'chacha20-ietf-poly1305',
      data_limit_bytes: null,
      transfer_30d_bytes: 0,
    },
  ];
  return {
    status: {
      installed: true,
      service_state: 'active',
      configured: true,
      server: baseServer,
      key_count: keys.length,
      transfer_30d_bytes: 57_770_000_000,
    },
    keys,
  };
}

export function buildRunnerUnavailableNetworkStatus(
  nowMs = Date.now(),
  errorDetail = 'connect /run/aetherflow/runner.sock: no such file or directory',
): Record<string, unknown> {
  const message = `Privileged VPN runner is unavailable: ${errorDetail}. Check aetherflow-runner in Services.`;
  return {
    platform: 'linux',
    runner_available: false,
    checked_at: new Date(nowMs).toISOString(),
    wireguard_available: false,
    tailscale_available: false,
    wireguard: {
      installed: false,
      state: 'error',
      error: message,
      interface: 'wg0',
      public_key: '',
      listen_port: '',
      address: [],
      peers: [],
      service_state: 'unknown',
      config_available: false,
    },
    tailscale: {
      installed: false,
      state: 'error',
      error: message,
      backend_state: 'Unknown',
      self: null,
      peers: [],
      health: [],
      advertised_routes: [],
      accept_routes: false,
      advertise_exit_node: false,
      exit_node: '',
      exit_node_allow_lan_access: false,
      magic_dns: false,
      route_approval: 'managed_in_admin_console',
      service_state: 'unknown',
    },
  };
}

export interface OutlineMockHttpError {
  status: number;
  code: string;
  message: string;
}

export interface OutlineMockRecorder {
  statusCalls: number;
  keysGetCalls: number;
  createdRequests: Array<Record<string, unknown>>;
  updatedRequests: Array<{ id: string; body: Record<string, unknown> }>;
  deletedIds: string[];
  revealedIds: string[];
  managerConfigCalls: number;
  keys: MockOutlineKey[];
  setStatus: (next: MockOutlineStatus) => void;
  setStatusHttpError: (error: OutlineMockHttpError | null) => void;
  setCreateWarning: (warning: string | null) => void;
  setCreateGate: (gate: (() => Promise<void>) | null) => void;
  setRevealGate: (gate: (() => Promise<void>) | null) => void;
  setKeysGetGate: (gate: (() => Promise<void>) | null) => void;
  setUpdateResponseOverride: (
    override:
      | ((
          id: string,
          body: Record<string, unknown>,
          current: MockOutlineKey,
        ) => { status?: number; payload: Record<string, unknown> })
      | null,
  ) => void;
}

export async function installOutlineMocks(
  page: Page,
  options: {
    variant?: OutlineFixtureState;
    status?: MockOutlineStatus;
    keys?: MockOutlineKey[];
    statusHttpError?: OutlineMockHttpError | null;
    createWarning?: string | null;
  } = {},
): Promise<OutlineMockRecorder> {
  const built = buildOutlineFixtures(options.variant ?? 'running');
  let currentStatus: MockOutlineStatus = options.status ?? built.status;
  let statusHttpError: OutlineMockHttpError | null = options.statusHttpError ?? null;
  let createWarning: string | null = options.createWarning ?? null;
  let createGate: (() => Promise<void>) | null = null;
  let revealGate: (() => Promise<void>) | null = null;
  let keysGetGate: (() => Promise<void>) | null = null;
  let updateResponseOverride:
    | ((
        id: string,
        body: Record<string, unknown>,
        current: MockOutlineKey,
      ) => { status?: number; payload: Record<string, unknown> })
    | null = null;
  const keys: MockOutlineKey[] = (options.keys ?? built.keys).map((key) => ({ ...key }));
  let nextId = keys.reduce(
    (max, key) => Math.max(max, Number.isFinite(Number(key.id)) ? Number(key.id) + 1 : 0),
    keys.length,
  );

  const recorder: OutlineMockRecorder = {
    statusCalls: 0,
    keysGetCalls: 0,
    createdRequests: [],
    updatedRequests: [],
    deletedIds: [],
    revealedIds: [],
    managerConfigCalls: 0,
    keys,
    setStatus: (next: MockOutlineStatus) => {
      currentStatus = next;
    },
    setStatusHttpError: (error: OutlineMockHttpError | null) => {
      statusHttpError = error;
    },
    setCreateWarning: (warning: string | null) => {
      createWarning = warning;
    },
    setCreateGate: (gate: (() => Promise<void>) | null) => {
      createGate = gate;
    },
    setRevealGate: (gate: (() => Promise<void>) | null) => {
      revealGate = gate;
    },
    setKeysGetGate: (gate: (() => Promise<void>) | null) => {
      keysGetGate = gate;
    },
    setUpdateResponseOverride: (override) => {
      updateResponseOverride = override;
    },
  };

  await page.route(/\/api\/v1\/admin\/network\/outline\/status(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    recorder.statusCalls += 1;
    if (statusHttpError) {
      await json(
        route,
        {
          code: statusHttpError.code,
          error: statusHttpError.message,
          message: statusHttpError.message,
        },
        statusHttpError.status,
      );
      return;
    }
    if (
      currentStatus.installed &&
      currentStatus.configured &&
      currentStatus.service_state === 'active' &&
      currentStatus.server &&
      !currentStatus.error
    ) {
      await json(route, { ...currentStatus, key_count: keys.length });
      return;
    }
    await json(route, currentStatus);
  });

  await page.route(/\/api\/v1\/admin\/network\/outline\/keys(?:\?.*)?$/, async (route: Route) => {
    const method = route.request().method();
    if (method === 'GET') {
      recorder.keysGetCalls += 1;
      if (keysGetGate) {
        await keysGetGate();
      }
      await json(route, { keys });
      return;
    }
    if (method === 'POST') {
      const body = (route.request().postDataJSON() ?? {}) as Record<string, unknown>;
      recorder.createdRequests.push(body);
      if (createGate) {
        await createGate();
      }
      const id = String(nextId++);
      const name = createWarning === 'OUTLINE_RENAME_FAILED'
        ? ''
        : typeof body.name === 'string'
          ? body.name.trim()
          : '';
      const key: MockOutlineKey = {
        id,
        name,
        port: currentStatus.server?.port_for_new_access_keys ?? 28442,
        method: 'chacha20-ietf-poly1305',
        data_limit_bytes: null,
        transfer_30d_bytes: 0,
      };
      keys.push(key);
      const payload: Record<string, unknown> = {
        key,
        access_url: makeSyntheticOutlineAccessUrl(id, name),
      };
      if (createWarning) {
        payload.warning = createWarning;
      }
      await json(route, payload, 201);
      return;
    }
    await route.fallback();
  });

  await page.route(
    /\/api\/v1\/admin\/network\/outline\/keys\/([^/?]+)\/access-url(?:\?.*)?$/,
    async (route: Route) => {
      if (route.request().method() !== 'POST') {
        await route.fallback();
        return;
      }
      const match = new URL(route.request().url()).pathname.match(/\/keys\/([^/]+)\/access-url$/);
      const id = match ? decodeURIComponent(match[1]) : '0';
      recorder.revealedIds.push(id);
      if (revealGate) {
        await revealGate();
      }
      const found = keys.find((k) => k.id === id);
      await json(route, {
        access_url: makeSyntheticOutlineAccessUrl(id, found?.name ?? ''),
      });
    },
  );

  await page.route(
    /\/api\/v1\/admin\/network\/outline\/keys\/([^/?]+)(?:\?.*)?$/,
    async (route: Route) => {
      const method = route.request().method();
      const match = new URL(route.request().url()).pathname.match(/\/keys\/([^/]+)$/);
      const id = match ? decodeURIComponent(match[1]) : '';
      const idx = keys.findIndex((k) => k.id === id);
      if (idx < 0) {
        await json(
          route,
          { code: 'OUTLINE_KEY_NOT_FOUND', message: 'Outline access key not found' },
          404,
        );
        return;
      }
      if (method === 'PUT') {
        const body = (route.request().postDataJSON() ?? {}) as Record<string, unknown>;
        recorder.updatedRequests.push({ id, body });
        const prev = { ...keys[idx] };
        const next: MockOutlineKey = { ...prev };
        if (Object.hasOwn(body, 'name') && typeof body.name === 'string') {
          next.name = body.name.trim();
        }
        if (Object.hasOwn(body, 'data_limit_bytes')) {
          next.data_limit_bytes =
            body.data_limit_bytes === null ? null : Number(body.data_limit_bytes);
        }
        keys[idx] = next;
        if (updateResponseOverride) {
          const custom = updateResponseOverride(id, body, prev);
          await json(route, custom.payload, custom.status ?? 200);
          return;
        }
        await json(route, { key: next });
        return;
      }
      if (method === 'DELETE') {
        recorder.deletedIds.push(id);
        keys.splice(idx, 1);
        await json(route, { message: 'Outline access key revoked' });
        return;
      }
      await route.fallback();
    },
  );

  await page.route(/\/api\/v1\/admin\/services\/outlinevpn\/manager-config(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'POST') {
      await route.fallback();
      return;
    }
    recorder.managerConfigCalls += 1;
    await json(route, {
      manager_config: JSON.stringify({
        apiUrl: 'https://vpn.atlas.example.com:28441/ExampleSyntheticPath01',
        certSha256: '0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF',
      }),
    });
  });

  return recorder;
}

export async function stabilizeVisuals(page: Page) {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.addInitScript(() => {
    const style = document.createElement('style');
    style.textContent = `
      * {
        caret-color: transparent !important;
      }
      html {
        scroll-behavior: auto !important;
      }
    `;
    const install = () => {
      if (!document.head.querySelector('style[data-af-visual]')) {
        style.setAttribute('data-af-visual', 'true');
        document.head.appendChild(style);
      }
    };
    if (document.head) {
      install();
    } else {
      window.addEventListener('DOMContentLoaded', install, { once: true });
    }
  });
}

export * from './settingsFixtures';
