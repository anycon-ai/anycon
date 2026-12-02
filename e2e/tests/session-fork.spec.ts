/** 用 mock agent 从网页分叉，来源历史按分叉水位读取。 */
import { expect, test } from '@playwright/test'
import { runCli } from '../helpers/cli.js'
import { readState } from '../helpers/state.js'
import { nodeBase, pairNewBrowser, TURN_TIMEOUT } from '../helpers/ui.js'

test('fork a mock session with its own first message and open the source history', async ({
  browser,
}) => {
  const state = readState()
  test.skip(!state.daemonStarted, 'needs the e2e daemon (E2E_SKIP_DAEMON=1 was set)')
  const paired = await pairNewBrowser(browser, state, { deviceName: 'e2e-session-fork' })
  const { page } = paired
  const sourcePrompt = 'Original conversation for the fork'
  const firstPrompt = 'Continue with a separate approach'
  try {
    const sourceId = (
      await runCli(state, ['new', '--agent', 'mock', '--no-wait', sourcePrompt])
    ).trim()
    await page.goto(`${nodeBase(page)}/s/${sourceId}`)
    await expect(page.getByTestId('session-status')).toHaveAttribute('data-status', 'idle', {
      timeout: TURN_TIMEOUT,
    })
    await expect(page.getByTestId('message-assistant').first()).toBeVisible()
    await page.getByTestId('session-more').click()
    await page.getByTestId('menu-session-fork').click()
    const dialog = page.getByRole('dialog')
    await dialog.getByRole('textbox').fill(firstPrompt)
    await dialog.getByRole('button', { name: /fork session/i }).click()
    const origin = page.getByTestId('fork-origin')
    await expect(origin.getByRole('link')).toHaveAttribute('href', new RegExp(`/s/${sourceId}$`))
    await expect(page.getByTestId('message-user').filter({ hasText: firstPrompt })).toBeVisible({
      timeout: TURN_TIMEOUT,
    })
    await expect(page.getByTestId('message-user').filter({ hasText: sourcePrompt })).toHaveCount(0)
    await page.getByTestId('fork-history-toggle').click()
    await expect(
      page
        .getByTestId('fork-history')
        .getByTestId('message-user')
        .filter({ hasText: sourcePrompt }),
    ).toBeVisible({ timeout: TURN_TIMEOUT })
    const cliFork = JSON.parse(await runCli(state, ['fork', sourceId, '--here', '--json'])) as {
      id: string
      last_seq: number
      forked_from: { session_id: string }
    }
    expect(cliFork.id).not.toBe(sourceId)
    expect(cliFork.last_seq).toBe(0)
    expect(cliFork.forked_from.session_id).toBe(sourceId)
  } finally {
    await paired.context.close()
  }
})
