/** 回退 mock 会话、展开已回退的历史，并把提示词改后重发。 */
import { expect, test } from '@playwright/test'
import { runCli } from '../helpers/cli.js'
import { readState } from '../helpers/state.js'
import { nodeBase, pairNewBrowser, TURN_TIMEOUT } from '../helpers/ui.js'

test('rewind a turn and reuse its text in the composer', async ({ browser }) => {
  const state = readState()
  test.skip(!state.daemonStarted, 'needs the e2e daemon')
  const paired = await pairNewBrowser(browser, state, { deviceName: 'e2e-session-rewind' })
  const { page } = paired
  const prompt = 'Original rewind prompt'
  try {
    const id = (await runCli(state, ['new', '--agent', 'mock', '--no-wait', prompt])).trim()
    await page.goto(`${nodeBase(page)}/s/${id}`)
    await expect(page.getByTestId('message-assistant').first()).toBeVisible({
      timeout: TURN_TIMEOUT,
    })
    await page.getByRole('button', { name: 'Rewind to here' }).click()
    await page.getByRole('dialog').getByRole('button', { name: 'Rewind', exact: true }).click()
    const input = page.getByTestId('composer-input')
    await expect(input).toHaveValue(prompt)
    const folded = page.getByRole('button', { name: 'Rewound 1 message' })
    await expect(folded).toBeVisible()
    await folded.click()
    await expect(page.getByTestId('rewound-history').getByTestId('message-user')).toContainText(
      prompt,
    )
    await input.fill('Revised rewind prompt')
    await page.getByTestId('composer-send').click()
    await expect(
      page.getByTestId('message-user').filter({ hasText: 'Revised rewind prompt' }),
    ).toBeVisible({ timeout: TURN_TIMEOUT })
  } finally {
    await paired.context.close()
  }
})
