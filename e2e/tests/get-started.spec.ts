/**
 * 零节点首页（docs/spec/web.md § 4.2.1）：真实 hub + 真实 daemon + 真实 web。
 * 新浏览器在向导的配对一步点「先进去看看」→ `/inbox` 是零节点首页（不是「没有等你的事」）→ 就在这一页输入 `anycon pair` 的短码配对 →
 * 配对收尾时节点已经进了 store，这一页仍然留着，问完口令（和通知）才进节点首页。
 */
import { expect, test } from '@playwright/test'

import { startPairing } from '../helpers/cli.js'
import { readState } from '../helpers/state.js'
import { CONNECT_TIMEOUT, expectNodeOnline, login, pairBrowser } from '../helpers/ui.js'

test('skip the wizard, then pair from the get-started page', async ({ browser }) => {
  test.skip(!readState().daemonStarted, 'needs the e2e daemon (E2E_SKIP_DAEMON=1 was set)')
  const state = readState()
  const context = await browser.newContext()
  try {
    const page = await context.newPage()
    await login(page, state.adminToken)
    // 账号下已经有 daemon 时 `/` 去 /unlock（别的用例配对过）；向导照样能手动进
    await expect(page).toHaveURL(/\/(setup|unlock(\/[0-9a-f]+)?)$/, { timeout: 15_000 })
    await page.goto('/setup')
    await page.getByTestId('setup-next').click()
    await page.getByTestId('setup-skip-to-app').click()

    await expect(page).toHaveURL(/\/inbox$/)
    const getStarted = page.getByTestId('get-started')
    await expect(getStarted).toBeVisible()
    await expect(page.getByTestId('inbox-empty')).toHaveCount(0)
    await expect(getStarted.getByTestId('setup-commands')).toContainText('anycon pair')
    await expect(getStarted.getByTestId('connection-diagram')).toHaveAttribute('data-view', 'idle')

    const pairing = await startPairing(state)
    await pairBrowser(page, pairing.code, 'e2e-get-started')
    // 节点在配对收尾时就进了 store：这一页留着，问口令；连接图追上真实进度，通道亮起
    await expect(getStarted.getByTestId('setup-pw-skip')).toBeVisible({ timeout: CONNECT_TIMEOUT })
    await expect(getStarted.getByTestId('connection-diagram')).toHaveAttribute(
      'data-view',
      'done',
      { timeout: 10_000 },
    )
    await page.getByTestId('setup-pw-skip').click()
    // 通知那一问：这个上下文收不了推送时自己跳过、直接进节点
    const skipNotify = page.getByTestId('setup-notify-skip')
    await expect(skipNotify.or(page.getByTestId('node-status').first())).toBeVisible({
      timeout: CONNECT_TIMEOUT,
    })
    if (await skipNotify.isVisible()) await skipNotify.click()
    await expect(page).toHaveURL(/\/n\/[0-9a-f]+$/, { timeout: CONNECT_TIMEOUT })
    await expectNodeOnline(page)
    expect(await pairing.done).toBe(0)

    // 有了节点之后 `/inbox` 回到「待处理」
    await page.goto('/inbox')
    await expect(page.getByTestId('inbox-page')).toBeVisible({ timeout: CONNECT_TIMEOUT })
    await expect(page.getByTestId('get-started')).toHaveCount(0)
  } finally {
    await context.close()
  }
})
