/**
 * 流程库、大纲编辑器、派发和待处理（docs/spec/web.md § 17）。真 hub、共享 daemon、mock agent 和真实 git。
 * 检查命令只经本机 CLI 定义和删除（cli.md § 3.11）。定义、移动步骤、开始运行和答复都走网页。
 */
import { randomBytes } from 'node:crypto'

import { expect, test, type Locator, type Page } from '@playwright/test'

import { runCli } from '../helpers/cli.js'
import { flowDispatchDialog } from '../helpers/flows.js'
import { commitFile, waitForProjectGit } from '../helpers/git.js'
import { containsText, exactText, texts } from '../helpers/i18n.js'
import { readState } from '../helpers/state.js'
import { cliJson } from '../helpers/twin.js'
import {
  CONNECT_TIMEOUT,
  TURN_TIMEOUT,
  pairNewBrowser,
  type PairedBrowser,
  chooseOption,
} from '../helpers/ui.js'

const RUN = randomBytes(3).toString('hex')
const PROJECT = `e2e-flows-${RUN}`
const projectArgs = ['--project', PROJECT]
const FLOW = `Inspect files ${RUN}`
const TITLE = `e2e-${RUN} inspect the repository`
const CHECK = 'git-version'
const QUESTION = 'Should we inspect the files?'
const FIRST = 'Go ahead'
const SECOND = 'Skip inspection'
const ANSWER = 'Focus on the README.'
const CONDITION = 'If Decision’s choice is go_ahead'
const PROMPT = 'Describe the contents of README.md.'
const ready = { timeout: CONNECT_TIMEOUT }
const bound = exactText('flows.worstCase_one', { count: '1' })
const checkCommand = (action: 'set' | 'rm', ...args: string[]) =>
  runCli(readState(), ['--local', 'flow', 'check', action, PROJECT, CHECK, ...args])

type Id = { id: string }

async function expectCommand(scope: Locator) {
  const line = scope.locator('p').filter({ hasText: CHECK })
  await expect(line.locator('code')).toBeVisible(ready)
  await expect(line.locator('code')).toHaveText('git --version')
  await expect(line).toContainText(containsText('flows.minutes', { n: '1' }))
}

test.describe.serial('流程', () => {
  test.describe.configure({ timeout: 120_000 })
  let device: PairedBrowser
  let page: Page
  let flowId = ''
  let checkDefined = false
  const todoIds: string[] = []

  test.beforeAll(async ({ browser }) => {
    const state = readState()
    test.skip(!state.daemonStarted, 'needs the e2e daemon (E2E_SKIP_DAEMON=1 was set)')
    device = await pairNewBrowser(browser, state, {
      deviceName: 'e2e-flows',
      contextOptions: { locale: 'en-US' },
    })
    page = device.page
  })

  test.afterAll(async () => {
    await device?.context.close()
    const state = readState()
    if (!state.daemonStarted) return
    const clean = (args: string[]) => runCli(state, args).catch(() => undefined)
    // 先删项以取消可能还在等人的运行。会话不在 Todo.sessions 里，worktree 也归运行（daemon.md § 30.11）。
    for (const id of todoIds) await clean(['todo', 'rm', id])
    if (checkDefined) await checkCommand('rm').catch(() => undefined)
    if (flowId) await clean(['flow', 'rm', flowId])
    if (!todoIds.length) return
    const { sessions } = await cliJson<{ sessions: Id[] }>(state, ['ls', ...projectArgs])
    for (const s of sessions) await clean(['delete', s.id, '--yes'])
    const { worktrees } = await cliJson<{ worktrees: Id[] }>(state, ['worktrees', ...projectArgs])
    for (const w of worktrees)
      await clean(['worktrees', 'remove', w.id, '--delete-branch', '--yes'])
  })

  const button = (key: string) => page.getByRole('button', { name: exactText(key) })
  const menuItem = (key: string) => page.getByRole('menuitem', { name: exactText(key) })
  const field = (key: string) => page.getByLabel(exactText(key))
  const actions = (name: string) =>
    page.getByRole('button', { name: exactText('flows.actions', { name }) })
  // 没有标题的步骤按种类命名，它的行菜单是「<种类> 的操作」。
  const kindActions = (kind: string) =>
    page.getByRole('button', {
      name: new RegExp(
        texts(`flows.kind.${kind}`)
          .map((name) => exactText('flows.actions', { name }).source)
          .join('|'),
      ),
    })
  // 角色是紧凑的卡片，点开才有 agent、模式这些字段；没有显示名的角色叫「角色 n」。
  const firstRole = () =>
    page.getByRole('button', { name: containsText('flows.roleN', { n: '1' }) })
  const outline = () => page.getByRole('list').filter({ has: actions('Decision') })
  const branches = () => outline().getByRole('list')
  // 卡片本身在前，「<种类> 的操作」在卡片里面、排在后面。
  const agentStep = () =>
    branches()
      .first()
      .getByRole('button', { name: containsText('flows.kind.agent') })
      .first()

  async function add(kind: 'gate' | 'choice' | 'agent' | 'check') {
    // 外层的添加按钮在所有分支之后；agent 放进第一个分支。
    const buttons = button('flows.addStep')
    await (kind === 'agent' ? buttons.first() : buttons.last()).click()
    if (kind === 'choice') {
      await menuItem('flows.more').press('ArrowRight')
      await menuItem('flows.kind.choice').press('Enter')
    } else await menuItem(`flows.kind.${kind}`).click()
  }

  async function save() {
    await expect(page.getByText(bound)).toBeVisible(ready)
    await expect(page.getByText(exactText('flows.fix'))).toHaveCount(0)
    await expect(button('common.save')).toBeEnabled(ready)
    await button('common.save').click()
    await expect(
      page.getByRole('status').filter({ hasText: exactText('flows.saved') }),
    ).toBeVisible(ready)
  }

  async function expectOutline() {
    await expect(field('flows.name')).toHaveValue(FLOW, ready)
    const rows = outline().locator(':scope > li')
    // 三个顶层步骤，最后一行是添加按钮。只看展平的文字分不出检查究竟在哪一层。
    await expect(rows).toHaveCount(4)
    await expect(rows.nth(0)).toContainText(QUESTION)
    await expect(rows.nth(1).getByText(CONDITION, { exact: true })).toBeVisible()
    await expect(branches()).toHaveCount(2)
    await expect(agentStep()).toBeVisible()
    await expect(branches().last()).toHaveText(exactText('flows.addStep'))
    await expect(rows.nth(2)).toContainText(CHECK)
    await expect(rows.nth(3)).toHaveText(exactText('flows.addStep'))
  }

  test('a. 流程是第三个标签，内置模板只读', async () => {
    // 当前页的标签总在。先从规则页看入口，再进流程库。
    await page.goto('/rules')
    const tabs = page.getByTestId('twin-rules-tabs')
    await expect(tabs.getByRole('link')).toHaveText(
      ['twin.title', 'rules.title', 'flows.title'].map((key) => exactText(key)),
      ready,
    )
    const flows = tabs.getByTestId('twin-rules-tab-flows')
    await flows.click()
    await expect(page).toHaveURL(/\/flows$/)
    await expect(flows).toHaveAttribute('aria-current', 'page')
    // 内置模板和自己的流程分两段；模板行标「只读」。
    const templates = page.getByRole('region', { name: exactText('flows.template') })
    const builtin = templates.getByRole('link', { name: containsText('flows.builtin.name') })
    await expect(builtin).toContainText(containsText('flows.readOnly'), ready)
    await expect(templates.getByRole('button', { name: exactText('flows.basedOn') })).toBeVisible()
    await builtin.click()
    // 名字是标题文字，只读说明是页首横幅；面包屑最后一段是流程名，旁边标「内置模板 · 只读」。
    await expect(page.getByText(containsText('flows.builtinNote'))).toBeVisible(ready)
    await expect(
      page.getByRole('heading', { level: 2, name: exactText('flows.builtin.name') }),
    ).toBeVisible()
    await expect(
      page.getByRole('heading', { level: 1, name: exactText('flows.builtin.name') }),
    ).toBeVisible()
    await expect(page.getByTestId('flow-mark')).toHaveText(exactText('flows.markBuiltin'))
    await expect(field('flows.name')).toHaveCount(0)
    await expect(button('flows.copyToEdit')).toBeVisible()
    // 只读的流程照样能展开一步查看，控件禁用。
    await page
      .getByRole('button', { name: containsText('flows.kind.agent') })
      .first()
      .click()
    await expect(field('flows.prompt')).toBeDisabled()
    await expect(button('common.save')).toHaveCount(0)
  })

  test('b. 本机定义的检查命令按项目列在流程库里', async () => {
    const state = readState()
    const args = ['projects', 'create', PROJECT, '--git']
    const { path } = await cliJson<{ path: string }>(state, args)
    commitFile(state, path, 'README.md', '# Sample\n', 'initial commit')
    // 新建时节点可能缓存了还没有提交的 git 信息。
    await expect.poll(() => waitForProjectGit(state, PROJECT), ready).toBe(true)
    await checkCommand('set', '--time-limit', '1m', '--', 'git', '--version')
    checkDefined = true
    await page.goto('/flows')
    await page.getByText(exactText('flows.checks')).click(ready)
    const heading = page.getByRole('heading', { name: PROJECT, exact: true })
    // 展开后每个项目一节；取不再套着别的 section 的那一节
    const group = page.locator('section:not(:has(section))').filter({ has: heading })
    await expectCommand(group)
    await expect(group.getByRole('button')).toHaveCount(0)
  })

  test('c. 提问、按答案走分支、检查；等节点校验后保存，从流程库重开', async () => {
    // 「新建流程」先选起点。
    await button('flows.new').click()
    await button('flows.blankStart').click()
    await field('flows.name').fill(FLOW)
    // daemon 总会加上 “This run’s branch…”。mock 的 ask 模式见到 run 就等审批，plan 模式不会。
    await firstRole().click()
    await chooseOption(field('options.agent'), 'mock')
    await chooseOption(field('flows.mode'), 'plan')
    await kindActions('agent').click()
    await menuItem('flows.delete').click()
    await page
      .getByRole('dialog')
      .getByRole('button', { name: exactText('flows.delete') })
      .click()

    await add('gate')
    await field('flows.stepTitle').fill('Decision')
    await chooseOption(field('flows.form'), 'question')
    await field('flows.question').fill(QUESTION)
    for (const [i, label] of [FIRST, SECOND].entries()) {
      await button('flows.addOption').click()
      const option = page.getByLabel(`Option ${i + 1}`, { exact: true })
      await option.fill(label)
      await option.blur() // 失焦时按显示名生成选项的值。
    }

    await add('choice')
    await button('flows.addComparison').click()
    await chooseOption(field('flows.reference'), { label: 'Decision · choice' })
    await chooseOption(field('flows.operator'), 'eq')
    await chooseOption(field('flows.value'), 'go_ahead')
    await add('agent')
    // mock 只回显消息，不声明需要 anycon-output 的输出。
    await field('flows.prompt').fill('Describe this repository.')
    await add('check')
    await field('flows.checkName').fill(CHECK)
    await save()
    await expect(page).toHaveURL(/\/flows\/[^/]+\/[0-9a-f-]{36}$/)
    flowId = new URL(page.url()).pathname.split('/').pop()!
    await page.goto('/flows')
    const saved = page.getByRole('link', { name: FLOW })
    await expect(saved).toBeVisible(ready)
    await saved.click()
    await expectOutline()
  })

  test('d. 检查上移经过「否则」进入条件分支，再下移回顶层；保存刷新后顺序不变', async () => {
    // 每次移入另一块都等这份大纲通过节点校验（web.md § 17.5）。
    for (const [direction, target] of [
      ['up', branches().last()],
      ['up', branches().first()],
      ['down', branches().last()],
      ['down', outline().locator(':scope > li').nth(2)],
    ] as const) {
      await kindActions('check').click()
      await menuItem(`flows.${direction}`).click()
      await expect(target).toContainText(CHECK)
      await expect(page.getByText(bound)).toBeVisible(ready)
    }
    await expectOutline()
    // 回到原来的结构可能已没有改动。改一句说明，让第二次保存也能在重读后核实。
    await agentStep().click()
    await field('flows.prompt').fill(PROMPT)
    await save()
    await page.reload()
    await expectOutline()
    await agentStep().click()
    await expect(field('flows.prompt')).toHaveValue(PROMPT)
  })

  async function dispatchDialog(title: string) {
    return flowDispatchDialog(page, PROJECT, FLOW, title, todoIds)
  }

  test('e. 从清单项派发，写明检查命令和审批规则，开始后等人回答', async () => {
    const dialog = await dispatchDialog(TITLE)
    await expectCommand(dialog)
    await expect(dialog.getByText(exactText('flows.checkWarning'))).toBeVisible()
    const start = dialog.getByRole('button', { name: exactText('flows.start') })
    await expect(start).toBeEnabled(ready)
    await start.click()
    await expect(dialog).toHaveCount(0, ready)
    await expect(
      page.getByTestId('flow-run').getByText(exactText('flows.runStatus.waiting')),
    ).toBeVisible(ready)
  })

  test('f. 在待处理里选第一项并补充说明', async () => {
    await page.goto('/inbox')
    const row = page
      .locator('[data-testid="inbox-row"][data-kind="flow_gate"]')
      .filter({ hasText: TITLE })
    await expect(row).toBeVisible(ready)
    await row.getByTestId('inbox-row-main').click()
    const detail = page.locator('[data-testid="inbox-detail"][data-kind="flow_gate"]')
    await expect(detail.getByText(QUESTION, { exact: true })).toBeVisible(ready)
    const options = detail.getByRole('radiogroup', { name: QUESTION })
    await expect(options.getByRole('radio')).toHaveCount(2)
    await expect(options.getByRole('radio', { name: SECOND })).toBeVisible()
    const submit = detail.getByRole('button', { name: exactText('flows.continue') })
    await expect(submit).toBeDisabled()
    await options.getByRole('radio', { name: FIRST }).click()
    await detail.getByLabel(exactText('flows.extra')).fill(ANSWER)
    await submit.click()
    await expect(row).toHaveCount(0, ready)
  })

  test('g. 运行结束，清单项待验收；核对回答、分支、会话和检查输出', async () => {
    await page.goto('/todos')
    const row = page
      .getByTestId('todos-group-review')
      .getByTestId('todo-row')
      .filter({ hasText: TITLE })
    await expect(row).toBeVisible(ready)
    await row.getByTestId('todo-main').click()
    const detail = page.getByTestId('todo-detail')
    await expect(detail.getByTestId('todo-activity')).toHaveAttribute('data-state', 'review')
    const run = detail.getByTestId('flow-run')
    await expect(run.getByText(exactText('flows.runStatus.done'))).toBeVisible(ready)
    const rows = run.getByRole('list', { name: exactText('flows.outline') }).locator(':scope > li')
    await expect(rows).toHaveCount(3, ready)
    const gate = rows.nth(0)
    for (const text of [QUESTION, FIRST, ANSWER])
      await expect(gate.getByText(text, { exact: true })).toBeVisible()
    const choice = rows.nth(1)
    await expect(choice.locator('p').filter({ hasText: CONDITION })).toContainText(
      containsText('flows.chosen'),
    )
    const agent = choice.locator('ol > li')
    await expect(agent.getByText('agent', { exact: true })).toBeVisible()
    await expect(agent.getByText(exactText('flows.execStatus.ok'))).toBeVisible()
    const check = rows.nth(2)
    await expect(check).toContainText(CHECK)
    await expect(check.getByText(exactText('flows.pass'))).toBeVisible()
    await check.getByText(exactText('flows.output')).click()
    const output = check.getByRole('region', { name: exactText('flows.output') })
    await expect(output).toBeVisible()
    await expect(output).toContainText('[exit code 0]')
    await agent.getByRole('link', { name: exactText('inbox.openSession') }).click()
    await expect(page).toHaveURL(/\/s\/sess_[0-9A-Za-z]+$/, ready)
    await expect(page.getByTestId('message-assistant').first()).toContainText(PROMPT, {
      timeout: TURN_TIMEOUT,
    })
  })

  test('h. 本机删除检查命令后，另一项选同一流程会提示缺少检查，不能开始', async () => {
    await checkCommand('rm')
    checkDefined = false
    const dialog = await dispatchDialog(`e2e-${RUN} missing check`)
    await expect(dialog.getByText(exactText('flows.missingChecks', { names: CHECK }))).toBeVisible(
      ready,
    )
    await expect(dialog.getByText(exactText('flows.checkCommand'))).toBeVisible()
    await expect(dialog.getByRole('button', { name: exactText('flows.start') })).toBeDisabled()
  })
})
