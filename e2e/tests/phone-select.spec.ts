/** 粗指针使用系统选择器；共享下拉 helper 在真实项目的工作位置里选择基准分支。 */
import { expect, test } from '@playwright/test'

import { git, makeRepoProject } from '../helpers/git.js'
import { readState } from '../helpers/state.js'
import { CONNECT_TIMEOUT, chooseOption, expectChosen, pairNewBrowser } from '../helpers/ui.js'

test('手机：原生下拉通过共享 helper 选择工作位置的基准分支', async ({ browser }) => {
  test.setTimeout(120_000)
  const state = readState()
  const project = `phone-select-${Date.now()}`
  const dir = makeRepoProject(state, project)
  const branch = 'phone-select-base'
  git(state, dir, 'branch', branch)
  const device = await pairNewBrowser(browser, state, {
    deviceName: 'Phone Select',
    contextOptions: { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true },
  })
  const page = device.page
  try {
    const node = new URL(page.url()).pathname.match(/^\/n\/[^/]+/)![0]
    await page.goto(`${node}/new?project=${project}`)
    await expect(page.getByTestId('composer-input')).toBeVisible({ timeout: CONNECT_TIMEOUT })
    await expect(page.getByTestId('new-session-workspace-button')).toBeVisible({
      timeout: CONNECT_TIMEOUT,
    })
    await page.getByTestId('new-session-workspace-button').click()
    await page.getByTestId('new-session-workspace-worktree').click()
    const select = page.getByTestId('new-session-base')
    await expect(select).toBeEnabled({ timeout: CONNECT_TIMEOUT })
    expect(await page.evaluate(() => matchMedia('(pointer: coarse)').matches)).toBe(true)
    expect(await select.evaluate((element) => element.tagName)).toBe('SELECT')
    await chooseOption(select, { label: branch }, { timeout: CONNECT_TIMEOUT })
    await expectChosen(select, branch)
    await chooseOption(select, 'main')
    await expectChosen(select, 'main')
  } finally {
    await device.context.close()
  }
})
