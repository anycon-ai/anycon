import { Bot } from 'lucide-react'
import { cn } from '@/ui/cn'

/**
 * 具体的 agent（Claude Code、Codex、…）的图形（web/DESIGN.md「品牌与图标」）。
 *
 * 现在都是字母方块：圆角小方块里一到两个字母，按 agent 的显示名取，常见的几个在这里逐个指定、互不相同。
 * 不放任何第三方的商标图形：要不要用、怎么用是另外的决定；以后换图只改这张表。
 * 不在表里的 id 退回 lucide 的 `Bot`（「agent」这个概念的图标）。
 */
const REGISTRY: Record<string, { letters: string }> = {
  'claude-code': { letters: 'CC' },
  codex: { letters: 'Cx' },
  antigravity: { letters: 'Ag' },
  gemini: { letters: 'Ge' },
  opencode: { letters: 'OC' },
  cursor: { letters: 'Cu' },
  copilot: { letters: 'Co' },
  qwen: { letters: 'Qw' },
  kimi: { letters: 'Ki' },
  goose: { letters: 'Go' },
  mock: { letters: 'M' },
}

/** agent id 在表里的字母；不认识的 id 是 undefined。 */
export function agentLetters(id: string): string | undefined {
  return REGISTRY[id]?.letters
}

/**
 * agent 的小图形，`aria-hidden`：名字由旁边的文字或调用方的 `aria-label` / `sr-only` 给。
 * `size`：`sm` 16px、字 9px（选项按钮、列表第二行里），`md` 18px、字 10px（左栏的行、信息面板）。
 * 两个字母靠 `tracking-tight` 放下，不再缩字号：再小就认不出来了。
 */
export function AgentGlyph({ agent, size = 'md', className }: { agent: string; size?: 'sm' | 'md'; className?: string }) {
  const letters = agentLetters(agent)
  const box = size === 'sm' ? 'size-4' : 'size-[1.125rem]'
  if (!letters) return <Bot className={cn(box, 'shrink-0 text-fg-muted', className)} aria-hidden data-agent-glyph={agent} />
  return (
    <span
      aria-hidden
      data-agent-glyph={agent}
      className={cn(
        'inline-grid shrink-0 place-items-center rounded-[0.25rem] bg-bg-muted font-semibold leading-none tracking-tight text-fg-muted select-none',
        size === 'sm' ? 'text-[0.5625rem]' : 'text-[0.625rem]',
        // 强制颜色模式下底色没了：补一圈系统色的边框，方块还看得出来
        'forced-colors:border forced-colors:border-[CanvasText]',
        box,
        className,
      )}
    >
      {letters}
    </span>
  )
}
