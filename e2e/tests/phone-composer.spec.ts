/**
 * 手机会话页的输入区和待审批横幅（ADR-81，spec/web.md § 4.6「输入区」）：真实 hub + daemon + web，触屏的手机视口。
 *
 *   a. 有待审批时横幅贴着屏幕底边，收起的浮动按钮在横幅上沿之上，不盖住横幅里的「查看」
 *   b. 展开后输入框的右下角就是浮动按钮原来的位置（展开 / 收回的动画从这里长出、缩回），也在横幅之上
 *
 * daemon 是所有用例共用的：量完要答复掉这里发起的权限请求。留着它，后面的用例（rules、inbox……）在「待处理」里
 * 答复自己的请求之后，选中会落到这一条上。会话可以留着。
 */
import { expect, test, type Page } from '@playwright/test'

import { makeRepoProject } from '../helpers/git.js'
import { readState } from '../helpers/state.js'
import { CONNECT_TIMEOUT, TURN_TIMEOUT, pairNewBrowser, pendingCard } from '../helpers/ui.js'

/** 在会话页上答复这个会话的请求（允许一次），等到它不再等答复。 */
async function answerPending(page: Page, timeout?: number): Promise<void> {
  await pendingCard(page)
    .filter({ visible: true })
    .getByTestId('permission-option-allow')
    .click({ timeout })
  await expect(pendingCard(page)).toHaveCount(0, { timeout: timeout ?? 15_000 })
}

test('手机：浮动按钮在待审批横幅之上，不盖住「查看」；展开后卡片的右下角就是按钮的位置', async ({
  browser,
}) => {
  test.setTimeout(120_000)
  const state = readState()
  const project = `phone-fab-${Date.now() % 100_000}`
  makeRepoProject(state, project)
  const device = await pairNewBrowser(browser, state, {
    deviceName: 'Phone',
    // 手机的判定要没有悬停（useIsPhone）：触屏上下文
    contextOptions: { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true },
  })
  const page = device.page
  let answered = false
  try {
    const node = new URL(page.url()).pathname.match(/^\/n\/[^/]+/)![0]
    await page.goto(`${node}/new?project=${project}`)
    const input = page.getByTestId('composer-input')
    await expect(input).toBeVisible({ timeout: CONNECT_TIMEOUT })
    await input.fill('run permission: 看一下 CI')
    await page.getByTestId('composer-send').click()
    await expect(page).toHaveURL(/\/s\/sess_[0-9A-Za-z]+$/, { timeout: 20_000 })

    const banner = page.getByTestId('approval-banner')
    const review = page.getByTestId('approval-banner-review')
    const fab = page.getByTestId('composer-fab')
    await expect(banner).toBeVisible({ timeout: TURN_TIMEOUT })
    await expect(fab).toBeVisible()

    const r = (await review.boundingBox())!
    const b = (await banner.boundingBox())!
    const f = (await fab.boundingBox())!
    const intersects =
      f.x < r.x + r.width && r.x < f.x + f.width && f.y < r.y + r.height && r.y < f.y + f.height
    expect(intersects, `fab ${JSON.stringify(f)} vs review ${JSON.stringify(r)}`).toBe(false)
    // 按钮整个在横幅上沿之上，离上沿 24px；横幅贴着视口底边
    expect(f.y + f.height).toBeLessThanOrEqual(b.y)
    expect(Math.abs(b.y - (f.y + f.height) - 24)).toBeLessThanOrEqual(1)
    expect(Math.abs(b.y + b.height - 844)).toBeLessThanOrEqual(1)

    // 展开：卡片的右下角和按钮的右下角重合，卡片也在横幅之上
    await fab.click()
    const box = page.getByTestId('composer-box')
    await expect(box).toBeVisible()
    await expect(page.getByTestId('composer')).toHaveAttribute('data-collapsed', 'false')
    await expect
      .poll(async () =>
        box.evaluate((el) => el.getAnimations().filter((a) => a.playState === 'running').length),
      )
      .toBe(0)
    const c = (await box.boundingBox())!
    expect(Math.abs(c.x + c.width - (f.x + f.width))).toBeLessThanOrEqual(1)
    expect(Math.abs(c.y + c.height - (f.y + f.height))).toBeLessThanOrEqual(1)
    expect(c.y + c.height).toBeLessThanOrEqual((await banner.boundingBox())!.y)

    // 收尾：答复掉这条请求，横幅随之消失
    await answerPending(page)
    answered = true
    await expect(banner).toHaveCount(0)
  } finally {
    // 失败路径尽力而为：页面可能已经不在会话页上了
    if (!answered) await answerPending(page, 5_000).catch(() => {})
    await device.context.close()
  }
})
