import { expect, type Page, type Route, type WebSocketRoute } from '@playwright/test';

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

  // Every signed-in page reports use when it opens. Register this after the
  // session route, whose pattern matches this path too.
  await page.route('**/api/v1/auth/sessions/activity', (route: Route) => route.fulfill({ status: 204 }));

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
      const transfer = {
        days: [],
        counter_resets: 0,
        invalid_samples: 0,
        conflicting_samples: 0,
        duplicate_samples: 0,
      };
      await json(route, parsedUrl.searchParams.get('aggregate') === 'daily_transfer' ? transfer : []);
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
      memory: { total_bytes: 64 * 1024 ** 3 },
      storage: [{ model: 'NVMe Array' }],
    });
  });

  // Overview → Top apps by traffic. Specs that need rows register
  // `installAppNetworkUsageMock`, which takes precedence over this default.
  await page.route(/\/api\/v1\/auth\/system\/network\/apps(?:\?.*)?$/, async (route: Route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, buildAppNetworkUsageReport(requestedUsageDays(route)));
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
    await json(route, { notifications: [], unread_count: 0 });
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
    await json(route, { plugins: [], rejected: [] });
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
    [/\/api\/v1\/auth\/user\/quota(?:\?.*)?$/, { user_id: 1, username: 'admin', configured: false, used_bytes: 0, quota_bytes: 0 }],
    [/\/api\/v1\/admin\/ai\/metadata\/results(?:\?.*)?$/, []],
    [/\/api\/v1\/admin\/ai\/metadata\/status(?:\?.*)?$/, { scanning: false, status: 'completed', done: 0, total: 0, progress: 0 }],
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

export type MockUpdateChannel = 'stable' | 'nightly';

/** Terminal receipt of one lifecycle job, as the catalog and progress endpoints return it. */
export interface MockPackageJobReceipt {
  job_id: string;
  action: 'install' | 'reinstall' | 'update' | 'remove';
  status: 'completed' | 'failed' | 'interrupted';
  started_at: string;
  finished_at: string;
  expected_target_version?: string;
  achieved_version?: string;
  failed_stage?: string;
  exit_code?: number;
  sanitized_summary?: string;
}

/** One row of `GET /api/v1/public/marketplace` for a signed-in administrator. */
export interface MockMarketplaceApp {
  id: string;
  name: string;
  desc: string;
  hits: number;
  category: string;
  status: string;
  progress: number;
  default_port?: number;
  active_port?: number;
  web_path?: string;
  bind_scope?: string;
  web_scheme?: string;
  installed_version?: string;
  latest_version?: string;
  update_available: boolean;
  update_url?: string;
  update_error?: string;
  inventory_known: boolean;
  inventory_authenticated: boolean;
  inventory_mode: string;
  retained_data_present?: boolean;
  update_channels?: Array<{ id: MockUpdateChannel; label: string; description?: string }>;
  selected_channel: MockUpdateChannel;
  installed_channel?: MockUpdateChannel;
  job_id?: string;
  started_at?: string;
  log_line?: string;
  last_job?: MockPackageJobReceipt;
}

function marketplaceApp(
  app: Pick<MockMarketplaceApp, 'id' | 'name' | 'desc' | 'category'> & Partial<MockMarketplaceApp>,
): MockMarketplaceApp {
  return {
    hits: 0,
    status: 'uninstalled',
    progress: 0,
    active_port: app.default_port,
    update_available: false,
    inventory_known: true,
    inventory_authenticated: true,
    inventory_mode: 'authenticated',
    selected_channel: 'stable',
    ...app,
  };
}

function nightlyChannels(label: string, description: string): MockMarketplaceApp['update_channels'] {
  return [{ id: 'stable', label: 'Stable' }, { id: 'nightly', label, description }];
}

/** Every catalog state the Marketplace renders, with metadata from `config/packages.json`. */
export function buildMarketplaceCatalog(): MockMarketplaceApp[] {
  return [
    marketplaceApp({
      id: 'bazarr', name: 'Bazarr', category: 'Media', default_port: 6767,
      desc: 'Companion application to Sonarr and Radarr for managing subtitles.',
      latest_version: '1.5.3',
      update_channels: nightlyChannels('Nightly (beta)', 'Bazarr beta releases from the development branch.'),
    }),
    marketplaceApp({
      id: 'gitlab', name: 'GitLab', category: 'DevOps', default_port: 8470, web_path: '/',
      desc: 'Complete DevOps platform with Git repositories, merge requests, issues, CI/CD pipelines, and package hosting. Needs at least 4 GB of memory.',
      bind_scope: 'loopback', web_scheme: 'http', latest_version: '19.7.0-ce.0',
    }),
    marketplaceApp({
      id: 'homebox', name: 'HomeBox', category: 'Utilities', default_port: 8459, web_path: '/',
      desc: 'Home inventory and asset tracker for items, locations, warranties and maintenance records.',
      status: 'installed', installed_version: '0.22.0-rc.2', latest_version: '0.22.0-rc.2',
      update_channels: nightlyChannels('Nightly (release candidates)', 'HomeBox release-candidate pre-releases on GitHub.'),
      selected_channel: 'nightly', installed_channel: 'nightly',
    }),
    marketplaceApp({
      id: 'jellyfin', name: 'Jellyfin', category: 'Media', default_port: 8096,
      desc: 'Free and open-source media server. Stream your movies, shows, and music.',
      status: 'installed', installed_version: '10.11.4', latest_version: '10.11.4',
      update_channels: nightlyChannels('Nightly (unstable)', "Jellyfin's unstable builds from its APT repository."),
      installed_channel: 'stable',
    }),
    marketplaceApp({
      id: 'netdata', name: 'Netdata', category: 'Monitoring', default_port: 19999,
      desc: 'Real-time performance and health monitoring for your server.',
      status: 'installed', installed_version: '2.8.1', latest_version: '2.8.1', installed_channel: 'stable',
    }),
    marketplaceApp({
      id: 'nextcloud', name: 'Nextcloud', category: 'Cloud', default_port: 8088, web_path: '/',
      desc: 'Self-hosted productivity platform with file sync, calendars, and more.',
    }),
    marketplaceApp({
      id: 'qbittorrent', name: 'qBittorrent', category: 'Downloaders', default_port: 8180,
      desc: 'Lightweight and feature-rich BitTorrent client with a web UI.',
      status: 'installed', installed_version: '5.1.4', latest_version: '5.1.4', installed_channel: 'stable',
    }),
    marketplaceApp({
      id: 'readarr', name: 'Readarr', category: 'Media', default_port: 8787, status: 'retired',
      desc: 'Retired legacy book and audiobook manager.',
    }),
    marketplaceApp({
      id: 'sonarr', name: 'Sonarr', category: 'Media', default_port: 8989,
      desc: 'PVR for Usenet and BitTorrent users to manage TV series.',
      status: 'installed', installed_version: '4.0.15', latest_version: '4.0.16', update_available: true,
      update_url: 'https://github.com/Sonarr/Sonarr/releases/tag/v4.0.16',
      update_channels: nightlyChannels('Nightly (develop branch)', 'Sonarr develop builds.'),
      installed_channel: 'stable',
    }),
    marketplaceApp({
      id: 'tailscale', name: 'Tailscale', category: 'Network',
      desc: 'Zero-config mesh VPN and subnet router built on WireGuard.',
    }),
  ];
}

export interface MarketplaceMockRequest {
  method: string;
  path: string;
  search: string;
  body: unknown;
}

export interface MarketplaceMockError {
  status: number;
  code: string;
  message: string;
}

export interface LiveConnection {
  /** Sends one live event. It is lost while the connection is down. */
  push: (event: object) => void;
  /** Closes the connection and every later attempt to open it again. */
  drop: () => Promise<void>;
}

/** The live socket of the dashboard. Needs `installAetherFlowMocks` with `enableWS`. */
export async function installLiveConnection(page: Page): Promise<LiveConnection> {
  let live: WebSocketRoute | undefined;
  let down = false;
  await page.route('**/api/v1/auth/ws/ticket', (route) => json(route, { ticket: 'live-fixture' }));
  await page.routeWebSocket(/\/api\/v1\/auth\/ws(?:\?|$)/, async (socket) => {
    if (down) {
      await socket.close();
      return;
    }
    live = socket;
    socket.onMessage((message) => {
      if (message === '{"type":"PING"}') socket.send('{"type":"PONG"}');
    });
  });
  return {
    push: (event) => {
      if (!down) live?.send(JSON.stringify(event));
    },
    drop: async () => {
      down = true;
      await live?.close();
    },
  };
}

export interface MarketplaceMock {
  /** Every package write the UI sent, in order. */
  writes: MarketplaceMockRequest[];
  /** `job_id` of every progress poll, in order. */
  progressPolls: string[];
  /** The server's current row, for assertions and for changes made outside this browser. */
  app: (id: string) => MockMarketplaceApp;
  /** Moves the active job of `id`. Without a live connection the UI shows it on its next poll. */
  report: (id: string, progress: number, line: string) => Promise<void>;
  /** Ends the active job of `id`. It succeeds unless a failure is given. */
  finish: (
    id: string,
    failure?: { status?: 'failed' | 'interrupted'; message: string; summary?: string },
  ) => Promise<void>;
  /** Drops the active job of `id` without a receipt. */
  forget: (id: string) => Promise<void>;
  /** Answers the next package write with an API error instead of accepting it. */
  refuseNext: (error: MarketplaceMockError) => void;
  /**
   * Answers every progress poll with an API error until called with null.
   * Meanwhile the catalog is what reports the end of a job.
   */
  failProgress: (error: MarketplaceMockError | null) => void;
}

/**
 * A stateful Marketplace backend that follows `routes/marketplace/{dispatch,handlers,lifecycle}.rs`:
 * the same admission rules, receipts and payload shapes. Jobs advance only when the
 * spec calls `report` or `finish`, so every UI state can be asserted without timing.
 * With `push`, every step of a job is also sent as a live event, as the server does.
 * Register it after `installAetherFlowMocks`.
 */
export async function installMarketplaceMock(
  page: Page,
  apps: MockMarketplaceApp[] = buildMarketplaceCatalog(),
  push?: LiveConnection['push'],
): Promise<MarketplaceMock> {
  interface ActiveJob {
    job_id: string;
    action: MockPackageJobReceipt['action'];
    status: string;
    progress: number;
    last_line: string;
    started_at: string;
    expected_target_version?: string;
    prior_status: string;
    purge: boolean;
  }
  const active = new Map<string, ActiveJob>();
  const messages = new Map<string, string>();
  // The UI reads progress and the catalog at the same time and takes whichever
  // answer reports the end first. The catalog keeps the running row until the
  // progress endpoint has delivered the receipt, so that order is fixed.
  const undelivered = new Map<string, { jobId: string; row: MockMarketplaceApp }>();
  const refusals: MarketplaceMockError[] = [];
  let progressError: MarketplaceMockError | null = null;
  let sequence = 0;

  const timestamp = (second: number) => new Date(Date.UTC(2026, 11, 1, 12, 0, second)).toISOString();
  const refuse = (route: Route, status: number, code: string, message: string) =>
    json(route, { code, message }, status);
  const find = (id: string) => apps.find((candidate) => candidate.id === id);
  // The card shows a job as running before the server has accepted the request.
  const activeJob = async (id: string): Promise<ActiveJob> => {
    await expect.poll(() => active.has(id), `an accepted Marketplace job for ${id}`).toBe(true);
    return active.get(id)!;
  };
  const runningRow = (app: MockMarketplaceApp, job: ActiveJob): MockMarketplaceApp => ({
    ...app,
    status: job.status,
    progress: job.progress,
    job_id: job.job_id,
    started_at: job.started_at,
    // The catalog carries a fixed summary; only the progress endpoint streams output.
    log_line: { installing: 'Installing application.', updating: 'Updating application.' }[job.status]
      ?? 'Removing application.',
  });

  const pushProgress = (id: string, job: ActiveJob, end: object = {}) => push?.({
    type: 'package:progress',
    package_id: id,
    job_id: job.job_id,
    action: job.action,
    status: job.status,
    progress: job.progress,
    line: job.last_line,
    started_at: job.started_at,
    ...end,
  });

  const mock: MarketplaceMock = {
    writes: [],
    progressPolls: [],
    app: (id) => {
      const app = find(id);
      if (!app) throw new Error(`Unknown Marketplace fixture app ${id}`);
      return app;
    },
    report: async (id, progress, line) => {
      const job = Object.assign(await activeJob(id), { progress, last_line: line });
      pushProgress(id, job);
    },
    finish: async (id, failure) => {
      const job = await activeJob(id);
      const app = mock.app(id);
      if (!push) undelivered.set(id, { jobId: job.job_id, row: runningRow(app, job) });
      const receipt: MockPackageJobReceipt = {
        job_id: job.job_id,
        action: job.action,
        status: failure ? failure.status ?? 'failed' : 'completed',
        started_at: job.started_at,
        finished_at: timestamp(sequence * 60 + 30),
      };
      if (job.expected_target_version) receipt.expected_target_version = job.expected_target_version;
      if (failure) {
        app.status = job.prior_status;
        if (failure.summary) {
          Object.assign(receipt, { failed_stage: 'installer', exit_code: 1, sanitized_summary: failure.summary });
        }
      } else if (job.action === 'remove') {
        app.status = 'uninstalled';
        app.update_available = false;
        app.retained_data_present = !job.purge;
        delete app.installed_version;
        delete app.installed_channel;
      } else {
        app.status = 'installed';
        // Repair keeps the installed version and channel; install and update reach the target.
        if (job.action !== 'reinstall') {
          app.installed_version = job.expected_target_version ?? app.latest_version;
          app.installed_channel = app.selected_channel;
          app.update_available = false;
        }
        app.retained_data_present = false;
        receipt.achieved_version = app.installed_version;
      }
      app.last_job = receipt;
      const message = failure?.message ?? 'Operation completed.';
      messages.set(id, message);
      active.delete(id);
      pushProgress(id, job, {
        status: receipt.status,
        progress: failure ? job.progress : 100,
        line: message,
        finished_at: receipt.finished_at,
      });
    },
    forget: async (id) => {
      mock.app(id).status = (await activeJob(id)).prior_status;
      active.delete(id);
    },
    refuseNext: (error) => {
      refusals.push(error);
    },
    failProgress: (error) => {
      progressError = error;
    },
  };

  await page.route(/\/api\/v1\/public\/marketplace(?:\?.*)?$/, async (route: Route) => {
    if (progressError) undelivered.clear();
    await json(route, apps.map((app) => {
      const job = active.get(app.id);
      return job ? runningRow(app, job) : undelivered.get(app.id)?.row ?? app;
    }));
  });

  await page.route(/\/api\/v1\/auth\/packages\/[^/?]+\/progress(?:\?.*)?$/, async (route: Route) => {
    const url = new URL(route.request().url());
    const id = decodeURIComponent(url.pathname.split('/').at(-2)!);
    const jobId = url.searchParams.get('job_id') ?? '';
    mock.progressPolls.push(jobId);
    if (progressError) {
      await refuse(route, progressError.status, progressError.code, progressError.message);
      return;
    }
    const job = active.get(id);
    if (job && (!jobId || job.job_id === jobId)) {
      const { prior_status: _prior, purge: _purge, ...info } = job;
      await json(route, { package_id: id, ...info });
      return;
    }
    const receipt = find(id)?.last_job;
    if (receipt && (!jobId || receipt.job_id === jobId)) {
      if (undelivered.get(id)?.jobId === receipt.job_id) undelivered.delete(id);
      const message = messages.get(id) ?? '';
      await json(route, {
        package_id: id,
        job_id: receipt.job_id,
        action: receipt.action,
        status: receipt.status,
        progress: receipt.status === 'completed' ? 100 : 0,
        last_line: message,
        message,
        started_at: receipt.started_at,
        finished_at: receipt.finished_at,
        last_job: { package_id: id, message, ...receipt },
      });
      return;
    }
    if (jobId) {
      await refuse(route, 404, 'PACKAGE_JOB_NOT_FOUND',
        'The package operation receipt is unavailable. Check the current package state.');
      return;
    }
    await json(route, { package_id: id, status: 'idle', progress: 0 });
  });

  await page.route(/\/api\/v1\/admin\/packages\/.+$/, async (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    const [encodedId, action] = url.pathname.split('/').slice(-2);
    const id = decodeURIComponent(encodedId);
    const body = request.postData() ? request.postDataJSON() as Record<string, unknown> : null;
    mock.writes.push({ method: request.method(), path: url.pathname, search: url.search, body });

    const refusal = refusals.shift();
    if (refusal) {
      await refuse(route, refusal.status, refusal.code, refusal.message);
      return;
    }
    if (id === 'updates' && action === 'check') {
      await json(route, {
        message: 'Package update check completed',
        updates: [],
        updates_available: apps.filter((app) => app.update_available).length,
      });
      return;
    }
    const app = find(id);
    if (!app) {
      await refuse(route, 404, 'NOT_FOUND', 'Package not found');
      return;
    }
    const installed = app.status === 'installed';

    if (action === 'check-update') {
      await json(route, {
        message: 'Package update check completed',
        package: id,
        update_available: app.update_available,
        installed_version: app.installed_version ?? null,
        latest_version: app.latest_version ?? null,
      });
      return;
    }
    if (action === 'channel') {
      const channel = body?.channel as MockUpdateChannel;
      if (channel === 'nightly' && !app.update_channels) {
        await refuse(route, 400, 'CHANNEL_UNSUPPORTED', `Package '${id}' does not declare a 'nightly' update channel`);
        return;
      }
      if (active.has(id)) {
        await refuse(route, 409, 'CONFLICT', 'Cannot change update channel while a lifecycle job is active for this package');
        return;
      }
      app.selected_channel = channel;
      await json(route, {
        package: id,
        selected_channel: channel,
        installed_channel: app.installed_channel ?? '',
        update_channels: app.update_channels ?? [],
      });
      return;
    }

    if (active.has(id)) {
      await refuse(route, 409, 'CONFLICT', 'Package is already modifying state');
      return;
    }
    if (action === 'update' && !installed) {
      await refuse(route, 409, 'CONFLICT', 'Package must be installed before it can be updated');
      return;
    }
    if (action === 'install' && installed && app.installed_channel !== app.selected_channel) {
      await refuse(route, 409, 'CONFLICT',
        `Package '${id}' is already installed on the '${app.installed_channel}' channel and cannot switch to '${app.selected_channel}' via install (AetherFlow never auto-downgrades). Use Update once the switch is offered, or uninstall and install to switch immediately.`);
      return;
    }
    const purge = action === 'uninstall' && url.searchParams.get('purge') === 'true';
    const jobAction = action === 'uninstall' ? 'remove'
      : action === 'install' && installed ? 'reinstall'
        : action as 'install' | 'reinstall' | 'update';
    const status = { install: 'installing', reinstall: 'installing', update: 'updating', remove: 'uninstalling' }[jobAction];
    sequence += 1;
    const job: ActiveJob = {
      job_id: `job-${id}-${sequence}`,
      action: jobAction,
      status,
      progress: 5,
      last_line: `Starting ${jobAction} for ${app.name}...`,
      started_at: timestamp(sequence * 60),
      expected_target_version: jobAction === 'update'
        ? String(body?.expected_target_version ?? app.latest_version)
        : undefined,
      prior_status: app.status,
      purge,
    };
    active.set(id, job);
    pushProgress(id, job);
    await json(route, {
      message: {
        install: 'Installation started successfully',
        reinstall: 'Installation started successfully',
        update: 'Update started successfully',
        remove: 'Uninstallation started successfully',
      }[jobAction],
      package: id,
      status,
      action: jobAction,
      started_at: job.started_at,
      job_id: job.job_id,
      purge,
    });
  });

  return mock;
}

export interface MockAppNetworkUsage {
  id: string;
  name: string;
  rx_bytes: number;
  tx_bytes: number;
  rx_bytes_sec: number | null;
  tx_bytes_sec: number | null;
}

export interface MockAppNetworkUsageReport {
  days: number;
  status: 'active' | 'starting' | 'disabled' | 'unsupported' | 'unavailable';
  measured_since: string | null;
  apps: MockAppNetworkUsage[];
}

function requestedUsageDays(route: Route): number {
  return Number(new URL(route.request().url()).searchParams.get('days') ?? 30);
}

/** `GET /api/v1/auth/system/network/apps`; a server that has measured nothing yet by default. */
export function buildAppNetworkUsageReport(
  days: number,
  report: Partial<Omit<MockAppNetworkUsageReport, 'days'>> = {},
): MockAppNetworkUsageReport {
  return { days, status: 'starting', measured_since: null, apps: [], ...report };
}

/** Serves `respond(days)` for per-app traffic and records each requested window. */
export async function installAppNetworkUsageMock(
  page: Page,
  respond: (days: number) => MockAppNetworkUsageReport | MarketplaceMockError,
): Promise<{ requestedDays: number[] }> {
  const requestedDays: number[] = [];
  await page.route(/\/api\/v1\/auth\/system\/network\/apps(?:\?.*)?$/, async (route: Route) => {
    const days = requestedUsageDays(route);
    requestedDays.push(days);
    const result = respond(days);
    if ('code' in result) {
      await json(route, { code: result.code, message: result.message }, result.status);
      return;
    }
    await json(route, result);
  });
  return { requestedDays };
}

export interface PageHealth {
  /** Declares a failed API response that the scenario provokes, once or repeatedly. */
  expectHttpError: (method: string, pathname: string, status: number) => void;
  /** Fails on any other failed response, console error, page error or CSP violation. */
  assertClean: () => Promise<void>;
}

/**
 * Records console errors, uncaught exceptions, CSP violations and failed responses
 * for the whole life of the page. Call it before the first navigation.
 */
export async function trackPageHealth(page: Page): Promise<PageHealth> {
  const consoleErrors: Array<{ text: string; url: string }> = [];
  const pageErrors: string[] = [];
  const cspViolations: string[] = [];
  const failedResponses: string[] = [];
  const expected: Array<{ entry: string; pathname: string; status: number }> = [];

  page.on('console', (message) => {
    if (message.type() === 'error') consoleErrors.push({ text: message.text(), url: message.location().url });
  });
  page.on('pageerror', (error) => pageErrors.push(error.message));
  page.on('response', (response) => {
    if (response.status() < 400) return;
    failedResponses.push(
      `${response.status()} ${response.request().method()} ${new URL(response.url()).pathname}`,
    );
  });
  await page.exposeFunction('__afReportCspViolation', (violation: string) => {
    cspViolations.push(violation);
  });
  await page.addInitScript(() => {
    document.addEventListener('securitypolicyviolation', (event) => {
      const report = (window as Window & { __afReportCspViolation?: (violation: string) => void })
        .__afReportCspViolation;
      report?.(`${event.violatedDirective} ${event.blockedURI}`);
    });
  });

  return {
    expectHttpError: (method, pathname, status) => {
      expected.push({ entry: `${status} ${method} ${pathname}`, pathname, status });
    },
    assertClean: async () => {
      // Chromium and WebKit log every failed fetch; a declared one is not a defect.
      const unexplained = consoleErrors.filter(({ text, url }) => !expected.some(
        ({ pathname, status }) => text.includes(`status of ${status}`)
          && URL.canParse(url) && new URL(url).pathname === pathname,
      ));
      expect(unexplained, 'console errors').toEqual([]);
      expect(pageErrors, 'uncaught page errors').toEqual([]);
      expect(cspViolations, 'CSP violations').toEqual([]);
      expect([...new Set(failedResponses)].sort(), 'failed HTTP responses')
        .toEqual([...new Set(expected.map(({ entry }) => entry))].sort());
    },
  };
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
