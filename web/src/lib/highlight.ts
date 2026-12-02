// shiki：只加载一小组语言，按需懒加载；双主题输出（CSS 变量切换明暗，见 index.css）。
// 高亮在主线程里跑，所以有长度上限；结果按「语言 + 主题 + 代码」缓存，虚拟滚动里滚回来的代码块重新挂载时直接同步拿到高亮结果。
import type { HighlighterCore } from 'shiki/core'

/** 文件预览里超过这么多字符的文本不做语法高亮（1 MiB 的文件会卡住页面）。 */
export const HIGHLIGHT_MAX_CHARS = 200_000
/** 消息里的代码块超过这么多字符不高亮：一条回复可能有好几块，流式结束时一起高亮，上限比文件预览低。 */
export const CODE_BLOCK_HIGHLIGHT_MAX_CHARS = 20_000

const THEMES = { light: 'github-light', dark: 'dark-plus' } as const
const THEME_KEY = `${THEMES.light}+${THEMES.dark}`

const LANG_LOADERS: Record<string, () => Promise<{ default: unknown }>> = {
  typescript: () => import('shiki/langs/typescript.mjs'),
  tsx: () => import('shiki/langs/tsx.mjs'),
  javascript: () => import('shiki/langs/javascript.mjs'),
  jsx: () => import('shiki/langs/jsx.mjs'),
  json: () => import('shiki/langs/json.mjs'),
  bash: () => import('shiki/langs/bash.mjs'),
  python: () => import('shiki/langs/python.mjs'),
  rust: () => import('shiki/langs/rust.mjs'),
  go: () => import('shiki/langs/go.mjs'),
  css: () => import('shiki/langs/css.mjs'),
  html: () => import('shiki/langs/html.mjs'),
  yaml: () => import('shiki/langs/yaml.mjs'),
  toml: () => import('shiki/langs/toml.mjs'),
  markdown: () => import('shiki/langs/markdown.mjs'),
  diff: () => import('shiki/langs/diff.mjs'),
  // 文件浏览（docs/spec/web.md § 4.7）按扩展名选语言：再加几种常见的，都是按需懒加载的小块
  c: () => import('shiki/langs/c.mjs'),
  cpp: () => import('shiki/langs/cpp.mjs'),
  java: () => import('shiki/langs/java.mjs'),
  kotlin: () => import('shiki/langs/kotlin.mjs'),
  swift: () => import('shiki/langs/swift.mjs'),
  ruby: () => import('shiki/langs/ruby.mjs'),
  sql: () => import('shiki/langs/sql.mjs'),
  xml: () => import('shiki/langs/xml.mjs'),
  scss: () => import('shiki/langs/scss.mjs'),
  lua: () => import('shiki/langs/lua.mjs'),
  dockerfile: () => import('shiki/langs/dockerfile.mjs'),
  makefile: () => import('shiki/langs/makefile.mjs'),
  ini: () => import('shiki/langs/ini.mjs'),
}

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

let highlighter: Promise<HighlighterCore> | null = null
const loaded = new Set<string>()

async function getHighlighter(): Promise<HighlighterCore> {
  highlighter ??= (async () => {
    const [{ createHighlighterCore }, { createJavaScriptRegexEngine }] = await Promise.all([import('shiki/core'), import('shiki/engine/javascript')])
    return createHighlighterCore({
      themes: [import('shiki/themes/github-light.mjs'), import('shiki/themes/dark-plus.mjs')],
      langs: [],
      engine: createJavaScriptRegexEngine(),
    })
  })()
  return highlighter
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
      const hl = await getHighlighter()
      if (!loaded.has(name)) {
        const mod = await LANG_LOADERS[name]!()
        await hl.loadLanguage(mod.default as Parameters<HighlighterCore['loadLanguage']>[0])
        loaded.add(name)
      }
      const html = hl.codeToHtml(code, { lang: name, themes: THEMES, defaultColor: false })
      remember(key, html)
      return html
    } catch {
      // 失败不缓存：下次挂载再试
      return null
    } finally {
      inflight.delete(key)
    }
  })()
  inflight.set(key, job)
  return job
}
