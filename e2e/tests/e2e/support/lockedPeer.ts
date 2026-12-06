import type { Page } from '@playwright/test';

/**
 * A reachable, compatible peer (`locked.example.com`, id `peer-locked`) whose outbound grant reads services only:
 * users and settings are `none`. Pick it with `getByTestId('server-switcher').selectOption('peer-locked')`.
 * Copied from the Quotas forbidden test (wasm.quotas.spec.ts) so Users and Audit can share it (D30).
 */
export async function routeLockedPeer(page: Page) {
  const wgKey = Buffer.alloc(32, 9).toString('base64');
  await page.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, route => route.fulfill({
    json: {
      identity: {
        wg_pubkey: wgKey,
        tunnel_ip: '10.231.0.10',
        wg_port: 51821,
        listen_port: 51821,
        created_at: '2026-12-03T00:00:00Z',
      },
      local_protocol_version: 1,
      peer_protocol: 1,
      local_capabilities: ['links', 'grants', 'proxy.http.v1'],
      capabilities: ['links', 'grants', 'proxy.http.v1'],
      rtt_warn_ms: 120,
      peers: [
        {
          id: 'peer-locked',
          name: 'locked.example.com',
          wg_pubkey: wgKey,
          tunnel_ip: '10.231.0.21',
          endpoint: '192.0.2.21',
          wg_port: 51821,
          state: 'active',
          peer_version: '4.0.1',
          peer_protocol: 1,
          capabilities: ['links', 'grants', 'proxy.http.v1'],
          compatibility: 'compatible',
          missing_capabilities: [],
          rtt_ms: 9,
          high_latency: false,
          last_ok_at: '2026-12-03T02:00:00Z',
          last_error: null,
          consecutive_failures: 0,
          pending_attempt_id: null,
          pending_expires_at: null,
          created_at: '2026-12-03T00:00:00Z',
          updated_at: '2026-12-03T02:00:00Z',
          grants: {
            inbound: null,
            outbound: {
              id: 'grant-locked',
              run_as_user_id: 1,
              access: {
                services: 'read',
                marketplace: 'none',
                settings: 'none',
                files: 'none',
                users: 'none',
                network: 'none',
                updates: 'none',
                transcoding: 'none',
              },
              created_by: 'admin',
              created_at: '2026-12-03T00:00:00Z',
            },
          },
          exports: [],
          mounts: [],
          transcode_worker: null,
        },
      ],
      pairing_windows: [],
      pairing_attempts: [],
      detected_endpoints: [],
    },
  }));
}
