// shiki 本体：只加载一小组语言，按需懒加载；双主题输出（CSS 变量切换明暗，见 index.css）。
// 高亮 Worker（highlight.worker.ts）用它，Worker 不可用时主线程（highlight.ts）也用它；两边各自一份 highlighter。
import type { HighlighterCore } from 'shiki/core'

export const THEMES = { light: 'github-light', dark: 'dark-plus' } as const

export const LANG_LOADERS: Record<string, () => Promise<{ default: unknown }>> = {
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

let highlighter: Promise<HighlighterCore> | null = null
const loaded = new Set<string>()

/** shiki 核心、正则引擎和两个主题。加载失败（脚本取不到）时 reject，之后每次都是同一个失败。 */
export function getHighlighter(): Promise<HighlighterCore> {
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

/** 用已经加载好的 highlighter 高亮一段代码（`name` 是 `LANG_LOADERS` 里的语言名）。语言加载失败、shiki 出错时抛错。 */
export async function highlightWith(hl: HighlighterCore, name: string, code: string): Promise<string> {
  const loader = LANG_LOADERS[name]
  if (!loader) throw new Error('unsupported language')
  if (!loaded.has(name)) {
    const mod = await loader()
    await hl.loadLanguage(mod.default as Parameters<HighlighterCore['loadLanguage']>[0])
    loaded.add(name)
  }
  return hl.codeToHtml(code, { lang: name, themes: THEMES, defaultColor: false })
}
