import { defineConfig, devices } from '@playwright/test';

// Without a running API, static-server.mjs serves the built bundle to the specs that mock every API call.
const apiURL = process.env.PLAYWRIGHT_BASE_URL;

const isLiveSuite = process.env.AETHERFLOW_LIVE_E2E === '1';
// On a shared, busy machine the app alone can take more than five seconds to start.
const isPatient = isLiveSuite || !process.env.CI;

export default defineConfig({
  testDir: './tests/e2e',
  globalSetup: apiURL ? undefined : './static-server.mjs',
  timeout: isPatient ? 90 * 1000 : 30 * 1000,
  expect: {
    timeout: isPatient ? 15_000 : 5000
  },
  fullyParallel: true,
  retries: process.env.CI ? 2 : 0,
  workers: process.env.CI || isLiveSuite ? 1 : undefined,
  // Never open the report: that would serve it and keep a failed run from ending.
  reporter: [['list'], ['html', { open: 'never' }]],
  use: {
    actionTimeout: 0,
    trace: 'on-first-retry',
    baseURL: apiURL || process.env.AETHERFLOW_E2E_BUNDLE_URL,
    // Fixture routes must receive requests before a service worker can handle
    // them. The dedicated live cache suite explicitly enables service workers.
    serviceWorkers: 'block',
  },
  projects: [
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'] },
    },
    {
      name: 'firefox',
      use: { ...devices['Desktop Firefox'] },
    },
    {
      name: 'webkit',
      use: {
        ...devices['Desktop Safari'],
        ...(process.env.PLAYWRIGHT_WEBKIT_EXECUTABLE_PATH
          ? { launchOptions: { executablePath: process.env.PLAYWRIGHT_WEBKIT_EXECUTABLE_PATH } }
          : {}),
      },
    },
  ],
});
