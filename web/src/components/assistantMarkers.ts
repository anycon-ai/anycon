// 助手正文里的内容引用和单行指令。先于 GFM 的链接、图片、强调解析，避免把参数里的 Markdown 当成正文。
// Codex 的两种语法见 codex-rs/tui/src/{assistant_directives,inline_visualization}.rs。
import type { Construct, State } from 'micromark-util-types'
// remark-parse 为 unified.Data 声明了下面两个扩展点。
import type {} from 'remark-parse'
import type { Plugin } from 'unified'
import { isRecord, nonEmptyString } from '@/lib/guards'

declare module 'micromark-util-types' {
  interface TokenTypeMap {
    assistantMarker: 'assistantMarker'
  }
}

const start = '\uE200'
const end = '\uE201'
const separator = '\uE202'

export interface Marker {
  kind: string
  label?: string
  fields: Record<string, string | undefined>
  refs?: string[]
}

// 只识别有明确名字的指令，不把普通的冒号、Rust 路径或 Markdown 容器当成卡片。
function directive(source: string): { length: number; marker: Marker } | undefined {
  const head = /^:{1,3}(codex-[\w-]+|code-comment|git-[\w-]+|browser-complete)(?:\[([^\r\n]*?)\])?\{[ \t]*/.exec(source)
  if (!head || !head[1]) return
  const kind = head[1]
  const fields = new Map<string, string>()
  // Git 回执中 Windows 路径末尾的反斜杠是路径的一部分。审查意见等允许转义引号。
  const literal = kind.startsWith('git-') || kind === 'codex-file-citation'
  const attr = literal
    ? /([\w-]+)[ \t]*=[ \t]*(?:"([^"\r\n]*)"|'([^'\r\n]*)'|([^\s{}"']+))[ \t]*/y
    : /([\w-]+)[ \t]*=[ \t]*(?:"((?:\\["\\]|[^"\\\r\n]|\\(?!["\\]))*)"|'((?:\\['\\]|[^'\\\r\n]|\\(?!['\\]))*)'|([^\s{}"']+))[ \t]*/y
  attr.lastIndex = head[0].length
  while (source[attr.lastIndex] !== '}') {
    const match = attr.exec(source)
    if (!match || !match[1] || fields.has(match[1])) return
    const value = match[2] ?? match[3] ?? match[4] ?? ''
    fields.set(match[1], literal ? value : value.replace(/\\(["'\\])/g, '$1'))
  }
  return { length: attr.lastIndex + 1, marker: { kind, label: head[2], fields: Object.fromEntries(fields) } }
}

export function parseMarker(raw: string): Marker {
  const unknown = (label: string): Marker => ({ kind: 'unknown', label, fields: {} })
  if (raw.startsWith(':')) return directive(raw)?.marker ?? unknown('Codex')
  const [name, ...refs] = raw.slice(1, -1).split(separator)
  if (name === 'cite' || name === 'filecite') return { kind: name, refs, fields: {} }
  if ((name === 'genui' || name === 'visualize') && refs.length === 1) {
    try {
      const value: unknown = JSON.parse(refs[0] ?? '')
      if (isRecord(value)) {
        if (name === 'visualize' && nonEmptyString(value.path)) return { kind: name, fields: { path: nonEmptyString(value.path) } }
        if (name === 'genui' && Object.keys(value).length === 1) {
          const task = value.display_automation
          const id = isRecord(task) && nonEmptyString(task.automation_id)
          if (id) return { kind: 'automation', fields: { id } }
          if (isRecord(value.list_automations)) return { kind: 'automations', fields: {} }
          return unknown(Object.keys(value)[0] ?? name)
        }
      }
    } catch {
      // 损坏的 JSON 和未知类型都保留原文。
    }
  }
  return unknown(name || 'Codex')
}

export function assistantMarkers(text: string, streaming: boolean): Plugin {
  // micromark 在计偏移之前会去掉开头的 BOM。
  const source = text.replace(/^\uFEFF/, '')
  const reference = /\uE200[^\uE200\uE201]*?(?:\uE201|$)/y
  const marker: Construct = {
    tokenize(effects, ok, nok) {
      const offset = this.now().offset
      let length: number | undefined
      if (source[offset] === start) {
        reference.lastIndex = offset
        const raw = reference.exec(source)?.[0]
        if (raw?.endsWith(end) || (streaming && raw)) length = raw?.length
      } else if (source[offset - 1] !== ':') {
        // 限制对一行里重复出现的残缺指令做回溯扫描的开销。
        length = directive(source.slice(offset, offset + 16384))?.length
      }
      if (!length) return nok
      const stop = offset + length
      const consume: State = (code) => {
        if (this.now().offset >= stop) {
          effects.exit('assistantMarker')
          return ok(code)
        }
        if (code === null) return nok(code)
        effects.consume(code)
        return consume
      }
      return (code) => {
        effects.enter('assistantMarker')
        return consume(code)
      }
    },
  }
  return function () {
    const data = this.data()
    data.micromarkExtensions ??= []
    data.fromMarkdownExtensions ??= []
    data.micromarkExtensions.push({ text: { [start.charCodeAt(0)]: marker, [':'.charCodeAt(0)]: marker } })
    data.fromMarkdownExtensions.push({
      enter: {
        assistantMarker(token) {
          // 用叶子节点承载原文，跳过 Markdown 的转义和二次解析。mark 只由这个插件产生。
          const raw = source.slice(token.start.offset, token.end.offset)
          const pending = raw.startsWith(start) && !raw.endsWith(end)
          this.enter({ type: 'inlineCode', value: pending ? '' : raw, data: { hName: 'mark', hProperties: pending ? {} : { dataMarker: raw } } }, token)
        },
      },
      exit: { assistantMarker(token) { this.exit(token) } },
    })
  }
}
