// 助手正文里的内容引用、单行指令和 `:::` 容器。先于 GFM 的链接、图片、强调解析，避免把参数里的 Markdown 当成正文。
// 语法见 codex-rs/tui/src/{assistant_directives,inline_visualization,turn_end_questions}.rs；
// `writing`、`created-thread` 由 Codex 桌面版的系统提示规定，`artifact-template` 由它自带的 template-creator 技能规定。
import type { BlockContent, Paragraph, Parents, PhrasingContent, Root, RootContent } from 'mdast'
import type { Construct, State } from 'micromark-util-types'
// remark-parse 为 unified.Data 声明了下面两个扩展点。
import type {} from 'remark-parse'
import type { Plugin } from 'unified'
import { isRecord, nonEmptyString } from '@/lib/guards'

declare module 'micromark-util-types' {
  interface TokenTypeMap {
    assistantMarker: 'assistantMarker'
    assistantFence: 'assistantFence'
  }
}

const start = '\uE200'
const end = '\uE201'
const separator = '\uE202'

/** 可以和正文写在同一行的指令。别的名字只有独占一行时才算。 */
const LEAF = /^(?:codex-[\w-]+|code-comment|git-[\w-]+|browser-complete|created-thread|artifact-template)$/
const CONTAINERS = new Set(['writing', 'question_for_user'])

export interface Marker {
  kind: string
  label?: string
  fields: Record<string, string | undefined>
  refs?: string[]
}

/** 正文里可能有标记，需要挂上 [`assistantMarkers`]。宁可多认：真正的判断在解析时做。 */
export const mayHaveMarkers = (text: string): boolean => /\uE200|:[A-Za-z][\w-]*[{[]|:::[A-Za-z]/.test(text)

function directive(source: string): { length: number; marker: Marker } | undefined {
  const head = /^:{1,3}(?:(codex-[\w-]+)\[([^\r\n]*?)\]|([A-Za-z][\w-]*))\{[ \t]*/.exec(source)
  const kind = head?.[1] ?? head?.[3]
  if (!head || !kind) return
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

/**
 * `offset` 处的单行指令有多长；不是指令返回 undefined。
 * 不认识的名字要独占一行、写成 `::名字{属性="值"}` 才算：普通的冒号、Rust 路径和 CSS 伪元素（`::before{}`）留作正文。
 */
function leafLength(source: string, offset: number): number | undefined {
  // 限制对一行里重复出现的残缺指令做回溯扫描的开销。
  const found = directive(source.slice(offset, offset + 16384))
  if (!found) return
  const { kind, fields } = found.marker
  if (LEAF.test(kind)) return found.length
  if (!/^::[a-z]/.test(source.slice(offset, offset + 3)) || CONTAINERS.has(kind) || Object.keys(fields).length === 0) return
  const before = source.slice(Math.max(source.lastIndexOf('\n', offset - 1), source.lastIndexOf('\r', offset - 1)) + 1, offset)
  const rest = source.slice(offset + found.length, offset + found.length + 256)
  // 行首可以有引用块和列表的记号。
  return /^[ \t>]*(?:(?:[-*+]|\d+[.)])[ \t]+)?$/.test(before) && /^[ \t]*(?:[\r\n]|$)/.test(rest) ? found.length : undefined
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

/** `:::` 起始行 → 容器。认识的容器可以不写属性；别的名字要带属性，普通的 Markdown 容器（`:::note`）留作正文。 */
function container(line: string): Marker | undefined {
  const header = line.trim()
  const bare = /^:::([\w-]+)$/.exec(header)?.[1]
  if (bare !== undefined) return CONTAINERS.has(bare) ? { kind: bare, fields: {} } : undefined
  const found = directive(header)
  if (!found || found.length !== header.length) return
  return CONTAINERS.has(found.marker.kind) || Object.keys(found.marker.fields).length > 0 ? found.marker : undefined
}

/** 一整段容器原文 → 起始行的属性和里面的 Markdown。 */
export function parseContainer(raw: string): Marker & { body: string } {
  const [header = '', ...lines] = raw.split(/\r\n|\r|\n/)
  // 还在输出时没有结束行。
  if (lines.at(-1)?.replace(/^[ \t>]+/, '').trim() === ':::') lines.pop()
  return { ...(container(header) ?? { kind: 'unknown', fields: {} }), body: lines.join('\n').trim() }
}

/** 这一行是容器的起始行或结束行。起始行要认全（包括不做成卡片的），嵌套时结束行才配得对。 */
function isFence(line: string): boolean {
  if (/^:::[ \t]*$/.test(line)) return true
  const name = /^:::([A-Za-z][\w-]*)[ \t]*(?:$|[{[].*[}\]][ \t]*$)/.exec(line)?.[1]
  // 单行指令写成三个冒号也还是单行指令。
  return name !== undefined && !LEAF.test(name)
}

export function assistantMarkers(text: string, streaming: boolean): Plugin<[], Root> {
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
        length = leafLength(source, offset)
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
  // 起止行是块级构造，和标题一样能打断段落、结束没有缩进的列表。里面照常解析，代码块里的示例不受影响。
  const fence: Construct = {
    tokenize(effects, ok, nok) {
      const offset = this.now().offset
      if (!isFence(/[^\r\n]*/.exec(source.slice(offset, offset + 16384))?.[0] ?? '')) return nok
      const consume: State = (code) => {
        // micromark 用小于 -2 的数表示换行，-1 和 -2 是制表符。
        if (code === null || code < -2) {
          effects.exit('assistantFence')
          return ok(code)
        }
        effects.consume(code)
        return consume
      }
      return (code) => {
        effects.enter('assistantFence')
        return consume(code)
      }
    },
  }

  /** 起止行先当普通段落放进树里，配成对的再换成卡片：残缺的、不支持的自然就是原文。 */
  const fences = new Map<RootContent, string>()
  function card(opening: RootContent, content: RootContent[], closing?: RootContent): RootContent | undefined {
    const parsed = container(fences.get(opening) ?? '')
    const from = opening.position?.start.offset
    const to = (closing ?? content.at(-1) ?? opening).position?.end.offset
    if (!parsed || from === undefined || to === undefined) return
    if (parsed.kind === 'question_for_user') layoutOptions(content, Number(parsed.fields.recommend))
    // aside 只由这个插件产生，内容是起止行之间的块。
    return { type: 'blockquote', children: content as BlockContent[], data: { hName: 'aside', hProperties: { dataMarker: source.slice(from, to) } } }
  }
  function group(parent: Parents): void {
    const out: RootContent[] = []
    const open: number[] = []
    for (const node of parent.children) {
      const line = fences.get(node)
      if (line === undefined) {
        if ('children' in node) group(node)
        out.push(node)
      } else if (line.trim() !== ':::') {
        open.push(out.length)
        out.push(node)
      } else {
        const at = open.pop()
        const opening = at === undefined ? undefined : out[at]
        const made = at === undefined || !opening ? undefined : card(opening, out.slice(at + 1), node)
        if (made && at !== undefined) out.splice(at, out.length - at, made)
        else out.push(node)
      }
    }
    // 还在输出：结束行没到，认识的容器先按卡片显示已有的内容。
    for (const at of streaming ? open.reverse() : []) {
      const opening = out[at]
      const kind = opening && container(fences.get(opening) ?? '')?.kind
      const made = opening && kind && CONTAINERS.has(kind) ? card(opening, out.slice(at + 1)) : undefined
      if (made) out.splice(at, out.length - at, made)
    }
    parent.children = out
  }

  return function () {
    const data = this.data()
    data.micromarkExtensions ??= []
    data.fromMarkdownExtensions ??= []
    const colon = ':'.charCodeAt(0)
    data.micromarkExtensions.push({ text: { [start.charCodeAt(0)]: marker, [colon]: marker }, flow: { [colon]: fence } })
    data.fromMarkdownExtensions.push({
      enter: {
        assistantMarker(token) {
          // 用叶子节点承载原文，跳过 Markdown 的转义和二次解析。mark 只由这个插件产生。
          const raw = source.slice(token.start.offset, token.end.offset)
          const pending = raw.startsWith(start) && !raw.endsWith(end)
          this.enter({ type: 'inlineCode', value: pending ? '' : raw, data: { hName: 'mark', hProperties: pending ? {} : { dataMarker: raw } } }, token)
        },
        assistantFence(token) {
          const line = source.slice(token.start.offset, token.end.offset)
          const node: Paragraph = { type: 'paragraph', children: [{ type: 'text', value: line }] }
          fences.set(node, line)
          this.enter(node, token)
        },
      },
      exit: {
        assistantMarker(token) { this.exit(token) },
        assistantFence(token) { this.exit(token) },
      },
    })
    return (tree) => {
      if (fences.size > 0) group(tree)
    }
  }
}

/**
 * 提问的选项是编号列表：第一行是选项名，后面的行是说明，说明另起一行显示。
 * 推荐项的序号从 1 开始，标在选项名后面，超出范围就不标。
 */
function layoutOptions(content: RootContent[], recommended: number): void {
  const list = content.find((node) => node.type === 'list' && node.ordered)
  if (list?.type !== 'list') return
  list.children.forEach((item, index) => {
    const first = item.children[0]
    if (first?.type !== 'paragraph') return
    const label: PhrasingContent[] = []
    const detail: PhrasingContent[] = []
    for (const node of first.children) {
      const cut = detail.length === 0 && node.type === 'text' ? node.value.indexOf('\n') : -1
      if (node.type === 'text' && cut !== -1) {
        // 选项名和说明可能在同一个文本节点里
        if (cut > 0) label.push({ type: 'text', value: node.value.slice(0, cut) })
        detail.push({ type: 'break' }, { type: 'text', value: node.value.slice(cut + 1) })
      } else (detail.length > 0 || node.type === 'break' ? detail : label).push(node)
    }
    if (index === recommended - 1) label.push({ type: 'inlineCode', value: '', data: { hName: 'mark', hProperties: { dataRecommended: true } } })
    first.children = [...label, ...detail]
  })
}
