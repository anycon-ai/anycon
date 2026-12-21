/**
 * 手机会话页的输入区和待审批横幅（ADR-81，spec/web.md § 4.6「输入区」）：真实 hub + daemon + web，触屏的手机视口。
 *
 *   a. 有待审批时横幅贴着屏幕底边，收起的浮动按钮在横幅上沿之上，不盖住横幅里的「查看」
 *   b. 展开后的两行输入框占满文字宽度，右下角就是浮动按钮原来的位置，也在横幅之上
 *   c. 360px 手机的项目和工作位置在卡片上方托盘里选择，长标签截断、不横向溢出
 *   d. 模拟软键盘缩小、平移可视区域，在新建页和会话页带图输入多行并发送
 *
 * daemon 是所有用例共用的：量完要答复掉这里发起的权限请求。留着它，后面的用例（rules、inbox……）在「待处理」里
 * 答复自己的请求之后，选中会落到这一条上。会话可以留着。
 */
import { devices, expect, test, type Page } from '@playwright/test'

import { repoRoot } from '../helpers/env.js'
import { makeRepoProject } from '../helpers/git.js'
import { readState } from '../helpers/state.js'
import {
  CONNECT_TIMEOUT,
  TURN_TIMEOUT,
  nodeBase,
  pairNewBrowser,
  pendingCard,
} from '../helpers/ui.js'

/** 在会话页上答复这个会话的请求（允许一次），等到它不再等答复。 */
async function answerPending(page: Page, timeout?: number): Promise<void> {
  await pendingCard(page)
    .filter({ visible: true })
    .getByTestId('permission-option-allow')
    .click({ timeout })
  await expect(pendingCard(page)).toHaveCount(0, { timeout: timeout ?? 15_000 })
}

test('手机键盘弹起后，新建和已有会话带图写多行仍能点发送', async ({ browser }) => {
  const viewport = { width: 402, height: 714 }
  const { context, page } = await pairNewBrowser(browser, readState(), {
    deviceName: 'Phone keyboard',
    contextOptions: {
      viewport,
      hasTouch: true,
      isMobile: true,
      userAgent: devices['iPhone 15 Pro']!.userAgent,
    },
  })
  try {
    await page.goto(`${nodeBase(page)}/new`)
    const input = page.getByTestId('composer-input')
    const send = page.getByTestId('composer-send')
    await expect(input).toBeVisible({ timeout: CONNECT_TIMEOUT })
    // tap 会自动滚动，先验证输入框和按钮完整可见，卡片下沿离可视区域底部 12px。
    const checkSend = async (bottom: number) => {
      await expect(page.locator('html')).toHaveAttribute('data-keyboard', 'open')
      await expect(page.getByTestId('composer-attachment')).toHaveCount(2)
      await expect(send).toBeEnabled()
      await expect(input).toBeInViewport({ ratio: 1 })
      await expect(send).toBeInViewport({ ratio: 1 })
      const card = (await page.getByTestId('composer-box').boundingBox())!
      expect(Math.abs(card.y + card.height - (bottom - 12))).toBeLessThanOrEqual(1)
    }
    const photos = ['icon-192.png', 'icon-512.png'].map((name) => `${repoRoot}web/public/${name}`)
    const attachPhotos = async () => {
      const fileInput = page.getByTestId('composer-file-input')
      // 没连上节点时它是禁用的，setInputFiles 不等可用，文件会被直接丢掉
      await expect(fileInput).toBeEnabled({ timeout: CONNECT_TIMEOUT })
      await fileInput.setInputFiles(photos)
    }
    await attachPhotos()
    await input.fill('第一行\n第二行\n第三行')
    // 新建页：两个视口一起缩小，Safari 为露出光标又滚动了文档。
    await page.setViewportSize({ width: viewport.width, height: 383 })
    await page.evaluate(() => {
      document.getElementById('root')!.style.height = 'calc(100% + 98px)'
      window.scrollTo(0, 98)
    })
    await expect(page.getByTestId('menu-button')).toBeInViewport({ ratio: 1 })
    expect(await page.evaluate(() => window.scrollY)).toBe(98)
    await checkSend(383)
    await input.fill('多行输入\n'.repeat(15))
    await checkSend(383)
    await send.tap()
    await expect(page).toHaveURL(/\/s\/sess_[0-9A-Za-z]+$/, { timeout: TURN_TIMEOUT })
    await page.evaluate(() => document.getElementById('root')!.style.removeProperty('height'))
    await page.setViewportSize(viewport)
    await expect(page.locator('html')).not.toHaveAttribute('data-keyboard', 'open')
    await page.getByTestId('composer-fab').tap()
    // 已有会话：布局视口不变，只有可视区域缩短并向下平移。
    await page.evaluate(() => {
      const vv = window.visualViewport!
      Object.defineProperties(vv, {
        height: { value: 384 },
        offsetTop: { value: 180 },
        pageTop: { value: 180 },
      })
      vv.dispatchEvent(new Event('resize'))
    })
    await attachPhotos()
    await input.fill('继续写\n'.repeat(15))
    await checkSend(180 + 384)
    await send.tap()
    await expect(page.getByTestId('composer-fab')).toBeVisible()
  } finally {
    await context.close()
  }
})

test('手机：浮动按钮在待审批横幅之上，不盖住「查看」；展开后卡片的右下角就是按钮的位置', async ({
  browser,
}) => {
  test.setTimeout(120_000)
  const state = readState()
  const project = `phone-fab-with-a-long-project-name-for-the-context-tray-${Date.now() % 100_000}`
  makeRepoProject(state, project)
  const device = await pairNewBrowser(browser, state, {
    deviceName: 'Phone',
    // 手机的判定要没有悬停（useIsPhone）：触屏上下文
    contextOptions: { viewport: { width: 360, height: 844 }, hasTouch: true, isMobile: true },
  })
  const page = device.page
  let answered = false
  try {
    const node = new URL(page.url()).pathname.match(/^\/n\/[^/]+/)![0]
    await page.goto(`${node}/new?project=${project}`)
    const input = page.getByTestId('composer-input')
    await expect(input).toBeVisible({ timeout: CONNECT_TIMEOUT })
    // 360px 手机上的长项目名和工作位置在托盘里截断，选择入口不经过「⚙」
    const tray = page.getByTestId('composer-context')
    const projectPicker = page.getByTestId('new-session-project')
    const workspace = page.getByTestId('new-session-workspace-button')
    await expect(tray).toBeVisible()
    await expect(projectPicker).toHaveAttribute('data-value', project)
    await expect(workspace).toBeVisible({ timeout: CONNECT_TIMEOUT })
    await projectPicker.click()
    await page.getByTestId('new-session-project-scratch').click()
    await expect(projectPicker).toHaveAttribute('data-value', '')
    await projectPicker.click()
    await page.getByTestId(`new-session-project-${project}`).click()
    await expect(workspace).toBeVisible({ timeout: CONNECT_TIMEOUT })
    await workspace.click()
    await expect(page.getByTestId('new-session-workspace-row')).toBeVisible()
    await expect(page.getByTestId('options-sheet')).toHaveCount(0)
    await page.getByTestId('new-session-workspace-worktree').click()
    await page
      .getByTestId('new-session-branch')
      .fill('a-long-branch-name-that-must-truncate-in-the-context-tray')
    await page.keyboard.press('Escape')
    const trayBounds = (await tray.boundingBox())!
    const cardBounds = (await page.getByTestId('composer-box').boundingBox())!
    expect(Math.abs(trayBounds.x - cardBounds.x - 16)).toBeLessThanOrEqual(1)
    expect(Math.abs(trayBounds.y + trayBounds.height - cardBounds.y - 12)).toBeLessThanOrEqual(1)
    for (const control of [projectPicker, workspace]) {
      const bounds = (await control.boundingBox())!
      expect(bounds.height).toBeGreaterThanOrEqual(44)
      expect(bounds.x).toBeGreaterThanOrEqual(trayBounds.x)
      expect(bounds.x + bounds.width).toBeLessThanOrEqual(trayBounds.x + trayBounds.width)
      // 2px 焦点环和 2px 外移都要留在卡片上沿之外
      expect(bounds.y + bounds.height + 4).toBeLessThanOrEqual(cardBounds.y)
    }
    expect(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= document.documentElement.clientWidth,
      ),
    ).toBe(true)
    // 保留自动分支名，后续权限请求不依赖显式分支是否已存在
    await workspace.click()
    await page.getByTestId('new-session-branch').fill('')
    await page.keyboard.press('Escape')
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

    // 两行卡片：文字用满宽度，工具栏的所有按钮在它下面；高度增加不改变右下角的锚点
    const textBounds = (await input.boundingBox())!
    const toolbarBounds = (await page.getByTestId('composer-toolbar').boundingBox())!
    expect(textBounds.width).toBeGreaterThanOrEqual(c.width - 2)
    expect(textBounds.y + textBounds.height).toBeLessThanOrEqual(toolbarBounds.y)
    expect(c.height).toBeGreaterThanOrEqual(85)
    const stopBounds = (await page.getByTestId('composer-stop').boundingBox())!
    expect(stopBounds.y).toBeGreaterThanOrEqual(toolbarBounds.y)
    expect(stopBounds.height).toBe(40)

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
