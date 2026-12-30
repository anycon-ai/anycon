/** 返工交付（web.md § 17.3）：共享 daemon、mock agent、真实 git 和浏览器。 */
import { randomBytes } from 'node:crypto'
import { rmSync } from 'node:fs'
import { join, resolve } from 'node:path'

import { expect, test, type Locator, type Page } from '@playwright/test'
import type {
  FlowRun,
  FlowRunGetResult,
  PermissionListResult,
} from '../../packages/protocol/src/generated.js'

import { runCli } from '../helpers/cli.js'
import { flowDispatchDialog } from '../helpers/flows.js'
import { commitFile, git, makeRepoProject, writeFile } from '../helpers/git.js'
import { containsText, exactText } from '../helpers/i18n.js'
import { readState } from '../helpers/state.js'
import { cliJson } from '../helpers/twin.js'
import { CONNECT_TIMEOUT, chooseOption, pairNewBrowser, type PairedBrowser } from '../helpers/ui.js'

const suffix = randomBytes(3).toString('hex')
const project = `rw-${suffix}`
const flow = `Write ${suffix}`
const title = `e2e-${suffix} update the repository`
const nextTitle = `e2e-${suffix} second delivery`
const note = 'Keep the query string.\nCover empty values.'
// compose.rs 的 rework_segment 给原文加上这一行。
const label =
  "Requested changes (written by the user after reviewing the previous result; this run's branch starts from that result):"
const segment = `${label}\n${note}`
const ready = { timeout: CONNECT_TIMEOUT }
const short = (sha: string) => sha.slice(0, 12)
const detail = (id: string) => cliJson<FlowRunGetResult>(readState(), ['flow', 'status', id])
const runs = async (todo: string) =>
  (await cliJson<{ runs: FlowRun[] }>(readState(), ['flow', 'runs', '--todo', todo])).runs

async function runAt(todo: string, count: number) {
  let found: FlowRun[] = []
  await expect
    .poll(async () => {
      found = await runs(todo)
      return found.length
    }, ready)
    .toBe(count)
  return found[0]!.id
}

const cli = (args: string[]) => runCli(readState(), args)
const repo = (cwd: string, ...args: string[]) => git(readState(), cwd, ...args)
const cleanupWarning =
  (step: string) =>
  (error: unknown): void => {
    console.warn(`Flow rework cleanup failed (${step})`, error)
  }

async function checkGrid(page: Page, firstRow: readonly string[], secondRow: readonly string[]) {
  const ids = [...firstRow, ...secondRow]
  let measurements: { left: number; top: number; width: number }[] = []
  await expect(async () => {
    await page
      .getByTestId(ids[0]!)
      .evaluate((el) => el.parentElement?.scrollIntoView({ block: 'center', behavior: 'instant' }))
    const viewport = await page.evaluate(() => ({ width: innerWidth, height: innerHeight }))
    const boxes = await Promise.all(
      ids.map((id) =>
        page.getByTestId(id).evaluate((el) => {
          const box = el.getBoundingClientRect()
          return {
            left: box.left,
            right: box.right,
            top: box.top,
            bottom: box.bottom,
            width: box.width,
            fits: el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight,
          }
        }),
      ),
    )
    const top = boxes.slice(0, firstRow.length)
    const bottom = boxes.slice(firstRow.length)
    expect(bottom[0]!.top).toBeGreaterThan(top[0]!.top)
    for (const row of [top, bottom]) {
      expect(row.map(({ top }) => top)).toEqual(row.map(() => row[0]!.top))
      if (row.length === 2) {
        expect(row[1]!.left).toBeGreaterThan(row[0]!.left)
        expect(Math.abs(row[1]!.width - row[0]!.width)).toBeLessThanOrEqual(1)
      }
    }
    expect(Math.abs(top[0]!.left - bottom[0]!.left)).toBeLessThanOrEqual(1)
    expect(Math.abs(top.at(-1)!.right - bottom.at(-1)!.right)).toBeLessThanOrEqual(1)
    for (const box of boxes) {
      expect(box.left).toBeGreaterThanOrEqual(0)
      expect(box.right).toBeLessThanOrEqual(viewport.width)
      expect(box.top).toBeGreaterThanOrEqual(0)
      expect(Math.round(box.bottom)).toBeLessThanOrEqual(viewport.height)
      expect(box.fits).toBe(true)
    }
    measurements = boxes.map(({ left, top, width }) => ({ left, top, width }))
  }).toPass(ready)
  return measurements
}

async function measureLine(line: Locator, fixture?: readonly string[], width?: number) {
  const measurement = await line.evaluate(
    (element, { fixture, width }) => {
      let sample = element
      if (fixture) {
        // 只克隆已渲染的排版节点，测长文案时不伪造 daemon 的运行状态。
        const probe = element.cloneNode(true) as HTMLElement
        probe.style.cssText = `position: fixed; width: ${width ?? element.getBoundingClientRect().width}px; visibility: hidden`
        const inner = probe.firstElementChild!
        const first = inner.firstElementChild!
        const breakPoint = inner.querySelector('wbr')!
        const next = breakPoint.nextElementSibling!
        inner.replaceChildren()
        for (const [index, text] of fixture.entries()) {
          const chunk = (index ? next : first).cloneNode(true) as HTMLElement
          chunk.querySelector('[data-row-line-part]')!.textContent = text
          if (index) inner.append(breakPoint.cloneNode())
          inner.append(chunk)
        }
        element.after(probe)
        sample = probe
      }
      const rect = sample.getBoundingClientRect()
      const style = getComputedStyle(sample)
      const lineHeight = parseFloat(style.lineHeight)
      const result = {
        height: rect.height,
        scrollWidth: sample.scrollWidth,
        clientWidth: sample.clientWidth,
        lineHeight,
        ellipsis: style.textOverflow === 'ellipsis',
        parts: Array.from(sample.querySelectorAll('[data-row-line-part]')).map((part) => {
          const box = part.getBoundingClientRect()
          const separator = part.previousElementSibling!.getBoundingClientRect()
          const chunk = part.parentElement!
          const chunkBox = chunk.getBoundingClientRect()
          const visible = box.top >= rect.top && box.bottom <= rect.bottom && box.left < rect.right
          return {
            text: part.textContent?.trim(),
            row: Math.round((chunkBox.top - rect.top) / lineHeight) + 1,
            visible,
            fits: visible && box.left >= rect.left && box.right <= rect.right,
            leftOffset: box.left - rect.left,
            separatorVisible:
              separator.width > 0 &&
              separator.right > rect.left &&
              separator.left < rect.right &&
              separator.bottom > rect.top &&
              separator.top < rect.bottom,
            ellipsis:
              getComputedStyle(chunk).textOverflow === 'ellipsis' &&
              chunk.scrollWidth > chunk.clientWidth,
            endOffset: chunkBox.right - rect.right,
          }
        }),
      }
      if (fixture) sample.remove()
      return result
    },
    { fixture, width },
  )
  const starts = measurement.parts.filter(
    (part, index, all) => part.visible && (index === 0 || all[index - 1]!.row !== part.row),
  )
  for (const part of starts) {
    expect(Math.abs(part.leftOffset), part.text).toBeLessThanOrEqual(1)
    expect(part.separatorVisible, part.text).toBe(false)
  }
  for (const part of measurement.parts) {
    if (part.row > starts.length) expect(part.separatorVisible, part.text).toBe(false)
    else if (part.fits && !starts.includes(part))
      expect(part.separatorVisible, part.text).toBe(true)
  }
  expect(Math.abs(measurement.height - starts.length * measurement.lineHeight)).toBeLessThanOrEqual(
    1,
  )
  return {
    ...measurement,
    starts: starts.map(({ row, leftOffset, separatorVisible }) => ({
      row,
      leftOffset,
      separatorVisible,
    })),
  }
}

test.describe.serial('返工交付', () => {
  test.describe.configure({ timeout: 120_000 })
  const todoIds: string[] = []
  let device: PairedBrowser
  let page: Page
  let path: string
  let flowId: string
  let todoUrl: string
  let reviewUrl: string
  let original: Delivery
  let latest: Delivery
  let originalMaxSessions: number | undefined

  type Delivery = { id: string; branch: string; directory: string; sha: string; session: string }

  const byId = (id: string) => page.getByTestId(id)
  const dialog = () => byId('dispatch-dialog')
  const startButton = () => dialog().getByRole('button', { name: exactText('flows.start') })
  const reviewRow = (name = title) =>
    byId('inbox-section-review').getByTestId('inbox-row').filter({ hasText: name })
  const formButton = (key: string) => dialog().getByRole('button', { name: exactText(key) })
  const runNote = () => dialog().getByTestId('rework-note')
  const primary = () => todoIds[0]!

  async function delivery(id: string): Promise<Delivery> {
    await expect.poll(async () => (await detail(id)).run.status, ready).toBe('done')
    const result = await detail(id)
    const worktree = result.run.worktree!
    const directory = resolve(path, worktree.path)
    expect(result.execs).toHaveLength(1)
    return {
      id,
      branch: worktree.branch,
      directory,
      sha: repo(directory, 'rev-parse', 'HEAD'),
      session: result.execs[0]!.session_id!,
    }
  }

  async function openReviewDialog() {
    await byId('review-rework-run').click()
    await expect(dialog()).toBeVisible(ready)
  }

  const limitInput = () =>
    dialog().getByRole('spinbutton', { name: exactText('flows.maxDispatches') })

  async function startInitial(name: string, limit?: string) {
    await flowDispatchDialog(page, project, flow, name, todoIds)
    if (limit) await limitInput().fill(limit)
    await startButton().click()
    await expect(dialog()).toHaveCount(0, ready)
    return delivery(await runAt(todoIds.at(-1)!, 1))
  }

  async function showReview() {
    await page.goto(todoUrl)
    await byId('todo-review-link').click()
    await expect(byId('review-file').filter({ hasText: 'anycon-mock.txt' })).toBeVisible(ready)
    reviewUrl = page.url()
  }

  test.beforeAll(async ({ browser }) => {
    const state = readState()
    test.skip(!state.daemonStarted, 'needs the e2e daemon (E2E_SKIP_DAEMON=1 was set)')
    path = makeRepoProject(state, project)
    device = await pairNewBrowser(browser, state, {
      deviceName: 'e2e-flows-rework',
      contextOptions: { locale: 'en-US' },
    })
    page = device.page
    page.setDefaultTimeout(8000)
  })

  test.afterAll(async () => {
    const clean = (args: string[]) => cli(args).catch(cleanupWarning(args.join(' ')))
    if (originalMaxSessions !== undefined)
      await clean(['flow', 'config', '--max-sessions', String(originalMaxSessions)])
    await device?.context.close().catch(cleanupWarning('close browser context'))
    for (const todo of todoIds) {
      const ownRuns = await runs(todo).catch(cleanupWarning(`list runs for ${todo}`))
      for (const run of ownRuns ?? []) {
        if (run.status !== 'done' && run.status !== 'cancelled')
          await clean(['flow', 'cancel', run.id])
      }
      await clean(['todo', 'rm', todo])
    }
    if (flowId) await clean(['flow', 'rm', flowId])
    if (!todoIds.length) return
    const projectArgs = ['--project', project]
    const sessionList = await cliJson<{ sessions: { id: string }[] }>(readState(), [
      'ls',
      ...projectArgs,
    ]).catch(cleanupWarning('list project sessions'))
    for (const session of sessionList?.sessions ?? []) await clean(['delete', session.id, '--yes'])
    const worktreeList = await cliJson<{ worktrees: { id: string }[] }>(readState(), [
      'worktrees',
      ...projectArgs,
    ]).catch(cleanupWarning('list project worktrees'))
    for (const worktree of worktreeList?.worktrees ?? [])
      await clean(['worktrees', 'remove', worktree.id, '--force', '--delete-branch', '--yes'])
  })

  test('a. 交付后只有验收页和展开的卡片提供返工入口', async () => {
    await page.goto('/flows')
    await page.getByRole('button', { name: exactText('flows.new') }).click()
    await page.getByRole('button', { name: exactText('flows.blankStart') }).click()
    await page.getByLabel(exactText('flows.name')).fill(flow)
    await page.getByRole('button', { name: containsText('flows.roleN', { n: '1' }) }).click()
    await chooseOption(page.getByLabel(exactText('options.agent')), 'mock')
    await chooseOption(page.getByLabel(exactText('flows.mode')), 'plan')
    // mock 写文件，步骤收尾时由 daemon 提交。
    await page.getByLabel(exactText('flows.prompt')).fill('write')
    await page.getByRole('button', { name: exactText('common.save') }).click()
    await expect(
      page.getByRole('status').filter({ hasText: exactText('flows.saved') }),
    ).toBeVisible(ready)
    await expect(page).toHaveURL(/\/flows\/[^/]+\/[0-9a-f-]{36}$/)
    flowId = new URL(page.url()).pathname.split('/').at(-1)!

    original = await startInitial(title, '7')
    todoUrl = page.url()
    expect(repo(original.directory, 'show', 'HEAD:anycon-mock.txt')).toBe('mock write turn 1')
    await showReview()
    await expect(byId('review-rework-run')).toBeEnabled()

    await page.goto('/inbox')
    const row = reviewRow()
    await expect(row).toBeVisible(ready)
    await expect(row.getByTestId('inbox-rework')).toHaveText(
      exactText('todos.reviewPage.reworkInSession'),
    )
    await expect(row.getByRole('button', { name: exactText('flows.rework.action') })).toHaveCount(0)
    await row.getByTestId('inbox-row-main').click()
    await expect(byId('inbox-detail-rework-run')).toBeEnabled(ready)
    // 详情和摘要共享交付；读到以后再确认发消息的文案一致，而且摘要没有返工入口。
    await expect(row.getByTestId('inbox-rework')).toHaveText(
      exactText('todos.reviewPage.reworkInSession'),
    )
    await expect(row.getByRole('button', { name: exactText('flows.rework.action') })).toHaveCount(0)
    await expect(byId('inbox-detail-rework')).toHaveText(
      exactText('todos.reviewPage.reworkInSession'),
    )
  })

  test('b. 对话框写明提交和原来的分支，逐字显示将发出的文字', async () => {
    await page.goto(reviewUrl)
    await expect(byId('review-file').filter({ hasText: 'anycon-mock.txt' })).toBeVisible(ready)
    await openReviewDialog()
    const start = byId('rework-start')
    await expect(start.locator('p').first()).toHaveText(
      exactText('flows.rework.from', { sha: short(original.sha) }),
      ready,
    )
    await expect(start).toContainText(original.branch)
    // 上一次运行填的派发上限和 agent。
    await expect(limitInput()).toHaveValue('7')
    await expect(
      dialog().getByRole('combobox', { name: exactText('flows.roleAgent', { role: 'role' }) }),
    ).toHaveAttribute('data-value', 'mock')
    await expect(runNote()).toHaveValue('')
    await expect(startButton()).toBeDisabled()
    await runNote().fill(note)
    await expect.poll(() => byId('rework-sent').textContent()).toBe(segment)
    await expect(startButton()).toBeEnabled()
  })

  test('c. 返工从交付提交分叉，原分支不动，新会话收到说明并交付', async () => {
    await startButton().click()
    await expect(dialog()).toHaveCount(0, ready)
    latest = await delivery(await runAt(primary(), 2))
    expect(latest.branch).not.toBe(original.branch)
    expect(latest.directory).not.toBe(original.directory)
    expect(repo(latest.directory, 'branch', '--show-current')).toBe(latest.branch)
    expect(repo(latest.directory, 'rev-parse', 'HEAD^')).toBe(original.sha)
    expect(repo(original.directory, 'branch', '--show-current')).toBe(original.branch)
    expect(repo(original.directory, 'rev-parse', 'HEAD')).toBe(original.sha)
    expect(repo(original.directory, 'status', '--porcelain')).toBe('')

    await page.goto(todoUrl)
    const card = byId('flow-run').filter({ has: byId('flow-rework') })
    await expect(card.getByTestId('flow-rework').locator('p').first()).toHaveText(
      exactText('flows.rework.of', { sha: short(original.sha) }),
      ready,
    )
    await card.getByTestId('flow-rework-toggle').click()
    await expect.poll(() => card.getByTestId('flow-rework-note').textContent()).toBe(note)
    const sessionLink = card.locator(`a[href$="/s/${latest.session}"]`)
    await sessionLink.click()
    await expect(page).toHaveURL(new RegExp(`/s/${latest.session}$`))
    const prompt = byId('message-user').first().locator('p').first()
    // compose.rs 用空行分段，返工说明紧跟总目标，下一段写运行的起点。
    const goal = `---\nOverall goal (the user's to-do item; your step is one part of it):\n${title}`
    await expect
      .poll(async () => {
        const segments = (await prompt.textContent())?.split('\n\n') ?? []
        const at = segments.indexOf(goal)
        return at < 0 ? [] : segments.slice(at, at + 3)
      }, ready)
      .toEqual([goal, segment, `This run's branch started at commit ${original.sha}.`])

    await showReview()
    await expect(byId('flow-rework').locator('p').first()).toHaveText(
      exactText('flows.rework.changesSince', { sha: short(original.sha) }),
    )
  })

  test('d. 看过之后有新提交，警告取代起点和发送控件', async () => {
    const draft = 'Keep the draft after reviewing the new commit.'
    await openReviewDialog()
    await runNote().fill(draft)
    await formButton('common.cancel').click()
    await expect(dialog()).toHaveCount(0)

    // 重新读到原交付之后再提交，确保页面记录的是提交前的 HEAD。
    await byId('review-back-to-item').click()
    await byId('todo-review-link').click()
    await expect(byId('review-file').filter({ hasText: 'anycon-mock.txt' })).toBeVisible(ready)

    const before = latest.sha
    commitFile(readState(), latest.directory, 'extra.txt', 'A later change\n', 'Update delivery')
    latest.sha = repo(latest.directory, 'rev-parse', 'HEAD')
    await openReviewDialog()
    const warning = byId('rework-changed')
    await expect(warning.getByText(exactText('flows.rework.changed'))).toBeVisible(ready)
    await expect(
      warning.getByText(
        exactText('flows.rework.changedCommits', {
          reviewed: short(before),
          head: short(latest.sha),
        }),
      ),
    ).toBeVisible()
    await expect(dialog().getByText(exactText('flows.rework.noteKept'))).toBeVisible()
    await expect(dialog().locator('pre')).toHaveText(draft)
    await expect(byId('rework-start')).toHaveCount(0)
    await expect(runNote()).toHaveCount(0)
    await expect(startButton()).toHaveCount(0)
    await byId('rework-close').click()
    await expect(dialog()).toHaveCount(0)
    await expect(byId('review-file').filter({ hasText: 'extra.txt' })).toBeVisible(ready)
    await openReviewDialog()
    await expect(byId('rework-start')).toContainText(short(latest.sha), ready)
    await expect(runNote()).toHaveValue(draft)
    await formButton('common.cancel').click()
  })

  test('e. 未跟踪的文件让节点拒绝，清理后可检查并重试', async () => {
    const reviewedCommit = latest.sha
    const untracked = join(latest.directory, 'untracked.txt')
    writeFile(untracked, 'Uncommitted content\n')
    try {
      await openReviewDialog()
      const notice = byId('rework-dirty')
      await expect(notice).toBeVisible(ready)
      await expect(byId('rework-start').locator('p').first()).toHaveText(
        exactText('flows.rework.from', { sha: short(reviewedCommit) }),
      )
      await runNote().fill('Retest with a clean worktree.')
      await expect(startButton()).toBeEnabled(ready)
      await startButton().click()
      await expect(dialog().getByText(exactText('flows.rework.error.dirty'))).toBeVisible(ready)
      expect(await runs(primary())).toHaveLength(2)
      rmSync(untracked)
      await notice.getByRole('button', { name: exactText('flows.rework.recheck') }).click()
      await expect(notice).toHaveCount(0, ready)
      await expect(startButton()).toBeEnabled(ready)
      await startButton().click()
      await expect(dialog()).toHaveCount(0, ready)
      latest = await delivery(await runAt(primary(), 3))
      expect(repo(latest.directory, 'rev-parse', 'HEAD^')).toBe(reviewedCommit)
    } finally {
      rmSync(untracked, { force: true })
    }
  })

  async function pendingPermission(id: string) {
    let requests: PermissionListResult['requests'] = []
    await expect
      .poll(async () => {
        const sessions = (await detail(id)).execs.map((exec) => exec.session_id)
        requests = (await cliJson<PermissionListResult>(readState(), ['pending'])).requests.filter(
          (request) => sessions.includes(request.session_id),
        )
        return requests.length
      }, ready)
      .toBe(1)
    return requests[0]!.request_id
  }

  async function finishAfterPermission(id: string) {
    await cli(['approve', await pendingPermission(id)])
    await delivery(id)
  }

  test('f. 对话框内链接关闭对话框并导航，Escape 和完成后归还焦点', async () => {
    const untracked = join(latest.directory, 'untracked.txt')
    writeFile(untracked, 'Uncommitted content\n')
    try {
      await showReview()
      await openReviewDialog()
      await byId('rework-dirty')
        .getByRole('link', { name: exactText('todos.reviewPage.openSession') })
        .click()
      await expect(page).toHaveURL(new RegExp(`/s/${latest.session}(?:\\?|$)`))
      await expect(dialog()).toHaveCount(0)
    } finally {
      rmSync(untracked, { force: true })
    }

    await startInitial(nextTitle)
    await page.goto('/inbox')
    const row = reviewRow()
    await row.getByTestId('inbox-row-main').click()
    const opener = byId('inbox-detail-rework-run')
    await opener.click()
    await expect(dialog()).toBeVisible()
    await page.keyboard.press('Escape')
    await expect(dialog()).toHaveCount(0)
    await expect(opener).toBeFocused()

    await opener.click()
    // 这条说明让 mock 在工具审批处停住，等焦点检查完再放行。
    await runNote().fill('Check permission handling.')
    await startButton().click()
    await expect(dialog()).toHaveCount(0, ready)
    await expect(row).toHaveCount(0)
    const next = reviewRow(nextTitle).getByTestId('inbox-row-main')
    await expect.poll(() => next.evaluate((el) => document.activeElement === el)).toBe(true)

    const id = await runAt(primary(), 4)
    await finishAfterPermission(id)
  })

  test('g. 英文和中文的手机验收动作与清单流程行', async ({ browser }, testInfo) => {
    const ordinaryTitle = `Ordinary write ${suffix}`
    const ordinary = await cliJson<{ id: string }>(readState(), [
      'todo',
      'add',
      ordinaryTitle,
      '--project',
      project,
    ])
    todoIds.push(ordinary.id)
    await cli(['todo', 'run', ordinary.id, '--agent', 'mock', '--mode', 'plan'])

    await showReview()
    await openReviewDialog()
    // 工具审批让 mock 保持在运行中，直到完成测量。
    await runNote().fill('Check permission handling.')
    await startButton().click()
    await expect(dialog()).toHaveCount(0, ready)
    const active = await runAt(primary(), 5)
    await pendingPermission(active)
    expect((await detail(active)).run.status).toBe('running')

    const { config } = await cliJson<{ config: { max_sessions: number } }>(readState(), [
      'flow',
      'config',
    ])
    originalMaxSessions = config.max_sessions
    const progressTitle = `Waiting for a slot ${suffix}`
    let progressRun: string | undefined
    try {
      // 第一个运行在等审批并一直占着名额，第二个运行在「进行中」等名额。
      await cli(['flow', 'config', '--max-sessions', '1'])
      const { id } = await cliJson<{ id: string }>(readState(), [
        'todo',
        'add',
        progressTitle,
        '--project',
        project,
      ])
      todoIds.push(id)
      const progress = await cliJson<{ run: FlowRun }>(readState(), [
        'flow',
        'run',
        id,
        '--flow',
        flowId,
      ])
      progressRun = progress.run.id
      await expect
        .poll(async () => (await detail(progress.run.id)).run.hold, ready)
        .toBe('capacity')
      for (const locale of ['en-US', 'zh-CN']) {
        const phone = await pairNewBrowser(browser, readState(), {
          deviceName: `e2e-flow-phone-${locale}`,
          contextOptions: {
            locale,
            viewport: { width: 390, height: 844 },
            hasTouch: true,
            isMobile: true,
          },
        })
        try {
          const mobile = phone.page
          mobile.setDefaultTimeout(8000)
          expect(
            await mobile.evaluate(() => [innerWidth, matchMedia('(pointer: coarse)').matches]),
          ).toEqual([390, true])
          await mobile.goto('/inbox')
          const row = mobile
            .getByTestId('inbox-section-review')
            .getByTestId('inbox-row')
            .filter({ hasText: nextTitle })
          await row.getByTestId('inbox-row-main').click()
          await expect(mobile.getByTestId('inbox-detail-rework-run')).toBeEnabled(ready)
          const inbox = await checkGrid(
            mobile,
            ['inbox-detail-rework', 'inbox-detail-rework-run'],
            ['inbox-detail-open-changes', 'inbox-detail-approve'],
          )
          await mobile.getByTestId('inbox-detail-review-page').click()
          await expect(mobile.getByTestId('review-rework-run')).toBeEnabled(ready)
          await expect(mobile.getByTestId('review-approve')).toHaveText(
            locale === 'en-US' ? 'Approve' : '通过',
          )
          const review = await checkGrid(
            mobile,
            ['review-rework', 'review-rework-run'],
            ['review-drop', 'review-approve'],
          )

          await mobile.goto('/inbox')
          await mobile
            .getByTestId('inbox-section-review')
            .getByTestId('inbox-row')
            .filter({ hasText: ordinaryTitle })
            .getByTestId('inbox-row-main')
            .click()
          await mobile.getByTestId('inbox-detail-review-page').click()
          await expect(mobile.getByTestId('review-result')).toContainText('Mock reply', ready)
          await expect(mobile.getByTestId('review-rework-run')).toHaveCount(0)
          await expect(mobile.getByTestId('review-rework')).toHaveText(
            locale === 'en-US' ? 'Needs more work…' : '再改改…',
          )
          const ordinaryReview = await checkGrid(
            mobile,
            ['review-rework'],
            ['review-drop', 'review-approve'],
          )
          for (const [index, box] of ordinaryReview.slice(1).entries()) {
            const flowBox = review[index + 2]!
            expect(Math.abs(box.left - flowBox.left)).toBeLessThanOrEqual(1)
            expect(Math.abs(box.width - flowBox.width)).toBeLessThanOrEqual(1)
          }

          await mobile.goto('/todos')
          const flow = mobile
            .getByTestId('todo-row')
            .filter({ hasText: title })
            .getByTestId('todo-flow')
          await expect(flow).toBeVisible(ready)
          const line = flow.locator('[aria-hidden="true"]')
          const narrow = await measureLine(line)
          const count = narrow.parts.find(({ text }) =>
            text?.match(locale === 'en-US' ? /1\/\d+ dispatches$/ : /派发 1\/\d+$/),
          )
          expect(count?.fits).toBe(true)
          const resumeParts =
            locale === 'en-US'
              ? [
                  'Usage limit · resumes Dec 31 9:00 AM',
                  '12/74 dispatches',
                  'Plan, build, review',
                  'upload-service',
                ]
              : [
                  '用量限额 · 12/31 09:00 自动恢复',
                  '派发 12/74',
                  '规划、实现、审查',
                  'upload-service',
                ]
          const resume = await measureLine(line, resumeParts)
          expect(resume.parts.slice(0, 2).map((part) => part.fits)).toEqual([true, true])
          const decision = locale === 'en-US' ? 'Waiting for your decision' : '等你决定'
          const waitingResume = await measureLine(line, [decision, ...resumeParts])
          expect(waitingResume.parts.slice(0, 2).map((part) => part.fits)).toEqual([true, true])
          const longPart = 'upload-service-'.repeat(30)
          const oversized = await measureLine(line, [resumeParts[0]!, longPart])
          expect(oversized.parts[0]?.fits).toBe(true)
          expect(oversized.parts[1]).toMatchObject({
            row: 2,
            visible: true,
            fits: false,
            ellipsis: true,
          })
          expect(Math.abs(oversized.parts[1]!.endOffset)).toBeLessThanOrEqual(1)

          await mobile.goto('/inbox')
          await mobile.getByTestId('inbox-in-progress-toggle').click()
          const progress = mobile
            .getByTestId('inbox-in-progress-todo')
            .filter({ hasText: progressTitle })
          await expect(progress).toBeVisible(ready)
          // 在真实行的宽度和字体下测量自动恢复短句的排版，不改动运行状态。
          const inboxLine = await progress
            .locator('span.truncate')
            .last()
            .evaluate(
              (element, text) => {
                const probe = element.cloneNode(false) as HTMLElement
                const width = element.getBoundingClientRect().width
                probe.style.cssText = `position: fixed; width: ${width}px; visibility: hidden`
                probe.textContent = text
                element.after(probe)
                const lengths = {
                  width,
                  textWidth: probe.scrollWidth,
                  runningWidth: element.scrollWidth,
                }
                probe.remove()
                return lengths
              },
              locale === 'en-US'
                ? 'Usage limit · resumes Dec 31 9:00 AM · upload-service · 7 min. ago'
                : '用量限额 · 12/31 09:00 自动恢复 · upload-service · 7 分钟前',
            )
          await mobile.goto('/todos')
          await expect(flow).toBeVisible(ready)
          const inboxResume = await measureLine(
            line,
            [resumeParts[0]!, 'upload-service', locale === 'en-US' ? '7 min. ago' : '7 分钟前'],
            inboxLine.width,
          )
          expect(inboxResume.parts.every((part) => part.fits)).toBe(true)
          await testInfo.attach(`phone-layout-${locale}`, {
            body: JSON.stringify(
              {
                inbox,
                review,
                ordinaryReview,
                narrow,
                resume,
                waitingResume,
                oversized,
                inboxLine,
                inboxResume,
              },
              null,
              2,
            ),
            contentType: 'application/json',
          })

          if (locale === 'zh-CN') {
            const desktop = await pairNewBrowser(browser, readState(), {
              deviceName: 'e2e-flow-wide-zh',
              contextOptions: { locale, viewport: { width: 1280, height: 844 } },
            })
            try {
              await desktop.page.goto('/todos')
              const wideFlow = desktop.page
                .getByTestId('todo-row')
                .filter({ hasText: title })
                .getByTestId('todo-flow')
              await expect(wideFlow).toBeVisible(ready)
              expect(await desktop.page.evaluate(() => innerWidth)).toBe(1280)
              const wideLine = wideFlow.locator('[aria-hidden="true"]')
              const wide = await measureLine(wideLine)
              const wideClipped = await measureLine(wideLine, [resumeParts[0]!, longPart])
              await testInfo.attach('wide-layout-zh-CN', {
                body: JSON.stringify({ wide, wideClipped }, null, 2),
                contentType: 'application/json',
              })
              expect(wide.scrollWidth).toBeLessThanOrEqual(wide.clientWidth)
              expect(Math.abs(wide.height - wide.lineHeight)).toBeLessThanOrEqual(1)
              expect(wide.parts.every((part) => part.fits)).toBe(true)
              expect(wideClipped.ellipsis).toBe(true)
              expect(wideClipped.scrollWidth).toBeGreaterThan(wideClipped.clientWidth)
              expect(wideClipped.starts).toHaveLength(1)
            } finally {
              await desktop.context.close()
            }
          }
        } finally {
          await phone.context.close()
        }
      }
    } finally {
      try {
        if (progressRun) await cli(['flow', 'cancel', progressRun])
      } finally {
        try {
          await cli(['flow', 'config', '--max-sessions', String(config.max_sessions)])
        } finally {
          await finishAfterPermission(active)
        }
      }
    }
  })
})
