// 代码高亮的主线程一侧：语言解析、结果缓存（LRU）、合并同时的请求，以及把高亮交给 Worker。
//
// shiki（highlightEngine.ts）在一个长期存在的 Worker（highlight.worker.ts）里跑：第一次要高亮时才起，之后所有请求都交给它，
// 每个请求带 id，回复按 id 对上，可以同时有好几个在等。Worker 起不来或加载失败（脚本 / CSP / 网络、`onerror`、
// `onmessageerror`、shiki 本身加载不起来）时退回在主线程上高亮，这个页面之后不再尝试 Worker。
// 高亮结果按「语言 + 主题 + 代码」缓存在主线程：虚拟滚动里滚回来的代码块重新挂载时同步拿到高亮结果，第一帧就是高亮过的。
import { getHighlighter, highlightWith, LANG_LOADERS, THEMES } from './highlightEngine'

/**
 * 文件预览里超过这么多字符的文本不做语法高亮：高亮耗时随长度增长，结果（每个 token 一个 span）还要在主线程上插进页面，
 * 1 MiB 的文件会卡住页面。
 */
export const HIGHLIGHT_MAX_CHARS = 200_000
/** 消息里的代码块超过这么多字符不高亮：一条回复可能有好几块，流式结束时一起高亮、一起插进页面，上限比文件预览低。 */
export const CODE_BLOCK_HIGHLIGHT_MAX_CHARS = 20_000

const THEME_KEY = `${THEMES.light}+${THEMES.dark}`

const ALIASES: Record<string, string> = {
  ts: 'typescript',
  js: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  sh: 'bash',
  shell: 'bash',
  zsh: 'bash',
  console: 'bash',
  py: 'python',
  rs: 'rust',
  yml: 'yaml',
  md: 'markdown',
  patch: 'diff',
  'c++': 'cpp',
  kt: 'kotlin',
  rb: 'ruby',
  docker: 'dockerfile',
  make: 'makefile',
}

export function resolveLang(lang: string | undefined): string | null {
  if (!lang) return null
  const l = lang.toLowerCase()
  const name = ALIASES[l] ?? l
  return name in LANG_LOADERS ? name : null
}

// ---- 结果缓存（LRU）----

/** 缓存最多放几条、一共多少字符（代码 + HTML）。超出时丢最久没用过的。 */
const CACHE_MAX_ENTRIES = 200
const CACHE_MAX_CHARS = 4_000_000
/** 单条超过总量的四分之一就不缓存，免得一个大文件把别的都挤掉。 */
const CACHE_ENTRY_MAX_CHARS = CACHE_MAX_CHARS / 4

const cache = new Map<string, string>()
let cacheChars = 0
const inflight = new Map<string, Promise<string | null>>()

const cacheKey = (name: string, code: string): string => `${name}\u0000${THEME_KEY}\u0000${code}`

function remember(key: string, html: string): void {
  const size = key.length + html.length
  if (size > CACHE_ENTRY_MAX_CHARS) return
  const old = cache.get(key)
  if (old !== undefined) {
    cache.delete(key)
    cacheChars -= key.length + old.length
  }
  cache.set(key, html)
  cacheChars += size
  for (const [k, v] of cache) {
    if (cache.size <= CACHE_MAX_ENTRIES && cacheChars <= CACHE_MAX_CHARS) break
    cache.delete(k)
    cacheChars -= k.length + v.length
  }
}

/**
 * 同步查缓存：`string` 是高亮过的 HTML，`null` 是这种语言不高亮（调用方显示纯文本），`undefined` 是还没算过（调 `highlightCode`）。
 * 命中时算作刚用过。
 */
export function peekHighlight(code: string, lang: string | undefined): string | null | undefined {
  const name = resolveLang(lang)
  if (!name) return null
  const key = cacheKey(name, code)
  const html = cache.get(key)
  if (html === undefined) return undefined
  cache.delete(key)
  cache.set(key, html)
  return html
}

/** 测试用：清空缓存。 */
export function clearHighlightCache(): void {
  cache.clear()
  cacheChars = 0
}

// ---- 高亮 Worker ----

/** 发给 Worker 的请求：`lang` 是 `resolveLang` 解析过的语言名。 */
export interface HighlightRequest {
  id: number
  lang: string
  code: string
}

/**
 * Worker 的回复。`stage: 'load'` 是 shiki 本身没加载起来（这个 Worker 不能用了，退回主线程），
 * `'highlight'` 是这一段没高亮出来（语法加载失败、shiki 出错），结果是 null。不带错误文字。
 */
export type HighlightReply = { id: number; ok: true; html: string } | { id: number; ok: false; stage: 'load' | 'highlight' }

/** `Worker` 里用到的部分（测试里换成假的）。 */
export interface HighlightWorkerLike {
  onmessage: ((e: MessageEvent<HighlightReply>) => void) | null
  onerror: ((e: ErrorEvent) => void) | null
  onmessageerror: ((e: MessageEvent) => void) | null
  postMessage(msg: HighlightRequest): void
  terminate(): void
}

/**
 * 有请求在等时，Worker 这么久一条回复都没有就算卡住了。按「两条回复之间」算，不按单个请求的等待时间算：
 * Worker 一个一个地高亮，一次进来很多代码块时，排在后面的不会被误判。
 */
export const HIGHLIGHT_WORKER_TIMEOUT_MS = 60_000

/** 起高亮 Worker。写法必须是字面量的 `new Worker(new URL(…), …)`，Vite 才会把它单独打包。 */
export function spawnHighlightWorker(): HighlightWorkerLike {
  return new Worker(new URL('./highlight.worker.ts', import.meta.url), { type: 'module', name: 'anycon-highlight' }) as unknown as HighlightWorkerLike
}

/** Worker 用不了：这个请求改在主线程上高亮。 */
const UNAVAILABLE = Symbol('worker unavailable')
type WorkerOutcome = string | null | typeof UNAVAILABLE

interface Pending {
  lang: string
  code: string
  settle: (r: WorkerOutcome) => void
}

let spawnWorker: () => HighlightWorkerLike = spawnHighlightWorker
let workerTimeoutMs = HIGHLIGHT_WORKER_TIMEOUT_MS
let worker: HighlightWorkerLike | null = null
/** Worker 起不来或加载失败过：这个页面之后都在主线程上高亮。 */
let workerBroken = false
let nextId = 1
/** 在等 Worker 回复的请求，按 id（也就是发出的先后）排列。 */
const pending = new Map<number, Pending>()
let watchdog: ReturnType<typeof setTimeout> | null = null
/** 连着几次超时、中间没有回复就不再用 Worker。 */
const MAX_WORKER_TIMEOUTS = 2
let timeoutsInARow = 0

function detach(w: HighlightWorkerLike): void {
  w.onmessage = null
  w.onerror = null
  w.onmessageerror = null
  w.terminate()
}

/** 有请求在等就（重新）开始计时，没有就停。每收到一条回复调一次。 */
function rearmWatchdog(): void {
  if (watchdog !== null) clearTimeout(watchdog)
  watchdog = pending.size > 0 ? setTimeout(onWorkerTimeout, workerTimeoutMs) : null
}

/**
 * Worker 卡住了：关掉它，在等的请求都当作失败（null，不缓存，调用方显示纯文本，下次挂载再试），**不**拿到主线程重算——
 * 让 Worker 卡住的输入在主线程上一样会卡住页面，而这时分不清是哪一个请求卡住的。之后的请求起一个新的 Worker；
 * 连着 `MAX_WORKER_TIMEOUTS` 次超时、中间没有任何回复（比如 Worker 里 shiki 一直加载不完），就不再用 Worker，之后在主线程上高亮。
 */
function onWorkerTimeout(): void {
  watchdog = null
  if (worker) detach(worker)
  worker = null
  const all = [...pending.values()]
  pending.clear()
  timeoutsInARow++
  if (timeoutsInARow >= MAX_WORKER_TIMEOUTS) {
    console.warn('anycon: the code highlighting worker stopped answering; highlighting on the main thread from now on')
    workerBroken = true
  }
  for (const p of all) p.settle(null)
}

/** Worker 不能用了：关掉，之后不再起；在等的请求都退回主线程。`warn` 为 false 时不提示（运行环境本来就没有 Worker）。 */
function breakWorker(warn = true): void {
  if (warn && !workerBroken) console.warn('anycon: the code highlighting worker is unavailable; highlighting on the main thread instead')
  workerBroken = true
  if (worker) detach(worker)
  worker = null
  const all = [...pending.values()]
  pending.clear()
  rearmWatchdog()
  for (const p of all) p.settle(UNAVAILABLE)
}

function getWorker(): HighlightWorkerLike | null {
  if (workerBroken) return null
  if (worker) return worker
  let w: HighlightWorkerLike
  try {
    w = spawnWorker()
  } catch {
    breakWorker(typeof Worker !== 'undefined')
    return null
  }
  w.onmessage = (e) => {
    if (w !== worker) return
    const r = e.data
    if (!r.ok && r.stage === 'load') {
      breakWorker()
      return
    }
    timeoutsInARow = 0
    const p = pending.get(r.id)
    if (!p) return
    pending.delete(r.id)
    rearmWatchdog()
    p.settle(r.ok ? r.html : null)
  }
  w.onerror = (e) => {
    // 脚本没加载起来（网络、CSP）或者 Worker 里抛了没接住的错。错误文字不打出来：可能带着代码
    e.preventDefault()
    if (w === worker) breakWorker()
  }
  w.onmessageerror = () => {
    if (w === worker) breakWorker()
  }
  worker = w
  return w
}

/** 把一个请求交给 Worker（需要时先起一个）。Worker 用不了就立刻以 `UNAVAILABLE` 结束。 */
function post(p: Pending): void {
  const w = getWorker()
  if (!w) {
    p.settle(UNAVAILABLE)
    return
  }
  const id = nextId++
  pending.set(id, p)
  if (watchdog === null) rearmWatchdog()
  w.postMessage({ id, lang: p.lang, code: p.code })
}

function viaWorker(lang: string, code: string): Promise<WorkerOutcome> {
  return new Promise((settle) => post({ lang, code, settle }))
}

async function highlightOnMainThread(name: string, code: string): Promise<string | null> {
  try {
    return await highlightWith(await getHighlighter(), name, code)
  } catch {
    return null
  }
}

/**
 * 测试用：换掉起 Worker 的函数和超时，并丢掉当前的 Worker 状态（结果缓存不受影响）。
 * 不传参数就恢复默认。
 */
export function setHighlightWorkerForTest(spawn: () => HighlightWorkerLike = spawnHighlightWorker, timeoutMs = HIGHLIGHT_WORKER_TIMEOUT_MS): void {
  if (worker) detach(worker)
  worker = null
  workerBroken = false
  timeoutsInARow = 0
  for (const p of pending.values()) p.settle(null)
  pending.clear()
  rearmWatchdog()
  spawnWorker = spawn
  workerTimeoutMs = timeoutMs
}

/** 返回高亮后的 HTML（`<pre class="shiki">…`）；语言不支持或失败时返回 null（调用方显示纯文本）。同样的代码只算一次（缓存、合并同时的请求）。 */
export async function highlightCode(code: string, lang: string | undefined): Promise<string | null> {
  const name = resolveLang(lang)
  if (!name) return null
  const key = cacheKey(name, code)
  const hit = peekHighlight(code, lang)
  if (hit !== undefined) return hit
  const running = inflight.get(key)
  if (running) return running
  const job = (async () => {
    try {
      const r = await viaWorker(name, code)
      const html = r === UNAVAILABLE ? await highlightOnMainThread(name, code) : r
      // 失败不缓存：下次挂载再试
      if (html !== null) remember(key, html)
      return html
    } finally {
      inflight.delete(key)
    }
  })()
  inflight.set(key, job)
  return job
}
