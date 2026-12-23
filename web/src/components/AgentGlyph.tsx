import { Bot } from 'lucide-react'
import { cn } from '@/ui/cn'
import { AGENT_LOGOS } from './agentLogos'

/** 没有品牌图形的 agent：圆角小方块里写一到两个字母。 */
const LETTERS: Readonly<Record<string, string>> = { mock: 'M' }

const SIZES = {
  sm: 'size-4 text-[0.5625rem]',
  md: 'size-[1.125rem] text-[0.625rem]',
  lg: 'size-5 text-[0.6875rem]',
} as const

/**
 * 具体的 agent（Claude Code、Codex、…）的图形（web/DESIGN.md「品牌与图标」）：各家的 logo（`agentLogos.ts`），单色、颜色跟
 * `currentColor`；没有 logo 的写字母，两边都没有的 id 退回 lucide 的 `Bot`（「agent」这个概念的图标）。
 * 镜像 agent 的 id 是 `<agent>@<节点>`，按 `@` 前面那段取图形。
 *
 * `aria-hidden`：名字由旁边的文字或调用方的 `aria-label` / `sr-only` 给。
 * `size`：`sm` 16px（选项按钮、列表第二行里），`md` 18px（左栏的行、信息面板），`lg` 20px（模型弹层左边那一列）。
 */
export function AgentGlyph({ agent, size = 'md', className }: { agent: string; size?: keyof typeof SIZES; className?: string }) {
  const id = agent.split('@', 1)[0] ?? agent
  const base = cn(SIZES[size], 'shrink-0 text-fg-muted', className)
  const logo = Object.hasOwn(AGENT_LOGOS, id) ? AGENT_LOGOS[id] : undefined
  if (logo) {
    return (
      <svg viewBox="0 0 24 24" fill="currentColor" fillRule="evenodd" className={base} aria-hidden data-agent-glyph={agent}>
        {logo.map((d) => (
          <path key={d} d={d} />
        ))}
      </svg>
    )
  }
  const letters = Object.hasOwn(LETTERS, id) ? LETTERS[id] : undefined
  if (!letters) return <Bot className={base} aria-hidden data-agent-glyph={agent} />
  return (
    <span
      aria-hidden
      data-agent-glyph={agent}
      // 强制颜色模式下底色没了：补一圈系统色的边框，方块还看得出来
      className={cn('inline-grid place-items-center rounded-[0.25rem] bg-bg-muted font-semibold leading-none tracking-tight select-none forced-colors:border forced-colors:border-[CanvasText]', base)}
    >
      {letters}
    </span>
  )
}
