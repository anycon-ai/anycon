/**
 * 生成 README 里的截图（`docs/assets/readme/<语言>/`）。用法和前提见同目录的 README.md。
 *
 *   bun e2e/screenshots/capture.ts <up|sessions|shoot|compose|all|down>
 *
 * 它起一套真实的 hub + daemon（独立的数据目录，不碰 `~/.anycon`），把示例 workspace 建出来，用 Web UI 开几个
 * **真实的 Claude Code 会话**（用的是这台机器上已登录的 Claude Code，会消耗它的额度），再用 Chromium 截图、合成。
 * 每一步做完都记进状态文件，所以可以分步跑、重复跑：`sessions` 跳过已经开过的会话，`shoot` 可以反复截。
 *
 * 权限请求不是一律批准：只批准落在示例 workspace 里的文件修改，和一张命令白名单（跑测试、起 dev server）。
 * 别的请求留着不答，脚本报错停下，由人去看。
 */
import { execFile, execFileSync, spawn } from 'node:child_process'
import {
  existsSync,
  mkdirSync,
  openSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

import { chromium, type BrowserContext, type Page } from '@playwright/test'

import { CONTENT, type Lang, type SessionPlan } from './content.js'
import { heroPage, phonesPage, terminalPage, type Composition } from './frames.js'
import { seedWorkspace, writeGitConfig } from './seed.js'

const execFileAsync = promisify(execFile)
const repoRoot = fileURLToPath(new URL('../../', import.meta.url))

// ---------------------------------------------------------------- 配置
const lang = (process.env.SHOTS_LANG ?? 'en') as Lang
if (!(lang in CONTENT))
  throw new Error(`SHOTS_LANG must be one of ${Object.keys(CONTENT).join(', ')}`)
const content = CONTENT[lang]
/** hub 数据、daemon 的 ANYCON_HOME、浏览器配置、日志和原始截图都在这里。 */
const root = process.env.SHOTS_ROOT ?? join(tmpdir(), 'anycon-screenshots', lang)
/** 示例 workspace。它的绝对路径会出现在截图里（工具调用、工作目录），所以可以单独指定一个好看的位置。 */
const workspaceArg = process.env.SHOTS_WORKSPACE ?? join(root, 'workspace')
const hubPort = Number(process.env.SHOTS_HUB_PORT ?? 18900)
const hubUrl = `http://127.0.0.1:${hubPort}`
const outDir = process.env.SHOTS_OUT ?? join(repoRoot, 'docs', 'assets', 'readme', lang)
const hubBin = process.env.SHOTS_HUB_BIN ?? join(repoRoot, 'target', 'debug', 'anycon-hub')
const cliBin = process.env.SHOTS_CLI_BIN ?? join(repoRoot, 'target', 'debug', 'anycon')
const adminToken = 'screenshots-admin-token-0123456789'
const NODE_NAME = 'mac-mini'
/** 首图里地址栏显示的地址（截图本身来自本机的 hub）。 */
const SHOWN_ADDRESS = 'hub.anycon.ai'

const daemonHome = join(root, 'daemon')
const gitConfig = join(root, 'gitconfig')
const rawDir = join(root, 'raw')
const stateFile = join(root, 'state.json')

interface State {
  nodeId?: string
  sessions: Record<string, string>
  /** 这一轮已经做完（或者按计划停在等审批）的会话。开了没做完的，下次运行接着等。 */
  finished: Record<string, boolean>
  todos: Record<string, string>
  named?: boolean
  cliOutput?: string
}

function readState(): State {
  const empty: State = { sessions: {}, finished: {}, todos: {} }
  if (!existsSync(stateFile)) return empty
  return { ...empty, ...(JSON.parse(readFileSync(stateFile, 'utf8')) as Partial<State>) }
}

function writeState(state: State): void {
  writeFileSync(stateFile, JSON.stringify(state, null, 2))
}

const log = (...parts: unknown[]): void => console.log('[shots]', ...parts)
const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms))

// ---------------------------------------------------------------- 进程
/**
 * daemon 和 CLI 的环境。这个脚本自己可能跑在 anycon 拉起的 agent 里（环境里有 ANYCON_AGENT），那样 daemon 派出的
 * agent 和 `anycon todo` 都会当自己是嵌套的而拒绝干活，所以清掉。
 */
function cliEnv(): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ANYCON_HOME: daemonHome,
    ANYCON_UPDATE_CHECK: '0',
    // 不跑登录 shell 解析环境：直接用启动这个脚本的 PATH（里面要找得到 claude）
    ANYCON_AGENTS__ENV_FROM_LOGIN_SHELL: 'false',
    GIT_CONFIG_GLOBAL: gitConfig,
    GIT_CONFIG_NOSYSTEM: '1',
    NO_COLOR: '1',
  }
  delete env.ANYCON_AGENT
  delete env.ANYCON_SESSION_ID
  return env
}

async function cli(args: string[], timeoutMs = 60_000): Promise<string> {
  const { stdout } = await execFileAsync(cliBin, args, {
    env: cliEnv(),
    timeout: timeoutMs,
    maxBuffer: 16 * 1024 * 1024,
  })
  return stdout
}

function spawnDetached(name: string, bin: string, args: string[], env: NodeJS.ProcessEnv): void {
  const out = openSync(join(root, `${name}.log`), 'a')
  const child = spawn(bin, args, { env, detached: true, stdio: ['ignore', out, out] })
  child.unref()
  writeFileSync(join(root, `${name}.pid`), String(child.pid))
}

async function hubHealthy(): Promise<boolean> {
  try {
    return (await fetch(`${hubUrl}/healthz`, { signal: AbortSignal.timeout(1500) })).ok
  } catch {
    return false
  }
}

async function waitUntil(
  what: string,
  check: () => Promise<boolean> | boolean,
  timeoutMs: number,
): Promise<void> {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (await check()) return
    await sleep(300)
  }
  throw new Error(`timed out waiting for ${what}`)
}

/** hub 和 daemon 没在跑就起起来（脱离这个进程，`down` 才停），并把示例 workspace 建好。 */
async function up(): Promise<void> {
  for (const bin of [hubBin, cliBin]) {
    if (!existsSync(bin))
      throw new Error(`${bin} not found. Run: cargo build -p anycon-hub -p anycon-cli`)
  }
  for (const dir of [root, rawDir, join(root, 'hub'), outDir]) mkdirSync(dir, { recursive: true })
  writeGitConfig(gitConfig)
  mkdirSync(workspaceArg, { recursive: true })
  const workspace = realpathSync(workspaceArg)
  seedWorkspace(workspace, gitConfig)

  if (!(await hubHealthy())) {
    log(`starting the hub on ${hubUrl}`)
    spawnDetached('hub', hubBin, [], {
      ...process.env,
      ANYCON_ADMIN_TOKEN: adminToken,
      ANYCON_LISTEN: `127.0.0.1:${hubPort}`,
      ANYCON_PUBLIC_URL: hubUrl,
      ANYCON_DATA_DIR: join(root, 'hub'),
      ANYCON_MODE: 'single',
      // 预览（ADR-39）：Chromium 自己把 *.localhost 解析到回环地址
      ANYCON_PREVIEW_URL: `http://*.preview.localhost:${hubPort}`,
    })
    await waitUntil('the hub to answer /healthz', hubHealthy, 30_000)
  }

  const socket = join(daemonHome, 'daemon.sock')
  if (!existsSync(join(daemonHome, 'config.toml'))) {
    await cli(['init', '--hub', hubUrl, '--workspace', workspace, '--name', NODE_NAME, '--yes'])
    // 截图只用 Claude Code：别的 agent 装了也不让它出现在选择器里
    await cli(['config', 'set', 'agents.codex.enabled', 'false'])
  }
  const alive = async (): Promise<boolean> => {
    if (!existsSync(socket)) return false
    try {
      await cli(['stats', '--json'], 5_000)
      return true
    } catch {
      return false
    }
  }
  if (!(await alive())) {
    log('starting the daemon')
    rmSync(socket, { force: true })
    spawnDetached('daemon', cliBin, ['daemon'], cliEnv())
    await waitUntil('the daemon socket', alive, 60_000)
  }
  await waitUntil(
    'Claude Code to be ready (is `claude` installed and signed in?)',
    async () => /claude-code \(Claude Code\) — ready/.test(await cli(['agents'])),
    120_000,
  )
  log(`up: hub ${hubUrl}, workspace ${workspace}`)
}

function down(): void {
  for (const name of ['daemon', 'hub']) {
    const pidFile = join(root, `${name}.pid`)
    if (!existsSync(pidFile)) continue
    try {
      process.kill(Number(readFileSync(pidFile, 'utf8')), 'SIGTERM')
      log(`stopped the ${name}`)
    } catch {
      // 已经不在了
    }
    rmSync(pidFile, { force: true })
  }
}

// ---------------------------------------------------------------- 浏览器
type Device = 'desktop' | 'phone'

const VIEWPORT: Record<Device, { width: number; height: number }> = {
  desktop: { width: 1440, height: 900 },
  phone: { width: 390, height: 844 },
}

async function openBrowser(device: Device): Promise<{ context: BrowserContext; page: Page }> {
  const phone = device === 'phone'
  // 持久化的配置目录：配对一次，之后每次运行都还是同一台设备
  const context = await chromium.launchPersistentContext(join(root, `browser-${device}`), {
    headless: true,
    viewport: VIEWPORT[device],
    deviceScaleFactor: phone ? 3 : 2,
    isMobile: phone,
    hasTouch: phone,
    colorScheme: 'dark',
    locale: content.locale,
    ...(phone
      ? {
          userAgent:
            'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1',
        }
      : {}),
  })
  const page = context.pages()[0] ?? (await context.newPage())
  await ensurePaired(page, phone ? content.phoneDevice : content.desktopDevice)
  return { context, page }
}

/** 登录（管理员 token），还没配对就用 `anycon pair --json` 的短码配对；结束时停在节点首页。 */
async function ensurePaired(page: Page, deviceName: string): Promise<void> {
  await page.goto(`${hubUrl}/`)
  await page.waitForLoadState('networkidle')
  if (new URL(page.url()).pathname.startsWith('/login')) {
    const toggle = page.getByTestId('login-use-token')
    const input = page.getByTestId('login-token-input')
    await toggle.or(input).first().waitFor()
    if (await toggle.isVisible()) await toggle.click()
    await input.fill(adminToken)
    await page.getByTestId('login-submit').click()
    await page.waitForURL((url) => !url.pathname.startsWith('/login'), { timeout: 20_000 })
    await page.waitForLoadState('networkidle')
  }
  const state = readState()
  const paired = await page.evaluate(() => Object.keys(localStorage).join(' '))
  const onNode = (): boolean => /^\/(n\/|inbox|todos)/.test(new URL(page.url()).pathname)
  if (!onNode() || !state.nodeId) {
    log(`pairing ${deviceName} (local storage: ${paired.length} chars)`)
    await page.goto(`${hubUrl}/pair`)
    const child = spawn(cliBin, ['pair', '--json'], {
      env: cliEnv(),
      stdio: ['ignore', 'pipe', 'inherit'],
    })
    const code = await new Promise<string>((resolve, reject) => {
      let buffer = ''
      child.stdout.on('data', (chunk: Buffer) => {
        buffer += chunk.toString()
        const newline = buffer.indexOf('\n')
        if (newline >= 0) resolve((JSON.parse(buffer.slice(0, newline)) as { code: string }).code)
      })
      child.once('exit', (exit) =>
        reject(new Error(`anycon pair exited with ${exit} before printing a code`)),
      )
    })
    await page.getByTestId('pair-code-input').fill(code)
    await page.getByRole('button', { name: /Change name|修改名称|更改名称|重命名/ }).click()
    await page.getByTestId('pair-device-name').fill(deviceName)
    await page.getByTestId('pair-submit').click()
    await page.waitForURL(/\/n\/[0-9a-f]+$/, { timeout: 60_000 })
    state.nodeId = /\/n\/([0-9a-f]+)$/.exec(new URL(page.url()).pathname)![1]
    writeState(state)
  }
  await page.goto(`${hubUrl}/n/${state.nodeId}`)
  await page
    .getByTestId('node-status')
    .first()
    .and(page.locator('[data-state="ready"]'))
    .waitFor({ timeout: 60_000 })
}

async function setDisplayName(page: Page, state: State): Promise<void> {
  if (state.named) return
  await page.goto(`${hubUrl}/settings`)
  const input = page.locator('input[type="text"], input:not([type])').first()
  await input.waitFor()
  if ((await input.inputValue()) !== content.displayName) {
    await input.fill(content.displayName)
    await page.getByRole('button', { name: /^(Save|保存)$/ }).click()
    await sleep(800)
  }
  state.named = true
  writeState(state)
}

// ---------------------------------------------------------------- 审批
/** `anycon pending --json` 里的一条（只列用到的字段；形状见 docs/protocol.md 的权限请求）。 */
interface PendingRequest {
  session_id: string
  request_id: string
  kind: string
  title: string
  detail?: {
    tool?: {
      tool: string
      category?: string
      cwd?: string
      input?: { command?: unknown; file_path?: unknown }
    }
  }
}

async function pendingRequests(): Promise<PendingRequest[]> {
  const out = await cli(['pending', '--json'], 15_000)
  return (JSON.parse(out) as { requests?: PendingRequest[] }).requests ?? []
}

/** 在一段 JSON 里按键名找第一个字符串（CLI 各命令的 `--json` 输出外面包的那一层不一样）。 */
function findString(value: unknown, keys: string[]): string | undefined {
  if (!value || typeof value !== 'object') return undefined
  const record = value as Record<string, unknown>
  for (const key of keys) {
    if (typeof record[key] === 'string') return record[key]
  }
  for (const child of Object.values(record)) {
    const found = findString(child, keys)
    if (found !== undefined) return found
  }
  return undefined
}

/**
 * 允许不经人看就批准的命令：跑示例项目的测试、起示例的 dev server，以及 agent 用来确认 dev server 起来了的那种 curl
 * （只能请求本机回环地址，可以带丢弃响应体、只打印状态码的选项）。
 */
const SAFE_COMMANDS = [
  /^npm (test|run dev)( --silent)?$/,
  /^node --test( [\w./-]+)*$/,
  /^python3? -m unittest( (discover|-v|-q|[\w./-]+))*$/,
  /^node dev-server\.mjs$/,
  /^curl( -[sSIfL]+| -o \/dev\/null| -w ["'][\w%{}\\ :_-]*["']| --max-time \d+)* http:\/\/(localhost|127\.0\.0\.1):\d+(\/[\w./-]*)?$/,
]

const inside = (path: string, dir: string): boolean => path === dir || path.startsWith(`${dir}/`)

/**
 * 这条请求能不能由脚本批准：只有两类。
 * - 修改文件，文件在示例 workspace 里；
 * - 在示例 workspace 里运行 `SAFE_COMMANDS` 里的命令（前面可以有一段进到 workspace 里的 `cd`，后面可以有截短输出的管道）。
 * 计划、提问和别的工具一律不批。
 */
function mayApprove(request: PendingRequest, workspace: string): boolean {
  const tool = request.detail?.tool
  if (request.kind !== 'tool' || !tool) return false
  const { command, file_path: filePath } = tool.input ?? {}
  if (tool.category === 'file_edit')
    return typeof filePath === 'string' && inside(filePath, workspace)
  if (tool.category !== 'shell' || typeof command !== 'string') return false
  if (!tool.cwd || !inside(tool.cwd, workspace)) return false
  let line = command.trim()
  const cd = /^cd (\S+) && (.*)$/s.exec(line)
  if (cd) {
    if (!inside(cd[1]!.replaceAll(/["']/g, ''), workspace)) return false
    line = cd[2]!.trim()
  }
  line = line.replace(/( 2>&1)?( \| (tail|head)( -n)? ?-?\d+)?$/, '').trim()
  return SAFE_COMMANDS.some((pattern) => pattern.test(line))
}

// ---------------------------------------------------------------- 会话
const sessionUrl = (state: State, key: string): string =>
  `${hubUrl}/n/${state.nodeId}/s/${state.sessions[key]}`

/** 一个会话里脚本最多替人拒绝几次白名单之外的命令。 */
const MAX_DENIALS = 3

const pendingCard = (page: Page) =>
  page.locator('[data-testid="permission-card"][data-state="pending"]').first()

async function sessionStatus(id: string): Promise<{ status: string; pending: number }> {
  const out = JSON.parse(await cli(['ls', '--json'], 15_000)) as {
    sessions: { id: string; status: string; pending_permissions: number }[]
  }
  const found = out.sessions.find((session) => session.id === id)
  if (!found) throw new Error(`session ${id} is gone`)
  return { status: found.status, pending: found.pending_permissions }
}

/**
 * 开着会话页等这一轮做完，中途的权限请求按 `mayApprove` 处理，点的是页面上的卡片（所以历史里记的是「由这台设备允许」）。
 * `leavePending`：第一条请求留着不答就返回。
 */
async function driveTurn(page: Page, id: string, plan: { leavePending?: boolean }): Promise<void> {
  const workspace = realpathSync(workspaceArg)
  const deadline = Date.now() + 10 * 60_000
  let sawBusy = false
  let denials = 0
  for (;;) {
    await sleep(1500)
    if (Date.now() > deadline) throw new Error(`session ${id} did not finish within 10 minutes`)
    const { status, pending } = await sessionStatus(id)
    if (status !== 'idle') sawBusy = true
    if (pending > 0) {
      const request = (await pendingRequests()).find((r) => r.session_id === id)
      if (!request) continue
      const input = request.detail?.tool?.input
      const what = typeof input?.command === 'string' ? `$ ${input.command}` : request.title
      if (plan.leavePending) {
        log(`  left pending: ${what}`)
        await pendingCard(page).waitFor({ timeout: 30_000 })
        return
      }
      if (!mayApprove(request, workspace)) {
        // 白名单之外的 shell 命令（比如用一段脚本改文件）：拒绝并说明原因，agent 一般会换成编辑工具。
        // 拒绝不会放行任何东西；拒了几次还在要，或者要的不是 shell 命令，就停下来交给人。
        if (request.detail?.tool?.category === 'shell' && denials < MAX_DENIALS) {
          denials += 1
          log(`  deny: ${what.split('\n')[0]}`)
          await cli(['deny', request.request_id, '--message', content.denyMessage])
          await sleep(1000)
          continue
        }
        throw new Error(
          `session ${id} asks for something outside the approval rules, left unanswered:\n  ${what}\n` +
            `Answer it yourself in the Web UI (${hubUrl}), or adjust SAFE_COMMANDS, then run again.`,
        )
      }
      log(`  approve: ${what}`)
      const card = pendingCard(page)
      await card.waitFor({ timeout: 30_000 })
      await card.getByTestId('permission-option-allow').click()
      await card.waitFor({ state: 'detached', timeout: 30_000 }).catch(() => undefined)
      continue
    }
    if (sawBusy && status === 'idle') return
  }
}

async function startSession(page: Page, state: State, plan: SessionPlan): Promise<void> {
  if (state.finished[plan.key]) return
  log(`session "${plan.key}" in ${plan.project}`)
  if (!state.sessions[plan.key]) {
    await page.goto(`${hubUrl}/n/${state.nodeId}/new?project=${plan.project}`)
    await page.getByTestId('composer-input').waitFor({ timeout: 60_000 })
    await page.getByTestId('option-model').waitFor({ timeout: 60_000 })
    if (plan.local) {
      await page.getByTestId('new-session-workspace-button').click()
      await page.getByTestId('new-session-workspace-local').click()
    }
    await page.getByTestId('composer-input').fill(plan.prompt)
    await page.getByTestId('composer-send').click()
    await page.waitForURL(/\/s\/sess_[0-9A-Za-z]+$/, { timeout: 60_000 })
    state.sessions[plan.key] = /\/s\/(sess_[0-9A-Za-z]+)$/.exec(new URL(page.url()).pathname)![1]!
    writeState(state)
  } else {
    await page.goto(sessionUrl(state, plan.key))
  }
  await driveTurn(page, state.sessions[plan.key]!, plan)
  state.finished[plan.key] = true
  writeState(state)
}

async function seedTodos(page: Page, state: State): Promise<void> {
  for (const todo of content.todos) {
    if (state.todos[todo.key]) {
      if (todo.dispatch) await dispatchTodo(page, state, todo.key, state.todos[todo.key]!)
      continue
    }
    const args = ['todo', 'add', '--json', todo.title]
    if (todo.project) args.push('--project', todo.project)
    if (todo.body) args.push('--body', todo.body)
    if (todo.dueInDays) {
      args.push(
        '--due',
        new Date(Date.now() + todo.dueInDays * 86_400_000).toISOString().slice(0, 10),
      )
    }
    const id = findString(JSON.parse(await cli(args)), ['id'])
    if (!id) throw new Error(`anycon todo add printed no id for "${todo.title}"`)
    state.todos[todo.key] = id
    writeState(state)
    if (todo.done) await cli(['todo', 'done', id])
    if (todo.dispatch) await dispatchTodo(page, state, todo.key, id)
  }
}

/** 把一项交给 agent（真的开一个会话）并等它做完；做完的项停在「等验收」。 */
async function dispatchTodo(page: Page, state: State, key: string, id: string): Promise<void> {
  const sessionKey = `todo-${key}`
  if (state.finished[sessionKey]) return
  if (!state.sessions[sessionKey]) {
    log(`dispatching to-do "${key}"`)
    const list = async (): Promise<string[]> =>
      (JSON.parse(await cli(['ls', '--json'])) as { sessions: { id: string }[] }).sessions.map(
        (s) => s.id,
      )
    const before = new Set(await list())
    await cli(['todo', 'run', id, '--agent', 'claude-code'], 120_000)
    const session = (await list()).find((s) => !before.has(s))
    if (!session) throw new Error('the dispatch opened no session')
    state.sessions[sessionKey] = session
    writeState(state)
  }
  await page.goto(sessionUrl(state, sessionKey))
  await driveTurn(page, state.sessions[sessionKey]!, {})
  state.finished[sessionKey] = true
  writeState(state)
}

async function runCliDemo(state: State): Promise<void> {
  if (state.cliOutput) return
  log('running the CLI demo session')
  state.cliOutput = await cli(
    ['new', '--local', '--project', content.cliProject, content.cliPrompt],
    300_000,
  )
  writeState(state)
}

async function sessions(): Promise<void> {
  const { context, page } = await openBrowser('desktop')
  try {
    const state = readState()
    await setDisplayName(page, state)
    const plans = content.sessions
    for (const plan of plans.filter((p) => !p.leavePending)) await startSession(page, state, plan)
    await seedTodos(page, state)
    await runCliDemo(state)
    // 留着不答的那个放最后：它之后不能再有别的会话抢走「最近」的位置
    for (const plan of plans.filter((p) => p.leavePending)) await startSession(page, state, plan)
  } finally {
    await context.close()
  }
}

// ---------------------------------------------------------------- 截图
/** 截图前的整理：藏掉滚动条和 agent 账号的用量限额（那是运行脚本的人自己账号的数据），等字体和动画停下。 */
async function settle(page: Page): Promise<void> {
  await page.addStyleTag({
    content: `
      [data-testid="info-limits"] { display: none !important; }
      *::-webkit-scrollbar { display: none !important; }
      * { scrollbar-width: none !important; caret-color: transparent !important; }`,
  })
  await page.evaluate(() => document.fonts.ready)
  await sleep(700)
}

async function shot(page: Page, name: string): Promise<void> {
  await settle(page)
  await page.screenshot({ path: join(rawDir, `${name}.png`) })
  log(`raw ${name}`)
}

async function setInfoPanel(page: Page, open: boolean): Promise<void> {
  const panel = page.getByTestId('info-panel')
  if ((await panel.isVisible().catch(() => false)) !== open) {
    await page.getByTestId('info-toggle').click()
    await sleep(400)
  }
}

async function openSession(page: Page, state: State, key: string): Promise<void> {
  await page.goto(sessionUrl(state, key))
  // 长会话在手机上只渲染视口附近的消息，第一条用户消息不一定在 DOM 里：等任何一条内容出现
  await page
    .locator(
      '[data-testid="message-assistant"], [data-testid="message-user"], [data-testid="permission-card"]',
    )
    .first()
    .waitFor({ state: 'attached', timeout: 60_000 })
  await sleep(1500)
}

async function shootDesktop(state: State): Promise<void> {
  const { context, page } = await openBrowser('desktop')
  try {
    // 首图：做完的会话，右边的信息面板开着
    await openSession(page, state, 'hero')
    await setInfoPanel(page, true)
    await shot(page, 'desktop-hero')

    // 功能图用小一号的窗口，缩到 README 的栏宽之后字还看得清
    await page.setViewportSize({ width: 1240, height: 800 })
    await openSession(page, state, 'hero')
    await setInfoPanel(page, false)
    // 展开一段不长的修改，把它滚到顶上：这一屏里有 diff、工具调用和答复过的审批，比结尾的总结更能说明会话页。
    // 只在最后一次失败的调用之后找，免得把 agent 走过的弯路截进去
    await page.evaluate(() => {
      const blocks = [...document.querySelectorAll<HTMLElement>('[data-testid="tool-block"]')]
      const from = blocks.findLastIndex((block) => block.dataset.state === 'error') + 1
      // 这个函数在浏览器里执行，挪不到外层作用域
      // oxlint-disable-next-line unicorn/consistent-function-scoping
      const size = (block: HTMLElement): number => {
        const counts = /\+(\d+)\s*[−-](\d+)/.exec(block.innerText)
        return counts ? Number(counts[1]) + Number(counts[2]) : 0
      }
      const edits = blocks.slice(from).filter((block) => size(block) > 0)
      const pick = edits.find((block) => size(block) >= 4 && size(block) <= 14) ?? edits[0]
      if (!pick) return
      ;(pick.querySelector('button') ?? pick).click()
      pick.scrollIntoView({ block: 'start' })
    })
    await sleep(900)
    await shot(page, 'session')

    await page.getByTestId('main-view-changes').click()
    await page.getByTestId('diff-file-row').first().waitFor({ timeout: 30_000 })
    // 展开删改都有的那个文件里改动最多的一个（全是新增的文件展开来只是一片绿）
    await page.evaluate(() => {
      const rows = [...document.querySelectorAll<HTMLElement>('[data-testid="diff-file-row"]')]
      // 这个函数在浏览器里执行，挪不到外层作用域
      // oxlint-disable-next-line unicorn/consistent-function-scoping
      const score = (row: HTMLElement): number => {
        const counts = /\+(\d+)\s*[−-](\d+)/.exec(row.innerText)
        if (!counts) return 0
        return Number(counts[2]) > 0 ? Number(counts[1]) + Number(counts[2]) : 0
      }
      const pick = rows.toSorted((a, b) => score(b) - score(a))[0]
      ;(pick?.querySelector<HTMLElement>('[data-testid="diff-file-toggle"]') ?? pick)?.click()
    })
    await sleep(900)
    await shot(page, 'changes')

    await openSession(page, state, 'preview')
    await page.getByTestId('main-view-preview').click()
    // 端口列表是异步取的：等会话自己起的那个端口出现（没有就是 dev server 已经不在了）
    const port = page.getByTestId('preview-port')
    await port
      .locator('option[value^="4"], option[value^="3"], option[value^="5"], option[value^="8"]')
      .first()
      .waitFor({
        state: 'attached',
        timeout: 30_000,
      })
    const value = await port.evaluate(
      (el) =>
        [...(el as HTMLSelectElement).options].map((o) => o.value).find((v) => /^\d+$/.test(v)) ??
        '',
    )
    if ((await port.inputValue()) !== value) await port.selectOption(value)
    await page.getByTestId('preview-frame').waitFor({ timeout: 60_000 })
    await page
      .frameLocator('[data-testid="preview-frame"]')
      .locator('.card')
      .first()
      .waitFor({ timeout: 60_000 })
    await shot(page, 'preview')

    await page.goto(`${hubUrl}/inbox`)
    await page.getByTestId('inbox-row').first().waitFor({ timeout: 60_000 })
    await page.getByTestId('inbox-row-main').first().click()
    await sleep(800)
    await shot(page, 'inbox')
  } finally {
    await context.close()
  }
}

async function shootPhone(state: State): Promise<void> {
  const { context, page } = await openBrowser('phone')
  try {
    await openSession(page, state, 'hero')
    await shot(page, 'phone-chat')

    await openSession(page, state, 'pending')
    await pendingCard(page).waitFor({ timeout: 60_000 })
    await pendingCard(page).scrollIntoViewIfNeeded()
    await shot(page, 'phone-pending')

    await page.goto(`${hubUrl}/todos`)
    await page.getByTestId('todos-list').waitFor({ timeout: 60_000 })
    await sleep(800)
    await shot(page, 'phone-todos')
  } finally {
    await context.close()
  }
}

/** 把一张合成页渲染成 PNG，再编码成 README 用的 WebP（`cwebp`，没装就留 PNG 并报错）。 */
async function render(
  context: BrowserContext,
  name: string,
  composition: Composition,
): Promise<void> {
  const htmlFile = join(rawDir, `${name}.html`)
  writeFileSync(htmlFile, composition.html)
  const page = await context.newPage()
  await page.setViewportSize({ width: composition.width, height: composition.height ?? 200 })
  await page.goto(`file://${htmlFile}`)
  await page.waitForLoadState('networkidle')
  if (composition.height === undefined) {
    // 没给高度的版式：窗口先开得很矮，量出内容的高度再把窗口调成正好那么高
    const height = await page.evaluate(() =>
      Math.ceil(document.body.getBoundingClientRect().height),
    )
    await page.setViewportSize({ width: composition.width, height })
  }
  const png = join(rawDir, `${name}.png`)
  await page.screenshot({ path: png })
  await page.close()
  encode(png, name, composition.width * 2)
}

function encode(png: string, name: string, maxWidth: number): void {
  const target = join(outDir, `${name}.webp`)
  const width = Math.min(maxWidth, 2400)
  execFileSync('cwebp', ['-quiet', '-q', '88', '-resize', String(width), '0', png, '-o', target], {
    timeout: 60_000,
  })
  log(`wrote ${target}`)
}

/** 原始截图的文件（`<SHOTS_ROOT>/raw/`）：`shoot` 写，`compose` 读。 */
const raw = (name: string): string => join(rawDir, `${name}.png`)

/** 只做合成和编码，不碰 hub：调版式（frames.ts）时反复跑这一步就行。 */
async function compose(): Promise<void> {
  const state = readState()
  mkdirSync(outDir, { recursive: true })
  for (const name of ['session', 'changes', 'preview', 'inbox']) encode(raw(name), name, 2400)
  const context = await chromium.launchPersistentContext(join(root, 'browser-compose'), {
    headless: true,
    deviceScaleFactor: 2,
    colorScheme: 'dark',
  })
  try {
    await render(
      context,
      'hero',
      heroPage(raw('desktop-hero'), raw('phone-pending'), SHOWN_ADDRESS),
    )
    await render(
      context,
      'phone',
      phonesPage([raw('phone-chat'), raw('phone-pending'), raw('phone-todos')]),
    )
    const command = `anycon new --project ${content.cliProject} "${content.cliPrompt}"`
    await render(
      context,
      'cli',
      terminalPage(command, state.cliOutput ?? '', `${NODE_NAME} — anycon`),
    )
  } finally {
    await context.close()
  }
}

async function shoot(): Promise<void> {
  const state = readState()
  for (const key of ['hero', 'preview', 'pending']) {
    if (!state.finished[key])
      throw new Error(`no finished "${key}" session yet: run the sessions step first`)
  }
  await shootDesktop(state)
  await shootPhone(state)
  await compose()
}

// ---------------------------------------------------------------- 入口
const step = process.argv[2] ?? 'all'
if (step === 'down') {
  down()
} else if (step === 'up') {
  await up()
} else if (step === 'sessions') {
  await up()
  await sessions()
} else if (step === 'shoot') {
  await up()
  await shoot()
} else if (step === 'compose') {
  await compose()
} else if (step === 'all') {
  await up()
  await sessions()
  await shoot()
  down()
} else {
  throw new Error(`unknown step "${step}": use up, sessions, shoot, compose, all or down`)
}
