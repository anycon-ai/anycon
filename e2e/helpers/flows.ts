/** 流程用例共用的清单派发表单：建项走 CLI，选流程和开始运行走网页。 */
import { expect, type Page } from '@playwright/test'

import { exactText } from './i18n.js'
import { readState } from './state.js'
import { cliJson } from './twin.js'
import { CONNECT_TIMEOUT, chooseOption, expectChosen } from './ui.js'

export async function flowDispatchDialog(
  page: Page,
  project: string,
  flow: string,
  title: string,
  todoIds: string[],
) {
  const ready = { timeout: CONNECT_TIMEOUT }
  const todo = await cliJson<{ id: string }>(readState(), [
    'todo',
    'add',
    title,
    '--project',
    project,
  ])
  todoIds.push(todo.id)
  await page.goto('/todos')
  const row = page.getByTestId('todo-row').filter({ hasText: title })
  await expect(row).toBeVisible(ready)
  await row.getByTestId('todo-main').click()
  await page.getByTestId('todo-dispatch').click()
  const dialog = page.getByTestId('dispatch-dialog')
  await expectChosen(dialog.getByTestId('dispatch-project'), project, ready)
  await expect(dialog.getByTestId('dispatch-workspace-worktree')).toBeChecked(ready)
  await chooseOption(
    dialog.getByRole('combobox', { name: exactText('flows.choose') }),
    { label: flow },
    ready,
  )
  await expectChosen(
    dialog.getByRole('combobox', { name: exactText('flows.roleAgent', { role: 'role' }) }),
    'mock',
    ready,
  )
  return dialog
}
