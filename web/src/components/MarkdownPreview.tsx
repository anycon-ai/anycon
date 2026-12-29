//! 把一段 agent 回复写成一行纯文本的预览（列表行用）。解析和正文渲染（`Markdown.tsx`）用同一套：同样的 CommonMark + GFM +
//! Codex 标记，所以去掉的只是正文里也不会显示成字的记号；`snake_case`、`2 * 3 * 4`、落单的 `*` 这些原样留着。
import { memo } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import type { Nodes, Root } from 'mdast'
import { cleanOneLine } from '@/features/todos/validate'
import { assistantMarkers, mayHaveMarkers } from './assistantMarkers'

/** 一段行内内容的文字。链接、强调、行内代码只留文字，图片留替代文字，Codex 标记和脚注引用不写。 */
function inlineText(node: Nodes): string {
  if (node.data && 'hName' in node.data && node.data.hName === 'mark') return ''
  switch (node.type) {
    case 'text':
    case 'inlineCode':
    case 'html':
      return node.value
    case 'image':
    case 'imageReference':
      return node.alt ?? ''
    case 'break':
      return '\n'
    default:
      return 'children' in node ? (node.children as Nodes[]).map(inlineText).join('') : ''
  }
}

/** 第一块有字的内容（预览只取它的第一行）。列表、引用、卡片往里找第一项；代码块取第一行非空的代码；分隔线和链接定义没有字。 */
function firstBlock(node: Nodes): string {
  switch (node.type) {
    case 'paragraph':
    case 'heading':
      return inlineText(node).trim()
    case 'code':
      return node.value.split('\n').find((line) => line.trim() !== '') ?? ''
    // 块级的原始 HTML 在正文里是当文字显示的
    case 'html':
      return node.value.trim()
    case 'tableRow':
      return node.children.map(inlineText).join(' ').trim()
    default:
      if ('children' in node) {
        for (const child of node.children as Nodes[]) {
          const text = firstBlock(child)
          if (text !== '') return text
        }
      }
      return ''
  }
}

/** 把整棵树换成一个文字节点。要放在别的插件后面。 */
const toPreview = (max: number, suffix: string | undefined) => () => (tree: Root) => {
  const value = [cleanOneLine(firstBlock(tree).split('\n')[0], max), suffix].filter(Boolean).join(' · ')
  tree.children = [{ type: 'text', value } as unknown as Root['children'][number]]
}

/** 只输出文字，不产生任何元素。`suffix` 接在后面（预览是空的时候只有它）。 */
export const MarkdownPreview = memo(function MarkdownPreview({ text, max, suffix }: { text: string; max: number; suffix?: string }) {
  const markers = mayHaveMarkers(text) ? [assistantMarkers(text, false)] : []
  return <ReactMarkdown remarkPlugins={[remarkGfm, ...markers, toPreview(max, suffix)]}>{text}</ReactMarkdown>
})
