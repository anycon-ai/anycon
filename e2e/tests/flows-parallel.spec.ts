/**
 * 并行编辑、名额、合并和冲突恢复（web.md § 17.7，daemon.md § 30.21）。
 * 真 hub、共享 daemon、mock agent、真实 git。mock 的权限请求作为写入前的屏障。
 */
import { randomBytes } from 'node:crypto'
import { existsSync, readFileSync, realpathSync } from 'node:fs'
import { join, resolve } from 'node:path'

import { expect, test, type Locator, type Page } from '@playwright/test'

import type {
  FlowConfigGetResult,
  FlowRun,
  FlowRunGetResult,
  PermissionListResult,
} from '../../packages/protocol/src/generated.js'
import { runCli } from '../helpers/cli.js'
import { flowDispatchDialog } from '../helpers/flows.js'
import { commitFile, git, waitForProjectGit, writeFile } from '../helpers/git.js'
import { containsText, exactText, texts } from '../helpers/i18n.js'
import { readState } from '../helpers/state.js'
import { cliJson } from '../helpers/twin.js'
import {
  CONNECT_TIMEOUT,
  pairNewBrowser,
  type PairedBrowser,
  chooseOption,
  expectChosen,
} from '../helpers/ui.js'

const RUN = randomBytes(3).toString('hex')
const PROJECT = `e2e-parallel-${RUN}`
const FLOW = `Together ${RUN}`
const BLOCK = 'Two independent tasks'
const PARTS = ['Files', 'Review']
const SHARED = 'shared.txt'
const BASE = 'base\n'
const FIRST = 'first part\n'
const SECOND = 'second part\n'
const RESOLVED = 'both parts resolved by user\n'
const ready = { timeout: CONNECT_TIMEOUT }
const parallelBound = exactText('flows.parallelBound', { n: '2' })

test.describe.serial('并行流程', () => {
  test.describe.configure({ timeout: 120_000 })
  let device: PairedBrowser
  let page: Page
  let projectPath = ''
  let flowId = ''
  let editorUrl = ''
  let originalConfig: FlowConfigGetResult['config'] | undefined
  const todoIds: string[] = []
  const snapshots = new Map<string, FlowRunGetResult>()

  // SessionWorktree.path 相对项目目录（protocol/src/session.rs），不能相对 Playwright 的 cwd。
  const worktreePath = (path: string) => resolve(projectPath, path)
  const lanePaths = (run: FlowRun) =>
    run.lanes!.map((l) => realpathSync(worktreePath(l.worktree!.path)))

  const button = (key: string) => page.getByRole('button', { name: exactText(key) })
  const field = (key: string) => page.getByLabel(exactText(key))
  const menu = (key: string) => page.getByRole('menuitem', { name: exactText(key) })
  const actions = (name: string) =>
    page.getByRole('button', {
      name: exactText('flows.actions', { name }),
    })
  const partName = (index: number) => exactText('flows.parallelPartTitle', { title: PARTS[index]! })
  const runView = () => page.getByTestId('flow-run')
  const part = (index: number) => runView().getByText(partName(index)).locator('..').locator('..')

  test.beforeAll(async ({ browser }) => {
    const state = readState()
    test.skip(!state.daemonStarted, 'needs the e2e daemon (E2E_SKIP_DAEMON=1 was set)')
    originalConfig = (await cliJson<FlowConfigGetResult>(state, ['flow', 'config'])).config
    const project = await cliJson<{ path: string }>(state, ['projects', 'create', PROJECT, '--git'])
    projectPath = project.path
    commitFile(state, projectPath, 'README.md', '# Parallel example\n', 'initial commit')
    commitFile(state, projectPath, SHARED, BASE, 'shared conflict base')
    await expect.poll(() => waitForProjectGit(state, PROJECT), ready).toBe(true)
    device = await pairNewBrowser(browser, state, {
      deviceName: 'e2e-flows-parallel',
      contextOptions: { locale: 'en-US' },
    })
    page = device.page
  })

  test.afterAll(async () => {
    await device?.context.close()
    const state = readState()
    if (!state.daemonStarted) return
    const clean = (args: string[]) => runCli(state, args).catch(() => undefined)
    for (const id of todoIds) await clean(['todo', 'rm', id])
    if (flowId) await clean(['flow', 'rm', flowId])
    if (todoIds.length) {
      const { sessions } = await cliJson<{ sessions: { id: string }[] }>(state, [
        'ls',
        '--project',
        PROJECT,
      ])
      for (const s of sessions) await clean(['delete', s.id, '--yes'])
      const { worktrees } = await cliJson<{ worktrees: { id: string }[] }>(state, [
        'worktrees',
        '--project',
        PROJECT,
      ])
      for (const w of worktrees)
        await clean(['worktrees', 'remove', w.id, '--delete-branch', '--yes'])
    }
    if (originalConfig)
      await clean(['flow', 'config', '--max-sessions', String(originalConfig.max_sessions)])
  })

  async function save() {
    await expect(page.getByText(parallelBound)).toBeVisible(ready)
    await expect(page.getByText(exactText('flows.fix'))).toHaveCount(0)
    await expect(button('common.save')).toBeEnabled(ready)
    await button('common.save').click()
    await expect(
      page.getByRole('status').filter({ hasText: exactText('flows.saved') }),
    ).toBeVisible(ready)
  }

  async function slots(count: number) {
    await page.goto('/flows')
    await button('flows.settings').click(ready)
    await field('flows.slots').fill(String(count))
    await button('common.save').click()
    await expect
      .poll(
        async () =>
          (await cliJson<FlowConfigGetResult>(readState(), ['flow', 'config'])).config.max_sessions,
        ready,
      )
      .toBe(count)
  }

  async function detail(id: string) {
    const snapshot = await cliJson<FlowRunGetResult>(readState(), ['flow', 'status', id])
    snapshots.set(id, snapshot)
    return snapshot
  }

  async function diagnose(id: string, error: unknown, evidence: Record<string, unknown>) {
    // 失败发生在 UI 等待时也读一次当前状态；CLI 不可用时保留 poll 最近拿到的快照。
    let snapshot = snapshots.get(id)
    let refreshError: string | undefined
    try {
      const out = await runCli(readState(), ['flow', 'status', id, '--json'], { timeoutMs: 5_000 })
      snapshot = JSON.parse(out.trim().split('\n').at(-1)!) as FlowRunGetResult
    } catch (cause) {
      refreshError = String(cause)
    }
    const observations = await Promise.allSettled([
      runCli(readState(), ['pending', '--json'], { timeoutMs: 5_000 }),
      runCli(readState(), ['ls', '--project', PROJECT, '--json'], { timeoutMs: 5_000 }),
    ])
    const observed = (index: number): unknown => {
      const result = observations[index]!
      if (result.status === 'rejected') return { error: String(result.reason) }
      try {
        return JSON.parse(result.value.trim().split('\n').at(-1)!) as unknown
      } catch (cause) {
        return { error: String(cause), output: result.value }
      }
    }
    const state = {
      id,
      error: String(error),
      refreshError: refreshError ?? null,
      run: snapshot
        ? {
            status: snapshot.run.status,
            pause: snapshot.run.pause ?? null,
            hold: snapshot.run.hold ?? null,
            worktree: snapshot.run.worktree ?? null,
            lanes: (snapshot.run.lanes ?? []).map((lane) => ({
              no: lane.no,
              index: lane.index,
              status: lane.status,
              hold: lane.hold ?? null,
              fork_sha: lane.fork_sha,
              worktree: lane.worktree
                ? {
                    path: lane.worktree.path,
                    absolute_path: worktreePath(lane.worktree.path),
                  }
                : null,
            })),
          }
        : null,
      execs:
        snapshot?.execs.map((exec) => ({
          seq: exec.seq,
          node: exec.node,
          status: exec.status,
          lane: exec.lane ?? null,
          session_id: exec.session_id ?? null,
          merge: exec.merge ?? null,
          error: exec.error ?? null,
          input_sha: exec.input_sha ?? null,
          output_sha: exec.output_sha ?? null,
        })) ?? [],
      permissions: observed(0),
      sessions: observed(1),
      evidence,
    }
    const body = JSON.stringify(state, null, 2)
    console.error(`Flow ${id} failed:\n${body}`)
    await test.info().attach(`flow-${id}-failure.json`, { body, contentType: 'application/json' })
  }

  async function withDiagnostics<T>(
    id: string,
    evidence: Record<string, unknown>,
    action: () => Promise<T>,
  ): Promise<T> {
    try {
      return await action()
    } catch (error) {
      try {
        await diagnose(id, error, evidence)
      } catch (cause) {
        console.error(`Cannot attach diagnostics for flow ${id}: ${String(cause)}`)
      }
      throw error
    }
  }

  async function start(title: string) {
    const dialog = await flowDispatchDialog(page, PROJECT, FLOW, title, todoIds)
    await expect(dialog.getByText(parallelBound)).toBeVisible(ready)
    await dialog.getByRole('button', { name: exactText('flows.start') }).click()
    await expect(dialog).toHaveCount(0, ready)
    let run: FlowRun | undefined
    await expect
      .poll(async () => {
        const result = await cliJson<{ runs: FlowRun[] }>(readState(), [
          'flow',
          'runs',
          '--todo',
          todoIds.at(-1)!,
        ])
        run = result.runs[0]
        return run?.id
      }, ready)
      .toBeTruthy()
    return run!
  }

  async function working(id: string) {
    let snapshot: FlowRunGetResult | undefined
    let requests: PermissionListResult['requests'] = []
    await expect
      .poll(async () => {
        snapshot = await detail(id)
        const sessions = snapshot.execs.flatMap((e) => (e.session_id ? [e.session_id] : []))
        requests = (await cliJson<PermissionListResult>(readState(), ['pending'])).requests.filter(
          (r) => sessions.includes(r.session_id),
        )
        return requests.length
      }, ready)
      .toBe(2)
    expect(snapshot!.run.status).toBe('running')
    expect(snapshot!.run.lanes).toHaveLength(2)
    // 写入、清理前都先确认路径确实是 daemon 创建的 Git worktree；不存在时不创建替身目录。
    for (const path of lanePaths(snapshot!.run)) {
      expect(git(readState(), path, 'rev-parse', '--show-toplevel')).toBe(path)
    }
    for (let i = 0; i < 2; i++) {
      await expect(
        part(i).locator(':scope > p').getByText(exactText('flows.parallelStatus.running')),
      ).toBeVisible(ready)
      await expect(part(i).locator('[aria-current="step"]')).toHaveCount(1)
    }
    return { snapshot: snapshot!, requests }
  }

  async function approve(requests: PermissionListResult['requests']) {
    for (const r of requests) await runCli(readState(), ['approve', r.request_id])
  }

  async function review(title: string, id: string) {
    await expect.poll(async () => (await detail(id)).run.status, ready).toBe('done')
    await page.goto('/todos')
    const row = page
      .getByTestId('todos-group-review')
      .getByTestId('todo-row')
      .filter({ hasText: title })
    await expect(row).toBeVisible(ready)
    await row.getByTestId('todo-main').click()
    await expect(page.getByTestId('todo-detail').getByTestId('todo-activity')).toHaveAttribute(
      'data-state',
      'review',
    )
    await expect(runView().getByText(exactText('flows.runStatus.done'))).toBeVisible(ready)
    const result = await detail(id)
    expect(result.has_more).toBe(false)
    expect(result.run.lanes ?? []).toHaveLength(0)
    expect(result.run.worktree).toBeTruthy()
    const detailUrl = page.url()
    await page.getByTestId('todo-review-link').click()
    const branchInfo = page.getByTestId('review-flow-branch')
    await expect(
      branchInfo.getByText(
        exactText('flows.reviewBranch', { branch: result.run.worktree!.branch }),
      ),
    ).toBeVisible(ready)
    await expect(branchInfo.locator('code')).toHaveText(result.run.worktree!.path)
    await page.goto(detailUrl)
    await expect(runView().getByText(exactText('flows.runStatus.done'))).toBeVisible(ready)
    return result
  }

  async function removed(paths: string[]) {
    expect(paths).toHaveLength(2)
    await expect.poll(() => paths.every((p) => !existsSync(p)), ready).toBe(true)
    const registered = git(readState(), projectPath, 'worktree', 'list', '--porcelain')
    for (const path of paths) expect(registered).not.toContain(path)
  }

  test('a. 在更多里加并行，两支各一个 mock agent；保存并通过节点校验', async () => {
    await page.goto('/flows')
    await button('flows.new').click(ready)
    await button('flows.blankStart').click()
    await field('flows.name').fill(FLOW)
    // 角色是紧凑的卡片，点开才有 agent、模式这些字段；没有显示名的角色叫「角色 n」。
    await page.getByRole('button', { name: containsText('flows.roleN', { n: '1' }) }).click()
    await chooseOption(field('options.agent'), 'mock')
    await chooseOption(field('flows.mode'), 'plan')
    // 没有标题的步骤按种类命名，它的行菜单是「<种类> 的操作」。
    await page
      .getByRole('button', {
        name: new RegExp(
          texts('flows.kind.agent')
            .map((name) => exactText('flows.actions', { name }).source)
            .join('|'),
        ),
      })
      .click()
    await menu('flows.delete').click()
    await page
      .getByRole('dialog')
      .getByRole('button', { name: exactText('flows.delete') })
      .click()
    await button('flows.addStep').click()
    await menu('flows.more').press('ArrowRight')
    await menu('flows.kind.parallel').press('Enter')
    await field('flows.stepTitle').fill(BLOCK)
    await expectChosen(field('flows.resolveWhen'), 'pause')
    // 每一支的名字在那一支的标题行下面展开。
    for (let i = 0; i < 2; i++) {
      await page
        .getByRole('button', { name: exactText('flows.parallelPart', { n: String(i + 1) }) })
        .click()
      await page.getByLabel(containsText('flows.branchName'), { exact: false }).fill(PARTS[i]!)
    }
    await expect(page.getByText(exactText('flows.parallelSummary', { n: '2' }))).toBeVisible()
    for (let i = 0; i < 2; i++) {
      const branch = page
        .getByRole('list')
        .filter({ has: actions(BLOCK) })
        .getByRole('list')
        .nth(i)
      await branch.getByRole('button', { name: exactText('flows.addStep') }).click()
      await menu('flows.kind.agent').click()
      await field('flows.stepTitle').fill(`Task ${i + 1}`)
      await field('flows.prompt').fill(i === 0 ? 'slow permission write' : 'slow permission echo')
    }
    await save()
    editorUrl = page.url()
    flowId = new URL(editorUrl).pathname.split('/').pop()!
    await page.reload()
    for (let i = 0; i < 2; i++)
      await expect(page.getByText(partName(i), { exact: false })).toBeVisible(ready)
    const flow = await cliJson<{ bounds: { max_parallel: number }; errors?: unknown[] }>(
      readState(),
      ['flow', 'show', flowId],
    )
    expect(flow.bounds.max_parallel).toBe(2)
    expect(flow.errors ?? []).toEqual([])
  })

  test('b. 一个名额时提示不足仍可开始；改回三个名额', async () => {
    await slots(1)
    const dialog = await flowDispatchDialog(page, PROJECT, FLOW, `e2e-${RUN} capacity`, todoIds)
    await expect(dialog.getByText(parallelBound)).toBeVisible(ready)
    await expect(
      dialog.getByText(containsText('flows.parallelSlots_one', { count: '1' })),
    ).toBeVisible(ready)
    await expect(
      dialog.getByRole('link', { name: exactText('flows.nodeSettings') }),
    ).toHaveAttribute('href', /\/flows#flow-settings-/)
    await expect(dialog.getByRole('button', { name: exactText('flows.start') })).toBeEnabled()
    await dialog.getByRole('button', { name: exactText('common.cancel') }).click()
    await slots(3)
    const enough = await flowDispatchDialog(page, PROJECT, FLOW, `e2e-${RUN} enough`, todoIds)
    await expect(enough.getByText(parallelBound)).toBeVisible(ready)
    await expect(enough.getByText(containsText('flows.parallelSlots_other'))).toHaveCount(0)
    await enough.getByRole('button', { name: exactText('common.cancel') }).click()
  })

  test('c. 一支写文件、一支不改；两支在做到已合并，只有一个合并提交且目录清理', async () => {
    const title = `e2e-${RUN} clean`
    const run = await start(title)
    const { snapshot, requests } = await working(run.id)
    const paths = lanePaths(snapshot.run)
    await approve(requests)
    const result = await review(title, run.id)
    for (let i = 0; i < 2; i++)
      await expect(
        part(i).locator(':scope > p').getByText(exactText('flows.parallelStatus.merged')),
      ).toBeVisible(ready)
    await expect(part(0).getByText(exactText('flows.mergeResult.clean'))).toBeVisible()
    await expect(part(1).getByText(exactText('flows.merge'))).toHaveCount(0)
    expect(result.execs.filter((e) => e.merge)).toHaveLength(1)
    const branch = result.run.worktree!.branch
    expect(
      git(readState(), projectPath, 'rev-list', '--count', '--merges', `main..${branch}`),
    ).toBe('1')
    expect(git(readState(), projectPath, 'show', `${branch}:anycon-mock.txt`)).toBe(
      'mock write turn 1',
    )
    await removed(paths)
  })

  async function conflict(title: string) {
    const run = await start(title)
    const evidence: Record<string, unknown> = { stage: 'waiting for two mock permissions' }
    return withDiagnostics(run.id, evidence, async () => {
      const { snapshot, requests } = await working(run.id)
      const lanes = snapshot.run.lanes!.toSorted((a, b) => a.index - b.index)
      const paths = lanePaths(snapshot.run)
      evidence.stage = 'checking the common fork and tracked conflict base'
      evidence.lanes = lanes
      expect(lanes.map((lane) => lane.index)).toEqual([1, 2])
      expect(lanes[0]!.fork_sha).toBe(lanes[1]!.fork_sha)
      const fork = lanes[0]!.fork_sha
      expect(git(readState(), projectPath, 'show', `${fork}:${SHARED}`)).toBe(BASE.trim())
      const block = snapshot.flow.body.find((step) => step.kind === 'parallel')
      expect(block).toBeDefined()
      expect(block?.resolve).toBeUndefined()

      evidence.stage = 'writing different contents in the actual lane worktrees'
      const setup = lanes.map((lane) => {
        const path = realpathSync(worktreePath(lane.worktree!.path))
        const exec = snapshot.execs.find((e) => e.lane === lane.no && !e.merge)!
        expect(exec.input_sha).toBe(fork)
        expect(git(readState(), path, 'rev-parse', 'HEAD')).toBe(fork)
        expect(git(readState(), path, 'ls-files', '--error-unmatch', SHARED)).toBe(SHARED)
        expect(readFileSync(join(path, SHARED), 'utf8')).toBe(BASE)
        expect(git(readState(), path, 'status', '--porcelain', '--', SHARED)).toBe('')
        // 不提交、不改库。两个审批都还挂起，daemon 不能提前收尾；它随后用 commit_all 提交。
        const content = lane.index === 1 ? FIRST : SECOND
        writeFile(join(path, SHARED), content)
        expect(readFileSync(join(path, SHARED), 'utf8')).toBe(content)
        const diff = git(readState(), path, 'diff', '--no-ext-diff', '--unified=0', '--', SHARED)
        expect(diff).toContain('-base\n')
        expect(diff).toContain(`+${content.trim()}`)
        return { index: lane.index, no: lane.no, path, fork, content, diff }
      })
      evidence.setup = setup
      evidence.stage = 'approving both mock turns'
      await approve(requests)
      evidence.stage = 'waiting for merge_conflict after checkpoint commits'
      await expect
        .poll(async () => (await detail(run.id)).run.pause?.reason, {
          ...ready,
          message: `Flow ${run.id}: both modified lanes must checkpoint and pause on merge_conflict; failure JSON includes the last run/exec state`,
        })
        .toBe('merge_conflict')
      const paused = await detail(run.id)
      evidence.stage = 'verifying both checkpoint commits and the second merge conflict'
      expect(paused.run.status).toBe('paused')
      for (const lane of setup) {
        const exec = paused.execs.find((e) => e.lane === lane.no && !e.merge)!
        expect(exec.status).toBe('ok')
        expect(exec.output_sha).toBeTruthy()
        expect(exec.output_sha).not.toBe(exec.input_sha)
        expect(git(readState(), projectPath, 'show', `${exec.output_sha}:${SHARED}`)).toBe(
          lane.content.trim(),
        )
      }
      const firstMerge = paused.execs.find((e) => e.merge?.index === 1)!
      expect(firstMerge).toMatchObject({ status: 'ok', merge: { how: 'clean' } })
      expect(git(readState(), projectPath, 'show', `${firstMerge.output_sha}:${SHARED}`)).toBe(
        FIRST.trim(),
      )
      const secondMerge = paused.execs.find((e) => e.seq === paused.run.pause?.seq)!
      expect(secondMerge.merge).toMatchObject({ index: 2, conflicts: [SHARED] })
      expect(secondMerge.input_sha).toBe(firstMerge.output_sha)
      await test.info().attach(`flow-${run.id}-conflict-setup.json`, {
        body: JSON.stringify(evidence, null, 2),
        contentType: 'application/json',
      })

      evidence.stage = 'opening the conflict in the inbox'
      await page.goto('/inbox')
      const row = page
        .locator('[data-testid="inbox-row"][data-kind="flow_pause"]')
        .filter({ hasText: title })
      await expect(row).toBeVisible(ready)
      await row.getByTestId('inbox-row-main').click()
      const pending = page.getByTestId('inbox-detail')
      await expect(
        pending.getByText(exactText('flows.mergeConflictPart', { title: BLOCK, n: '2' })),
      ).toBeVisible(ready)
      await pending.getByText(exactText('flows.conflictFiles')).click()
      await expect(
        pending.getByRole('list', { name: exactText('flows.conflictFiles') }),
      ).toHaveText(SHARED)
      // UI 显示协议里的相对路径，本机文件操作用相对项目目录解析后的绝对路径。
      const displayPath = paused.run.worktree!.path
      await expect(pending.locator('code').filter({ hasText: displayPath })).toHaveText(displayPath)
      const path = realpathSync(worktreePath(displayPath))
      expect(git(readState(), path, 'diff', '--name-only', '--diff-filter=U')).toBe(SHARED)
      await expect(
        pending.getByRole('button', { name: exactText('flows.copyMergePath') }),
      ).toBeVisible()
      for (const key of ['flows.mergeAgent', 'flows.mergeResolved', 'flows.mergeDropPart'])
        await expect(pending.getByRole('button', { name: exactText(key) })).toBeEnabled()
      return { id: run.id, paths, path, pending }
    })
  }

  async function pendingButton(pending: Locator, key: string) {
    await pending.getByRole('button', { name: exactText(key) }).click()
  }

  test('d. 冲突进待处理，放弃第二支并确认；只保留第一支的内容', async () => {
    await page.goto(editorUrl)
    // 后面的两次冲突都不让 mock 写文件，只有本机写的 shared.txt 不同。
    for (let i = 0; i < 2; i++) {
      await page
        .getByRole('button', { name: containsText('flows.kind.agent') })
        .filter({ hasText: `Task ${i + 1}` })
        .click()
      await field('flows.prompt').fill('slow permission echo conflict example')
    }
    await save()
    const title = `e2e-${RUN} drop`
    const { id, paths, pending } = await conflict(title)
    await pendingButton(pending, 'flows.mergeDropPart')
    const confirm = page.getByRole('dialog')
    await expect(confirm.getByText(exactText('flows.mergeDropPartNote'))).toBeVisible()
    await confirm.getByRole('button', { name: exactText('flows.mergeDropPart') }).click()
    const result = await review(title, id)
    await expect(
      part(1).locator(':scope > p').getByText(exactText('flows.parallelStatus.dropped')),
    ).toBeVisible(ready)
    const branch = result.run.worktree!.branch
    expect(git(readState(), projectPath, 'show', `${branch}:${SHARED}`)).toBe(FIRST.trim())
    expect(
      git(readState(), projectPath, 'rev-list', '--count', '--merges', `main..${branch}`),
    ).toBe('1')
    const ref = `refs/anycon/flows/${id}/lane-2`
    expect(git(readState(), projectPath, 'show', `${ref}:${SHARED}`)).toBe(SECOND.trim())
    await removed(paths)
  })

  test('e. 在提示的路径解决并 git add，点击已解决，合并行写由你解决', async () => {
    const title = `e2e-${RUN} resolve`
    const { id, paths, path, pending } = await conflict(title)
    // 先验证未解决时的拒绝，不应把仍冲突的运行推进。
    await pendingButton(pending, 'flows.mergeResolved')
    await expect(pending.getByText(exactText('flows.stillUnresolved'))).toBeVisible(ready)
    expect((await detail(id)).run.pause?.reason).toBe('merge_conflict')
    writeFile(join(path, SHARED), RESOLVED)
    git(readState(), path, 'add', SHARED)
    expect(git(readState(), path, 'diff', '--name-only', '--diff-filter=U')).toBe('')
    await pendingButton(pending, 'flows.mergeResolved')
    const result = await review(title, id)
    await expect(part(1).getByText(exactText('flows.mergeResult.human'))).toBeVisible(ready)
    expect(result.execs.some((e) => e.merge?.index === 2 && e.merge.how === 'human')).toBe(true)
    const branch = result.run.worktree!.branch
    expect(git(readState(), projectPath, 'show', `${branch}:${SHARED}`)).toBe(RESOLVED.trim())
    expect(
      git(readState(), projectPath, 'rev-list', '--count', '--merges', `main..${branch}`),
    ).toBe('2')
    await removed(paths)
  })
})
