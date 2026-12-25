// `agent_input`：anycon 自己写、交给了 agent 的文字（docs/spec/daemon.md § 31）。用户没有打这些字，所以界面上要有一处
// 能读到一字不差的原文：一行说明，点开是 agent 收到的全文。
import { useState } from 'react'
import { ChevronRight, FileText } from 'lucide-react'
import type { TFunction } from 'i18next'
import { useTranslation } from 'react-i18next'
import { cn } from '@/ui/cn'
import type { AgentInputNote } from '../reducer'

/** 每种文字的说明。不认识的种类（更新的 daemon 发来的）用通用的那句，原文照样能看。 */
export function agentInputLabel(t: TFunction, note: Pick<AgentInputNote, 'kind' | 'messageCount'>): string {
  switch (note.kind) {
    case 'attachments':
      return t('agentInput.attachments')
    case 'merged':
      return (note.messageCount ?? 0) > 1 ? t('agentInput.merged', { n: note.messageCount }) : t('agentInput.mergedSome')
    case 'permission_reply':
      return t('agentInput.permissionReply')
    case 'instructions_changed':
      return t('agentInput.instructionsChanged')
    case 'mirror_instructions':
      return t('agentInput.mirrorInstructions')
    case 'mirror_tools':
      return t('agentInput.mirrorTools')
    case 'mirror_reviewer':
      return t('agentInput.mirrorReviewer')
    default:
      return t('agentInput.other')
  }
}

/** 一行说明加可以点开的原文。`align = 'end'` 时靠右，跟在用户消息的气泡下面。 */
export function AgentInputLine({ note, align = 'start' }: { note: AgentInputNote; align?: 'start' | 'end' }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const label = agentInputLabel(t, note)
  return (
    <div className={cn('flex w-full min-w-0 flex-col text-sm text-fg-subtle', align === 'end' && 'items-end')} data-testid="agent-input" data-kind={note.kind}>
      <button type="button" className="flex max-w-full items-center gap-1.5 py-0.5 text-left hover:text-fg" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <FileText className="size-3.5 shrink-0" aria-hidden />
        <span className="min-w-0 truncate">{label}</span>
        <ChevronRight className={cn('size-3.5 shrink-0 transition-transform', open && 'rotate-90')} aria-hidden />
      </button>
      {open ? (
        <div className="mt-1 w-full max-w-[min(100%,56rem)]">
          <p className="mb-1 text-xs">{t('agentInput.exact')}</p>
          {/* 自己滚动的框要能用键盘滚（Safari 不会把焦点给滚动容器）：可聚焦、带名字 */}
          <pre tabIndex={0} role="region" aria-label={label} className="scroll-thin max-h-96 overflow-auto rounded-lg border border-border bg-bg px-3 py-2 text-left font-mono text-xs leading-relaxed whitespace-pre-wrap text-fg-muted [overflow-wrap:anywhere]" data-testid="agent-input-text">
            {note.text}
          </pre>
          {note.truncated ? (
            <p className="mt-1 text-xs" data-testid="agent-input-truncated">
              {t('agentInput.truncated')}
            </p>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}
