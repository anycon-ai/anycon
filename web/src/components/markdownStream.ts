// 流式 Markdown 的分段：把正在增长的文本切成「已经封闭、不会再变的前几段」和「还在变的尾巴」，
// 每帧只重新解析尾巴（`Markdown` 组件里每段各自 memo）。
//
// 边界取解析器自己的顶层块：用和渲染同样的语法（CommonMark + GFM）把尾巴解析成 mdast，顶层节点除了最后一个都已经封闭——
// 往后追加文字只能改变最后一个顶层块（续行、setext 下划线、表格分隔行都落在最后一块上）。
// 有一个前提：后一块的第一行要已经写完。没写完的行还可能变成前一块的延续——`1. one\n\n2` 里的 `2` 是新段落，
// 再来一个 `.` 就成了列表的第二项。所以只有后一块的第一行已经换行，前一块才算封闭。
// 切口放在后一块所在行的行首，单独解析每一段和在全文里解析得到同样的块。
//
// 例外是跨块的解析：链接引用定义（`definition`，也可以嵌在引用块、列表里）和 GFM 脚注让前面的块依赖后面的文字。
// 消息里一出现这些，这次流式剩下的部分就整段渲染（`whole`），和不分段时完全一样。
import type { Nodes, Root } from 'mdast'
import remarkGfm from 'remark-gfm'
import remarkParse from 'remark-parse'
import { unified } from 'unified'

/** 一段已经封闭的文字：`start` 是它在全文里的起点，也用作 React 的 key。 */
export interface FrozenSegment {
  start: number
  text: string
}

export interface StreamSplit {
  /** 这个状态对应的全文。 */
  text: string
  /** 封闭的前几段，按顺序首尾相接，从 0 一直覆盖到 `tailStart`。 */
  frozen: readonly FrozenSegment[]
  /** 尾巴在全文里的起点；尾巴是 `text.slice(tailStart)`。 */
  tailStart: number
  /** 出现过跨块引用：整段渲染，不再分段。 */
  whole: boolean
}

export const EMPTY_SPLIT: StreamSplit = { text: '', frozen: [], tailStart: 0, whole: false }

const parser = unified().use(remarkParse).use(remarkGfm)

/** 只做解析（不跑 transform），拿顶层块的位置。语法和 react-markdown 渲染时一样：remark-parse + remark-gfm。 */
function parseBlocks(text: string): Root {
  return parser.parse(text)
}

/** 树里有没有让前面的块依赖后面文字的节点。 */
function hasCrossBlockRefs(node: Nodes): boolean {
  if (node.type === 'definition' || node.type === 'footnoteDefinition' || node.type === 'footnoteReference') return true
  if ('children' in node) for (const c of node.children) if (hasCrossBlockRefs(c)) return true
  return false
}

/** `offset` 所在行的行首；行首到 `offset` 之间不全是空白时返回 null（这里切开不安全）。 */
function lineStartBefore(text: string, offset: number): number | null {
  let i = offset
  while (i > 0) {
    const c = text.charCodeAt(i - 1)
    if (c === 10 || c === 13) break
    if (c !== 32 && c !== 9) return null
    i--
  }
  return i
}

/** `offset` 之后（含）有没有换行：这一行已经写完。 */
function hasLineEndFrom(text: string, offset: number): boolean {
  const lf = text.indexOf('\n', offset)
  return lf !== -1 || text.indexOf('\r', offset) !== -1
}

/**
 * 文本变成 `text` 之后的分段。纯函数：`text` 没变就原样返回 `prev`；`text` 不是 `prev.text` 往后追加的（缩短、改了前面、
 * 换了一条消息）就从头开始。已经封闭的段原样保留（同一个对象），只解析 `tailStart` 之后的部分。
 */
export function advanceSplit(prev: StreamSplit, text: string): StreamSplit {
  if (text === prev.text) return prev
  const base = text.startsWith(prev.text) ? prev : EMPTY_SPLIT
  if (base.whole) return { ...base, text }
  const tail = text.slice(base.tailStart)
  const tree = parseBlocks(tail)
  if (hasCrossBlockRefs(tree)) return { text, frozen: base.frozen, tailStart: base.tailStart, whole: true }
  const nodes = tree.children
  const added: FrozenSegment[] = []
  let cut = 0
  for (let i = 1; i < nodes.length; i++) {
    const offset = nodes[i]!.position?.start.offset
    if (offset === undefined) break
    const next = lineStartBefore(tail, offset)
    if (next === null || next <= cut || !hasLineEndFrom(tail, offset)) break
    // 解析器会丢掉输入开头的 U+FEFF：以它开头的段单独解析和在全文里不一样，这里不切
    if (tail.charCodeAt(next) === 0xfeff) break
    added.push({ start: base.tailStart + cut, text: tail.slice(cut, next) })
    cut = next
  }
  if (added.length === 0) return { ...base, text }
  return { text, frozen: [...base.frozen, ...added], tailStart: base.tailStart + cut, whole: false }
}
