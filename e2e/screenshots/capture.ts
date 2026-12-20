/**
 * 生成 README 里的截图（`docs/assets/readme/<语言>/`）。用法和前提见同目录的 README.md。
 *
 *   bun e2e/screenshots/capture.ts <up|sessions|shoot|compose|diagram|record|all|down>
 *
 * 它起一套真实的 hub + daemon（独立的数据目录，不碰 `~/.anycon`），把示例 workspace 建出来，用 Web UI 开几个
 * **真实的 Claude Code 会话**（用的是这台机器上已登录的 Claude Code，会消耗它的额度），再用 Chromium 截图、合成。
 * 每一步做完都记进状态文件，所以可以分步跑、重复跑：`sessions` 跳过已经开过的会话，`shoot` 可以反复截。
 *
 * 权限请求不是一律批准：只批准落在示例 workspace 里的文件修改，和一张命令白名单（跑测试、起 dev server）。
 * 别的请求留着不答，脚本报错停下，由人去看。
 */
import { execFile, execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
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
import { join, resolve as resolvePath } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

import { chromium, type BrowserContext, type Locator, type Page } from '@playwright/test'

import { CONTENT, type Lang, type SessionPlan } from './content.js'
import {
  PHONE_SCREEN_ID,
  heroPage,
  phonesPage,
  privacyPage,
  terminalPage,
  type Composition,
} from './frames.js'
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
/**
 * 首图背景用的桌面壁纸：一张浏览器能解码的图（JPEG / PNG / WebP）的路径。壁纸不放进仓库，所以没有缺省值；
 * 没设就用和横幅同色系的渐变。
 */
const wallpaper = process.env.SHOTS_WALLPAPER ? resolvePath(process.env.SHOTS_WALLPAPER) : undefined
if (wallpaper && !existsSync(wallpaper))
  throw new Error(`SHOTS_WALLPAPER: no such file: ${wallpaper}`)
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

async function openBrowser(
  device: Device,
  scale?: number,
): Promise<{ context: BrowserContext; page: Page }> {
  const phone = device === 'phone'
  // 持久化的配置目录：配对一次，之后每次运行都还是同一台设备
  const context = await chromium.launchPersistentContext(join(root, `browser-${device}`), {
    headless: true,
    viewport: VIEWPORT[device],
    deviceScaleFactor: scale ?? (phone ? 3 : 2),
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

/** 某个会话当前等着的那条请求。 */
async function pendingOf(id: string): Promise<PendingRequest | undefined> {
  return (await pendingRequests()).find((request) => request.session_id === id)
}

/** 日志里怎么写一条请求：shell 命令写原文，别的写请求的标题。 */
function describeRequest(request: PendingRequest): string {
  const command = request.detail?.tool?.input?.command
  return typeof command === 'string' ? `$ ${command}` : request.title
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

const inside = (path: string, dir: string): boolean => path === dir || path.startsWith(`${dir}/`)

/** shell 命令里的一个词。`quoted`：是引号里的字面量（不会被 shell 再展开）。 */
interface Word {
  text: string
  quoted: boolean
}

/**
 * 把一条 shell 命令拆成「段 → 管道的节 → 词」：段之间是 `;` 或 `&&`，节之间是 `|`。认单引号和双引号。
 * 只要出现会让 shell 展开、重定向到文件或放到后台的写法就返回 null（不放行）：`$`、反引号、`<`、`>`、
 * 括号、花括号、`||`、单个 `&`、引号外的反斜杠、`~`、换行、没配对的引号。`2>&1` 是唯一留下的重定向。
 */
function parseCommand(command: string): Word[][][] | null {
  const segments: Word[][][] = [[[]]]
  let text = ''
  let quoted = false
  let open = false
  const endWord = (): void => {
    if (open) segments.at(-1)!.at(-1)!.push({ text, quoted })
    text = ''
    quoted = false
    open = false
  }
  for (let i = 0; i < command.length; i++) {
    const c = command[i]!
    if (c === "'") {
      const end = command.indexOf("'", i + 1)
      if (end < 0) return null
      text += command.slice(i + 1, end)
      quoted = true
      open = true
      i = end
    } else if (c === '"') {
      let j = i + 1
      for (; ; j++) {
        const d = command[j]
        if (d === undefined || d === '$' || d === '`') return null
        if (d === '"') break
        // 双引号里反斜杠只转义这四个字符；转义之后它们是字面量
        if (d === '\\' && '"\\$`'.includes(command[j + 1] ?? '')) j++
        text += command[j]
      }
      quoted = true
      open = true
      i = j
    } else if (c === ' ' || c === '\t') {
      endWord()
    } else if (c === ';' || (c === '&' && command[i + 1] === '&')) {
      endWord()
      segments.push([[]])
      if (c === '&') i++
    } else if (c === '|' && command[i + 1] !== '|') {
      endWord()
      segments.at(-1)!.push([])
    } else if (
      !open &&
      command.startsWith('2>&1', i) &&
      /^(\s|$|[|;&])/.test(command.slice(i + 4))
    ) {
      i += 3
    } else if ('$`\\<>(){}|&~!#\n\r'.includes(c)) {
      return null
    } else {
      text += c
      open = true
    }
  }
  endWord()
  return segments
}

const isFlag = (word: Word): boolean => !word.quoted && /^-[a-zA-Z0-9]+$/.test(word.text)
/** 相对路径（可以带 `*`）：不以 `-`、`/` 开头，没有 `..`。 */
const isRelativePath = (word: Word): boolean =>
  /^(?![-/])[\w./*@+-]+$/.test(word.text) && !word.text.includes('..')
/** 给 grep 的模式或路径：任意字面量，但不能指到 workspace 外面（不以 `/`、`-` 开头，没有 `..`）。 */
const isPatternOrPath = (word: Word): boolean =>
  !/^[-/]/.test(word.text) && !word.text.includes('..')
const GIT_LONG_FLAGS = new Set([
  '--oneline',
  '--stat',
  '--name-only',
  '--name-status',
  '--short',
  '--all',
  '--graph',
  '--decorate',
])

/** 管道后面能接的过滤命令：只读。 */
function filterAllowed(words: Word[]): boolean {
  const [command, ...args] = words
  if (!command || command.quoted) return false
  switch (command.text) {
    case 'head':
    case 'tail':
      return args.every((arg) => isFlag(arg) || /^\d+$/.test(arg.text))
    case 'grep':
      return args.length > 0 && args.every((arg) => isFlag(arg) || isPatternOrPath(arg))
    case 'sort':
    case 'uniq':
    case 'wc':
      return args.every(isFlag)
    default:
      return false
  }
}

/**
 * 一条管道的第一节能不能跑。两类：
 * - 跑示例项目的测试、起示例的 dev server、请求本机回环地址的 curl（agent 用它确认 dev server 起来了）；
 * - 只读的查看：git 的几个只读子命令，`cat` / `ls` / `head` / `tail` / `wc` 跟相对路径，`grep`，`echo`。
 * 别的命令（包括 `sed`、`rm`、`git commit`、`git push`）都不在里面。
 */
function commandWordsAllowed(words: Word[]): boolean {
  const [command, ...args] = words
  if (!command || command.quoted) return false
  const plain = args.map((arg) => arg.text).join(' ')
  switch (command.text) {
    case 'npm':
      return /^(test|run dev)( --silent)?$/.test(plain)
    case 'node':
      return (
        plain === 'dev-server.mjs' ||
        (args[0]?.text === '--test' && args.slice(1).every(isRelativePath))
      )
    case 'python':
    case 'python3':
      return (
        args[0]?.text === '-m' &&
        ['unittest', 'pytest'].includes(args[1]?.text ?? '') &&
        args.slice(2).every((arg) => isFlag(arg) || isRelativePath(arg))
      )
    case 'curl': {
      const url = args.at(-1)?.text ?? ''
      if (!/^http:\/\/(localhost|127\.0\.0\.1):\d+(\/[\w./-]*)?$/.test(url)) return false
      const options = args.slice(0, -1)
      return options.every((arg, i) => {
        const before = options[i - 1]?.text
        if (before === '-o') return arg.text === '/dev/null'
        if (before === '-w') return /^[\w%{}\\ :_-]*$/.test(arg.text)
        if (before === '--max-time') return /^\d+$/.test(arg.text)
        return /^(-[sSIfL]+|-o|-w|--max-time)$/.test(arg.text) && !arg.quoted
      })
    }
    case 'git':
      return (
        ['status', 'ls-files', 'log', 'diff', 'show'].includes(args[0]?.text ?? '') &&
        args
          .slice(1)
          .every(
            (arg) =>
              isFlag(arg) || GIT_LONG_FLAGS.has(arg.text) || /^(?!-)[\w./^@:+-]+$/.test(arg.text),
          )
      )
    case 'cat':
    case 'ls':
    case 'head':
    case 'tail':
    case 'wc':
      return args.every((arg) => isFlag(arg) || isRelativePath(arg))
    case 'grep':
      return filterAllowed(words)
    case 'echo':
      return true
    default:
      return false
  }
}

/**
 * 一条 shell 命令能不能批：拆开之后**每一段**都得放行。一段是一条管道：第一节过 `commandWordsAllowed`，
 * 后面每一节过 `filterAllowed`；或者整段就是一个进到示例 workspace 里的 `cd`。
 */
function commandAllowed(command: string, workspace: string): boolean {
  const segments = parseCommand(command)
  if (!segments) return false
  return segments.every((stages) => {
    const [first, ...filters] = stages
    if (!first || first.length === 0) return false
    if (first[0]!.text === 'cd' && !first[0]!.quoted) {
      return filters.length === 0 && first.length === 2 && inside(first[1]!.text, workspace)
    }
    return commandWordsAllowed(first) && filters.every(filterAllowed)
  })
}

/**
 * 这条请求能不能由脚本批准：只有两类。
 * - 修改文件，文件在示例 workspace 里；
 * - 在示例 workspace 里运行 `commandAllowed` 放行的命令。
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
  return commandAllowed(command, workspace)
}

// ---------------------------------------------------------------- 会话
const sessionUrl = (state: State, key: string): string =>
  `${hubUrl}/n/${state.nodeId}/s/${state.sessions[key]}`

/** 一个会话里脚本最多替人拒绝几次白名单之外的命令。 */
const MAX_DENIALS = 3

// 只认看得见的那张：从「待处理」点进会话页之后，DOM 里有两张待审批的卡片，其中一张不显示
// （直接打开会话页时只有一张）
const pendingCard = (page: Page) =>
  page.locator('[data-testid="permission-card"][data-state="pending"]:visible').first()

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
      const request = await pendingOf(id)
      if (!request) continue
      const what = describeRequest(request)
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
            `Answer it yourself in the Web UI (${hubUrl}), or adjust the rules in commandAllowed, then run again.`,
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
    [
      'new',
      '--local',
      '--agent',
      'claude-code',
      '--project',
      content.cliProject,
      content.cliPrompt,
    ],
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
/**
 * 截图和录制里都藏掉的东西：运行脚本的人自己 agent 账号的数据。会话信息面板里的「用量限额」卡片，
 * 和 agent 在会话里发的「接近 / 达到用量上限」提示。另外藏掉滚动条和输入光标。
 */
const HIDE_CSS = `
  [data-testid="info-limits"] { display: none !important; }
  [data-testid="notice"][data-code="rate_limit"] { display: none !important; }
  *::-webkit-scrollbar { display: none !important; }
  * { scrollbar-width: none !important; caret-color: transparent !important; }`

/** 截图前的整理：加上 `HIDE_CSS`，等字体和动画停下。 */
async function settle(page: Page): Promise<void> {
  await page.addStyleTag({ content: HIDE_CSS })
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
    // 默认会收起连续的工具和思考步骤，先展开才能找到里面的 diff。
    const groups = page.getByTestId('step-group')
    for (const group of await groups.all()) {
      if ((await group.getAttribute('data-state')) === 'closed') {
        await group.getByRole('button').first().click()
      }
    }
    await sleep(350)
    // 展开一段不长的修改，尽量把它放在画面中间：这一屏里有 diff、工具调用和答复过的审批，比结尾的总结更能说明会话页。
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
      requestAnimationFrame(() => pick.scrollIntoView({ block: 'center' }))
    })
    await sleep(900)
    await page.mouse.move(0, 0)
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
    // 端口列表是异步取的：点开下拉，等会话自己起的那个端口出现（没有就是 dev server 已经不在了）
    const port = page.getByTestId('preview-port')
    await port.click()
    const served = page
      .getByRole('listbox')
      .locator(
        '[role="option"]:is([data-value^="3"], [data-value^="4"], [data-value^="5"], [data-value^="8"])',
      )
      .first()
    await served.waitFor({ timeout: 30_000 })
    if ((await port.getAttribute('data-value')) !== (await served.getAttribute('data-value')))
      await served.click()
    else await page.keyboard.press('Escape')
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

/** 只做静态图的合成和编码，不碰 hub：调版式（frames.ts）时反复跑这一步就行。首图在这里出的是静态的。 */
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
    // 静态的首图；跑过 `record` 的话它会被动图覆盖
    await render(
      context,
      'hero',
      heroPage(raw('desktop-hero'), raw('phone-pending'), SHOWN_ADDRESS, wallpaper),
    )
    await render(
      context,
      'phone',
      phonesPage([raw('phone-chat'), raw('phone-pending'), raw('phone-todos')]),
    )
    const command = `anycon new --agent claude-code --project ${content.cliProject} "${content.cliPrompt}"`
    await render(
      context,
      'cli',
      terminalPage(command, state.cliOutput ?? '', `${NODE_NAME} — anycon`),
    )
  } finally {
    await context.close()
  }
  await diagram()
}

/**
 * 隐私模型图：只有版式和 `content.ts` 里的文字，不用截图，也不读状态文件，所以不需要先跑别的步骤，
 * 也不开会话。
 */
async function diagram(): Promise<void> {
  mkdirSync(outDir, { recursive: true })
  mkdirSync(rawDir, { recursive: true })
  const context = await chromium.launchPersistentContext(join(root, 'browser-compose'), {
    headless: true,
    deviceScaleFactor: 2,
    colorScheme: 'dark',
  })
  try {
    await render(context, 'privacy', privacyPage(content.privacy))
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

// ---------------------------------------------------------------- 录制
/** 录制时手机视口的像素倍数：帧多，用 2 倍就够（首图里手机屏幕的宽度不到 600 像素）。 */
const RECORD_SCALE = 2
/** 合成出来的动图的像素倍数（画面是 1200×900 的 CSS 像素）。 */
const ANIMATION_SCALE = 1.5
/** 画面没有变化的一段最多留这么久（等 agent 的那些空白），`hold` 住的时间不受它限制。 */
const IDLE_CAP_MS = 700
/** 动图的总长上限：超了就把没有 `hold` 的部分等比加快。 */
const MAX_ANIMATION_MS = 24_000
/** 比这更短的帧并进前一帧。 */
const MIN_FRAME_MS = 70
/** 第一条请求脚本批不了时，最多重开几次会话。 */
const RECORD_ATTEMPTS = 4
/** 最多录几条（中途有请求被拒的那一条不干净，重录）。 */
const RECORD_TAKES = 3

/**
 * 录制时页面上的整理：除了 `HIDE_CSS`，还把动画和过渡都关掉。
 * 转圈和呼吸灯会让每一帧都不一样，「画面没变」的空白就压不掉了。
 */
async function calm(page: Page): Promise<void> {
  await page.addStyleTag({
    content: `${HIDE_CSS}
      *, *::before, *::after { animation: none !important; transition: none !important; }`,
  })
}

/** 点一下，点之前在落点上显示一个半透明的圆（录屏里常见的「手指」），让人看得出点了哪里。 */
async function tap(page: Page, target: Locator): Promise<void> {
  await target.scrollIntoViewIfNeeded()
  // 圆点每一帧都跟着元素走：新内容进来把卡片往下推的时候，圆点不会留在原地
  await target.evaluate((el) => {
    const dot = document.createElement('div')
    dot.id = 'shots-tap'
    Object.assign(dot.style, {
      position: 'fixed',
      width: '44px',
      height: '44px',
      borderRadius: '50%',
      background: 'rgba(255, 255, 255, 0.28)',
      border: '2px solid rgba(255, 255, 255, 0.75)',
      zIndex: '2147483647',
      pointerEvents: 'none',
    })
    const follow = (): void => {
      if (!dot.isConnected) return
      if (el.isConnected) {
        const box = el.getBoundingClientRect()
        dot.style.left = `${box.x + box.width / 2 - 22}px`
        dot.style.top = `${box.y + box.height / 2 - 22}px`
      }
      requestAnimationFrame(follow)
    }
    document.body.append(dot)
    follow()
  })
  await sleep(450)
  await target.tap()
  await sleep(250)
  // 点完可能已经换了页面，圆点跟着没了
  await page.evaluate(() => document.getElementById('shots-tap')?.remove()).catch(() => undefined)
}

/** 把消息列表滚到底（审批完把卡片滚到中间之后，列表不再自己跟着新内容走）。 */
async function scrollToEnd(page: Page): Promise<void> {
  await page.evaluate(() => {
    let node: HTMLElement | null = document.querySelector('[data-testid="message-list"]')
    while (node) {
      if (node.scrollHeight > node.clientHeight + 4) node.scrollTop = node.scrollHeight
      node = node.parentElement
    }
  })
}

interface Shot {
  file: string
  at: number
}

/** 录下来的一条：截图、`hold` 住的时间段，以及中途有没有请求被脚本拒掉（拒过的不干净，能重录就重录）。 */
interface Take {
  id: string
  shots: Shot[]
  holds: [number, number][]
  stoppedAt: number
  clean: boolean
}

/** 把一个示例会话连同它的 worktree 和分支删掉（重录之前清场；丢掉的只是示例仓库里 agent 的改动）。 */
async function discardSession(id: string): Promise<void> {
  await cli(['cancel', id]).catch(() => undefined)
  await cli(['delete', id, '--remove-worktree', '--delete-branch', '--yes'])
}

/**
 * 录一条。手机上依次是：「待处理」是空的 → agent 的权限请求到了 → 点开会话 → 点「允许」→ agent 接着做完。
 * 请求到达之前的等待不录。
 */
async function recordTake(page: Page, nodeId: string, dir: string): Promise<Take> {
  const workspace = realpathSync(workspaceArg)
  mkdirSync(dir, { recursive: true })
  const shots: Shot[] = []
  const holds: [number, number][] = []
  // 截图循环在另一条异步链上跑，用对象上的字段当开关
  const capturing = { on: false }
  let capture: Promise<void> = Promise.resolve()
  const startCapture = (): void => {
    capturing.on = true
    capture = (async () => {
      while (capturing.on) {
        const file = join(dir, `${String(shots.length).padStart(5, '0')}.png`)
        const at = Date.now()
        try {
          await page.screenshot({ path: file })
          shots.push({ file, at })
        } catch {
          // 页面正在跳转：这一帧不要了
        }
        await sleep(40)
      }
    })()
  }
  const pauseCapture = async (): Promise<void> => {
    capturing.on = false
    await capture
  }
  /** 停在当前画面上这么久（成片里原样保留，不被当成空白压掉）。 */
  const hold = async (ms: number): Promise<void> => {
    const from = Date.now()
    await sleep(ms)
    holds.push([from, Date.now()])
  }

  let id = ''
  let clean = true
  try {
    await page.goto(`${hubUrl}/inbox`)
    await calm(page)
    await page.getByTestId('inbox-empty').waitFor({ timeout: 60_000 })

    // 第一幕：「待处理」是空的
    startCapture()
    await hold(1300)
    await pauseCapture()

    // 镜头外：开会话，等它的第一条请求。agent 常把查看和跑测试拼成一条命令，写法每次不同；脚本批不了的时候
    // 不去拒绝（那样会话里会留下一条被拒的记录），而是把这个会话删掉、重开一个
    const { project, prompt } = content.record
    const deadline = Date.now() + 10 * 60_000
    for (let attempt = 1; ; attempt++) {
      const created = await cli([
        'new',
        '--no-wait',
        '--json',
        '--agent',
        'claude-code',
        '--project',
        project,
        prompt,
      ])
      id = /sess_[0-9A-Za-z]+/.exec(created)?.[0] ?? ''
      if (!id) throw new Error(`anycon new printed no session id: ${created}`)
      log(`recording session ${id} (attempt ${attempt})`)
      let request: PendingRequest | undefined
      // 刚建出来的会话在开始跑之前也是 idle：见过它忙起来之后的 idle 才算「做完了」
      let started = false
      while (!request) {
        await sleep(700)
        if (Date.now() > deadline) throw new Error(`session ${id} never asked for an approval`)
        const { status, pending } = await sessionStatus(id)
        if (status !== 'idle') started = true
        if (pending > 0) request = await pendingOf(id)
        else if (started && status === 'idle') {
          throw new Error(`session ${id} finished without asking for anything: nothing to record`)
        }
      }
      if (mayApprove(request, workspace)) break
      log(`  not approvable, starting over: ${describeRequest(request).split('\n')[0]}`)
      if (attempt >= RECORD_ATTEMPTS) {
        throw new Error(
          `${RECORD_ATTEMPTS} sessions in a row opened with a request outside the approval rules`,
        )
      }
      await discardSession(id)
      // 丢掉的那个会话留在页面上的提示（toast）和「待处理」里的那一行，重新加载就没了
      await page.reload()
      await calm(page)
      await page.getByTestId('inbox-empty').waitFor({ timeout: 60_000 })
    }

    // 第二幕：请求到了。动画和过渡都关着，所以从上一幕直接切到这一帧，和它当场出现时看到的一样
    await page.getByTestId('inbox-row').first().waitFor({ timeout: 60_000 })
    startCapture()
    await hold(1600)
    const open = page.getByTestId('inbox-open-session').first()
    if (!(await open.isVisible().catch(() => false))) {
      await tap(page, page.getByTestId('inbox-row-main').first())
      await hold(900)
    }
    await tap(page, open)
    await page.waitForURL(/\/s\/sess_/, { timeout: 5_000 }).catch(async () => {
      await page.goto(`${hubUrl}/n/${nodeId}/s/${id}`)
      await calm(page)
    })

    // 第三幕：在会话里点「允许」，agent 接着做完。之后的请求照规则办：能批的在镜头里点；
    // 不能批的拒掉、接着录，但这一条就不算干净了
    let sawBusy = false
    let denials = 0
    for (;;) {
      await sleep(600)
      if (Date.now() > deadline) throw new Error(`session ${id} did not finish in time`)
      const { status, pending } = await sessionStatus(id)
      if (status !== 'idle') sawBusy = true
      if (pending > 0) {
        const request = await pendingOf(id)
        if (!request) continue
        if (!mayApprove(request, workspace)) {
          if (denials >= MAX_DENIALS) {
            throw new Error(`session ${id} keeps asking for things outside the approval rules`)
          }
          denials += 1
          clean = false
          log(`  deny: ${describeRequest(request).split('\n')[0]}`)
          await cli(['deny', request.request_id, '--message', content.denyMessage])
          await sleep(1500)
          continue
        }
        log(`  approve: ${describeRequest(request)}`)
        const card = pendingCard(page)
        await card.waitFor({ timeout: 30_000 })
        await card.evaluate((el) => el.scrollIntoView({ block: 'center' }))
        await hold(1500)
        await tap(page, card.getByTestId('permission-option-allow'))
        await card.waitFor({ state: 'detached', timeout: 30_000 }).catch(() => undefined)
        await scrollToEnd(page)
        continue
      }
      if (sawBusy && status === 'idle') break
    }
    await sleep(800)
    await scrollToEnd(page)
    await hold(3200)
  } finally {
    await pauseCapture()
  }
  return { id, shots, holds, stoppedAt: Date.now(), clean }
}

/**
 * 录制并合成动图首图 `hero.webp`。背景里的桌面窗口是 `shoot` 截的那张静态图。
 *
 * 每一条都新开一个会话（用掉一次 agent 额度）。中途有请求被脚本拒掉的那一条不干净（画面里会有被拒的记录），
 * 最多重录到 RECORD_TAKES 条，用第一条干净的；都不干净就用最后一条，并在日志里说明。
 */
async function recordHero(): Promise<void> {
  if (!existsSync(raw('desktop-hero'))) {
    throw new Error('no desktop screenshot for the background yet: run the shoot step first')
  }
  const framesDir = join(root, 'frames')
  rmSync(framesDir, { recursive: true, force: true })
  mkdirSync(join(framesDir, 'out'), { recursive: true })
  mkdirSync(outDir, { recursive: true })

  const { context, page } = await openBrowser('phone', RECORD_SCALE)
  let take: Take | undefined
  try {
    const nodeId = readState().nodeId
    if (!nodeId) throw new Error('the phone browser is not paired with the node')
    for (let n = 1; n <= RECORD_TAKES; n++) {
      take = await recordTake(page, nodeId, join(framesDir, `take-${n}`))
      if (take.clean) break
      if (n === RECORD_TAKES) {
        log(`take ${n} has a denied request in it too: keeping it, the animation shows the denial`)
      } else {
        log(`take ${n} has a denied request in it: recording again`)
        await discardSession(take.id)
      }
    }
  } finally {
    await context.close()
  }
  if (!take) throw new Error('nothing was recorded')
  await assemble(take.shots, take.holds, take.stoppedAt, framesDir)
}

/** 把录下来的一串截图变成动图：合并没变化的帧，压掉空白，逐帧套进首图的版式，再编码。 */
async function assemble(
  shots: Shot[],
  holds: [number, number][],
  stoppedAt: number,
  framesDir: string,
): Promise<void> {
  // 1. 连续相同的截图并成一帧，记下它在真实时间里占的那一段
  const frames: { file: string; from: number; to: number; ms: number }[] = []
  let lastHash = ''
  for (const [i, item] of shots.entries()) {
    const hash = createHash('sha1').update(readFileSync(item.file)).digest('hex')
    const to = shots[i + 1]?.at ?? stoppedAt
    if (hash === lastHash) frames.at(-1)!.to = to
    else frames.push({ file: item.file, from: item.at, to, ms: 0 })
    lastHash = hash
  }
  if (frames.length < 2) throw new Error('the recording has no movement in it')

  // 2. 每一帧放多久：真实时长，没变化的空白最多 IDLE_CAP_MS，但 hold 住的时间照留
  const held = (from: number, to: number): number =>
    holds.reduce((sum, [a, b]) => sum + Math.max(0, Math.min(to, b) - Math.max(from, a)), 0)
  let fixed = 0
  let flexible = 0
  const heldMs: number[] = []
  for (const frame of frames) {
    const real = frame.to - frame.from
    const keep = Math.min(real, held(frame.from, frame.to))
    frame.ms = Math.max(Math.min(real, IDLE_CAP_MS), keep)
    heldMs.push(keep)
    fixed += keep
    flexible += frame.ms - keep
  }
  // 3. 太长就把没有 hold 的部分等比加快
  const speed = Math.max(1, flexible / Math.max(1, MAX_ANIMATION_MS - fixed))
  for (const [i, frame] of frames.entries()) {
    frame.ms = Math.round(heldMs[i]! + (frame.ms - heldMs[i]!) / speed)
  }
  // 4. 太短的帧并进前一帧（画面用后来的那张）
  const kept: typeof frames = []
  for (const frame of frames) {
    const previous = kept.at(-1)
    if (previous && previous.ms < MIN_FRAME_MS) {
      previous.file = frame.file
      previous.ms += frame.ms
    } else kept.push({ ...frame })
  }
  const total = kept.reduce((sum, frame) => sum + frame.ms, 0)
  log(
    `${shots.length} screenshots → ${kept.length} frames, ${(total / 1000).toFixed(1)} s (speed ×${speed.toFixed(2)})`,
  )

  // 5. 逐帧套进首图的版式：页面只开一次，每帧只换手机屏幕那张图
  const composition = heroPage(raw('desktop-hero'), kept[0]!.file, SHOWN_ADDRESS, wallpaper)
  const htmlFile = join(framesDir, 'hero.html')
  writeFileSync(htmlFile, composition.html)
  const context = await chromium.launchPersistentContext(join(root, 'browser-animate'), {
    headless: true,
    viewport: { width: composition.width, height: composition.height ?? 900 },
    deviceScaleFactor: ANIMATION_SCALE,
    colorScheme: 'dark',
  })
  const args = ['-loop', '0', '-min_size', '-kmax', '40']
  try {
    const page = context.pages()[0] ?? (await context.newPage())
    await page.goto(`file://${htmlFile}`)
    await page.waitForLoadState('networkidle')
    for (const [i, frame] of kept.entries()) {
      await page.evaluate(
        async ([id, src]) => {
          const image = document.getElementById(id!) as HTMLImageElement
          image.src = src!
          await image.decode()
        },
        [PHONE_SCREEN_ID, `file://${frame.file}`],
      )
      const out = join(framesDir, 'out', `${String(i).padStart(5, '0')}.png`)
      await page.screenshot({ path: out })
      args.push('-lossy', '-q', '82', '-m', '5', '-d', String(frame.ms), out)
    }
  } finally {
    await context.close()
  }
  const target = join(outDir, 'hero.webp')
  execFileSync('img2webp', [...args, '-o', target], { timeout: 600_000 })
  log(`wrote ${target}`)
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
} else if (step === 'diagram') {
  await diagram()
} else if (step === 'record') {
  await up()
  await recordHero()
} else if (step === 'all') {
  await up()
  await sessions()
  await shoot()
  down()
} else {
  throw new Error(
    `unknown step "${step}": use up, sessions, shoot, compose, diagram, record, all or down`,
  )
}
