import { expect, test, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const json = (route: Route, value: unknown, status = 200) =>
  route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(value) });

const request = (id: number, fields: Record<string, unknown> = {}) => ({
  id,
  classification: 'warn',
  source: 'FlowAI',
  action: 'restart_service:sonarr:systemd',
  reason: 'The service stopped answering.',
  status: 'pending',
  created_at: '2026-12-01 10:00:00',
  ...fields,
});

test('the approval inbox never offers Approve for a request it cannot fully read', async ({ page }) => {
  await installAetherFlowMocks(page);

  const unreadable: Record<string, unknown> = request(41);
  delete unreadable.classification;
  const unknownRisk = request(42, { action: 'stop_service:jellyfin:systemd', classification: 'catastrophic' });
  const changedOnServer = request(43, { action: 'stop_service:radarr:systemd' });
  const complete = request(44, { dry_run: false });
  const actions = [unreadable, unknownRisk, changedOnServer, complete];

  const decisions: string[] = [];
  await page.route(/\/api\/v1\/admin\/actions\/\d+\/(approve|reject)$/, async route => {
    decisions.push(new URL(route.request().url()).pathname);
    await json(route, { message: 'Unexpected decision' }, 500);
  });
  await page.route(/\/api\/v1\/admin\/actions\/pending(\?.*)?$/, route =>
    json(route, { actions, filter: 'pending', count: actions.length, total: actions.length, limit: 50, offset: 0 }),
  );
  await page.route(/\/api\/v1\/admin\/actions\/\d+$/, async route => {
    const id = Number(new URL(route.request().url()).pathname.split('/').pop());
    const { reason, ...withoutReason } = changedOnServer;
    await json(route, id === 43 ? withoutReason : actions.find(action => action.id === id));
  });

  await page.goto('/?tab=inbox');
  const rows = page.locator('.af-inbox-row');
  await expect(rows).toHaveCount(4);

  const broken = rows.filter({ hasText: 'Unreadable request' });
  await expect(broken).toContainText('#41');
  await expect(broken).toContainText('it cannot be approved here');
  await expect(broken).toContainText('missing field `classification`');
  await expect(broken.getByRole('button')).toHaveCount(0);

  const dialog = page.getByRole('dialog', { name: 'Action details', exact: true });
  const approve = dialog.getByRole('button', { name: /^Approve/ });
  const reject = dialog.getByRole('button', { name: 'Reject', exact: true });

  await page.getByRole('button', { name: /^Inspect action: Stop Jellyfin .* UNKNOWN$/ }).click();
  await expect(dialog).toContainText('This dashboard does not know the risk class of this request');
  await expect(reject).toBeEnabled();
  await expect(approve).toHaveCount(0);
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();

  await page.getByRole('button', { name: /^Inspect action: Stop Radarr / }).click();
  await expect(dialog.getByRole('alert')).toContainText('missing field `reason`');
  await expect(approve).toHaveCount(0);
  await expect(reject).toBeDisabled();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();

  await page.getByRole('button', { name: /^Inspect action: Restart Sonarr / }).click();
  await expect(approve).toBeEnabled();
  // A field only a newer server knows is shown before the decision.
  await expect(dialog.locator('.af-inbox-params')).toContainText('dry_run');

  expect(decisions).toEqual([]);
});
