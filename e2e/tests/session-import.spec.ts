// 从项目页接管 mock 的终端会话，再向同一个原生会话发送消息。
import { expect, test } from '@playwright/test'
import { mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { runCli } from '../helpers/cli.js'
import { readState } from '../helpers/state.js'
import {
  expectNodeOnline,
  nodeBase,
  pairNewBrowser,
  TURN_TIMEOUT,
  chooseOption,
} from '../helpers/ui.js'

test('take over a terminal session from its project', async ({ browser }, testInfo) => {
  const state = readState()
  test.skip(!state.daemonStarted, 'needs the e2e daemon')
  const project = `terminal-import-${testInfo.retry}`
  mkdirSync(join(state.workspaceDir, project), { recursive: true })
  const paired = await pairNewBrowser(browser, state, { deviceName: 'e2e-session-import' })
  const { page } = paired
  const list = async () =>
    JSON.parse(
      await runCli(state, ['native', 'ls', '--project', project, '--agent', 'mock', '--json']),
    ) as {
      sessions: { agent_session_id: string; imported_session_id?: string; title?: string }[]
    }
  try {
    const before = (await list()).sessions.find((s) => s.title === 'Mock terminal session 1')
    if (!before) throw new Error('mock terminal session is missing')
    expect(before.imported_session_id).toBeUndefined()
    const projectUrl = `${nodeBase(page)}/p/${project}`
    await page.goto(projectUrl)
    await expectNodeOnline(page)
    await page.getByTestId('project-native-import').click()
    const dialog = page.getByTestId('native-import-dialog')
    await chooseOption(dialog.getByRole('combobox', { name: 'Agent' }), 'mock')
    await expect(dialog).toContainText('Anycon cannot detect an open terminal session')
    await dialog.getByText('Mock terminal session 1', { exact: true }).click()
    await dialog.getByRole('button', { name: 'Import session' }).click()
    await expect(page.getByTestId('native-import-origin')).toContainText(
      'Earlier messages are outside this anycon history',
    )
    await expect(page.getByTestId('message-user')).toHaveCount(0)
    const sessionId = new URL(page.url()).pathname.split('/').at(-1)
    expect(
      (await list()).sessions.find((s) => s.agent_session_id === before.agent_session_id)
        ?.imported_session_id,
    ).toBe(sessionId)

    const prompt = 'Continue in anycon'
    await page.getByTestId('composer-input').fill(prompt)
    await page.getByTestId('composer-send').click()
    await expect(page.getByTestId('message-user').filter({ hasText: prompt })).toBeVisible({
      timeout: TURN_TIMEOUT,
    })
    await expect(page.getByTestId('message-assistant').first()).toBeVisible({
      timeout: TURN_TIMEOUT,
    })

    await page.goto(projectUrl)
    await expectNodeOnline(page)
    await page.getByTestId('project-native-import').click()
    await chooseOption(dialog.getByRole('combobox', { name: 'Agent' }), 'mock')
    const existing = page.getByRole('link', { name: /already in anycon/i })
    await expect(existing).toHaveAttribute('href', new RegExp(`/s/${sessionId}$`))
    await existing.click()
    await expect(page.getByTestId('native-import-origin')).toBeVisible()

    const copy = JSON.parse(
      await runCli(state, [
        'native',
        'import',
        before.agent_session_id,
        '--project',
        project,
        '--agent',
        'mock',
        '--copy',
        '--json',
      ]),
    ) as {
      id: string
      last_seq: number
      agent_session_id?: string
      imported_from: { copy: boolean }
    }
    expect(copy.id).not.toBe(sessionId)
    expect(copy.last_seq).toBe(0)
    expect(copy.imported_from.copy).toBe(true)
    expect(copy.agent_session_id).toBeUndefined()
  } finally {
    await paired.context.close()
  }
})
