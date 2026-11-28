import type { Locator } from '@playwright/test';

/**
 * A row or tile keeps one visible action; every other action lives in its
 * "More actions" overflow menu, which is closed (and so hidden) until opened.
 *
 * Pass a locator that resolves to the action even while it is hidden, for
 * example `getByRole('button', { name: 'Restart', exact: true, includeHidden: true })`.
 * If the action sits in a closed menu this opens that menu the way a person
 * would, by clicking its trigger. A control that is already visible is left alone.
 */
export async function revealAction(target: Locator): Promise<Locator> {
  const menuId = await target.evaluate((element) => {
    const menu = element.closest('[popover]');
    return menu && !menu.matches(':popover-open') ? menu.id : null;
  });
  if (menuId) {
    await target.page().locator(`[popovertarget="${menuId}"]`).click();
  }
  return target;
}

/** Opens the overflow menu if needed, then clicks the action. */
export async function clickAction(target: Locator): Promise<void> {
  await (await revealAction(target)).click();
}
